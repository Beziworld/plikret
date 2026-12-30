//! Preparation and execution of plans.
//!
//! Every change of a server started by the window, the command line or an
//! agent goes through a plan: it carries the expected state of both sides,
//! needs a consent and leaves a copy of whatever it replaces.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::Utc;
use futures::stream::{StreamExt, TryStreamExt};
use plikret_core::i18n::Message;
use plikret_core::manner::Manner;
use plikret_core::model::{
    Deployment, EntryKind, Environment, Event, Item, Location, Operation, Profile, Project, Protocol, Signature,
    Transfer, TransferState, Verification,
};
use plikret_core::plan::{self, Action, ActionKind, Inventory, Mode, Options, Plan, Revision};
use plikret_core::rules::{Matcher, RuleSet};
use plikret_core::store::Backup;
use plikret_core::{Error, Result, msg, path as paths, protect, t};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::hub::{Access, Hub};
use crate::queue::Queue;
use crate::{Backend, local, scan};

/// Requests sent at the same time while checking many files.
const PARALLEL: usize = 16;
/// Space left on the disk after saving copies.
const RESERVE: u64 = 256 * 1024 * 1024;

/// Decisions about files, by their paths.
pub type Decisions = BTreeMap<String, ActionKind>;

/// Two directories compared with each other.
#[derive(Clone, Debug)]
pub struct Pair {
    pub label: String,
    pub project: Option<(Uuid, String)>,
    pub source: Location,
    pub target: Location,
    pub rules: RuleSet,
    /// Restricts the comparison to entries directly below the source root.
    pub only: Option<Vec<String>>,
}

impl Pair {
    pub fn of_project(project: &Project, target: &str, profile: &Profile) -> Result<Self> {
        let t = project
            .targets
            .get(target)
            .ok_or_else(|| Error::NotFound(msg!("deploy.no_target", target, project = project.name)))?;
        Ok(Self {
            label: format!("{} / {target} ({})", project.name, describe(profile)),
            project: Some((project.id, target.into())),
            source: Location { profile: None, path: local::from_native(Path::new(&project.local_root)) },
            target: Location { profile: Some(t.profile), path: paths::normalize(&t.root)? },
            rules: t.rules.clone(),
            only: None,
        })
    }

    /// Key under which the last common state is stored.
    fn key(&self) -> String {
        pair_key(&self.source, &self.target)
    }
}

/// Name of a server shown in every request for consent.
pub fn describe(profile: &Profile) -> String {
    format!("{}, {}, {}:{}", profile.environment.label(), profile.name, profile.host, profile.port)
}

/// Key under which the last common state of two directories is stored.
pub(crate) fn pair_key(source: &Location, target: &Location) -> String {
    let side = |l: &Location| format!("{}:{}", l.profile.map(|p| p.to_string()).unwrap_or_default(), l.path);
    format!("{}>{}", side(source), side(target))
}

pub struct Prepared {
    pub plan: Plan,
    /// The target directory does not exist yet.
    pub creates_root: bool,
}

/// Fingerprint of everything a consent depends on besides the files.
fn policy(hub: &Hub, source: &Location, target: &Location, rules: &RuleSet) -> Result<String> {
    let mut parts = Vec::new();
    for side in [source, target] {
        parts.push(side.path.clone());
        let mut next = side.profile;
        // The chain is limited, so a loop of jump hosts cannot hang the check.
        for _ in 0..4 {
            let Some(id) = next else { break };
            let p = hub.store.profile(id)?;
            parts.push(serde_json::to_string(&(
                p.identity(),
                p.id,
                p.environment,
                p.read_only,
                &p.auth,
                &p.s3,
                p.jump,
            ))?);
            next = p.jump;
        }
    }
    plan::policy_fingerprint(&parts.iter().map(String::as_str).collect::<Vec<_>>(), rules)
}

/// Rules that currently apply to a plan.
fn current_rules(hub: &Hub, plan: &Plan) -> Result<RuleSet> {
    let (Some(project), Some(target)) = (plan.project_id, &plan.target_id) else { return Ok(RuleSet::default()) };
    let project = hub.store.find_project(&project.to_string())?;
    project
        .targets
        .get(target)
        .map(|t| t.rules.clone())
        .ok_or_else(|| Error::Conflict(msg!("deploy.target_gone", target)))
}

/// Compares both directories. Nothing is changed on either side.
pub async fn prepare(
    hub: &Hub,
    pair: &Pair,
    options: Options,
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Prepared> {
    let matcher = pair.rules.compile()?;
    let (source, target) =
        tokio::try_join!(hub.open(pair.source.profile, Access::Read), hub.open(pair.target.profile, Access::Read))?;
    let missing = target.stat(&pair.target.path).await?.is_none();
    let list = async |backend: &dyn Backend, root: &str| match &pair.only {
        Some(names) => partial(backend, root, names, &matcher, cancel, progress).await,
        None => scan::inventory(backend, root, Some(&matcher), cancel, progress).await,
    };
    let a = list(&source, &pair.source.path);
    let b = async { if missing { Ok(Inventory::default()) } else { list(&target, &pair.target.path).await } };
    let (a, b) = tokio::try_join!(a, b)?;

    let key = pair.key();
    let mut baseline = hub.store.baseline(&key)?;
    if let Some(names) = &pair.only {
        baseline.retain(|path, _| names.iter().any(|n| within(path, n)));
    }
    let mut actions = plan::compare(&a, &b, &baseline, &pair.rules, options)?;
    respect_protection(hub, pair, options.mode, &mut actions)?;
    remember_agreement(hub, &key, &baseline, &actions)?;
    if pair.only.is_some() {
        offer(&target, &pair.target.path, &a, &b, &mut actions).await?;
    }
    let policy = policy(hub, &pair.source, &pair.target, &pair.rules)?;
    let mut plan =
        Plan::new(pair.label.clone(), options.mode, pair.source.clone(), pair.target.clone(), policy, actions);
    if let Some((id, name)) = &pair.project {
        (plan.project_id, plan.target_id) = (Some(*id), Some(name.clone()));
    }
    Ok(Prepared { plan, creates_root: missing })
}

/// Leaves out files protected by any project that uses the changed servers.
///
/// Copies made outside a project have no rules of their own, so without this
/// step they could replace the configuration of a production server.
fn respect_protection(hub: &Hub, pair: &Pair, mode: Mode, actions: &mut [Action]) -> Result<()> {
    for (place, backward) in [(&pair.target, false), (&pair.source, true)] {
        if place.profile.is_none() || (backward && mode != Mode::TwoWay) {
            continue;
        }
        let guard = crate::ops::Guard::new(hub, place.profile)?;
        for a in actions.iter_mut() {
            let concerned = match a.kind {
                ActionKind::Skip => false,
                ActionKind::Conflict => true,
                ActionKind::CreateBack | ActionKind::ReplaceBack => backward,
                ActionKind::Create
                | ActionKind::Replace
                | ActionKind::Resume
                | ActionKind::Rename
                | ActionKind::Delete
                | ActionKind::Blocked => !backward,
            };
            if concerned && let Some(rule) = guard.rule(&paths::join(&place.path, &a.path)?) {
                (a.kind, a.size, a.reason) = (ActionKind::Skip, 0, plan::protected_by(rule));
            }
        }
    }
    Ok(())
}

/// Notes what can be done with files that already exist in the target.
async fn offer(target: &dyn Backend, root: &str, a: &Inventory, b: &Inventory, actions: &mut [Action]) -> Result<()> {
    let resumable = target.capabilities().resume_upload;
    let concerned = |a: &Action| {
        matches!(a.kind, ActionKind::Replace | ActionKind::Conflict) && a.source.is_some() && a.target.is_some()
    };
    if !actions.iter().any(concerned) {
        return Ok(());
    }
    // Only the chosen entries of the main directory are known so far.
    let mut taken: HashSet<String> = target.list(root).await?.iter().map(|e| e.name.to_lowercase()).collect();
    taken.extend(a.entries.keys().chain(b.entries.keys()).map(|p| p.to_lowercase()));
    for action in actions.iter_mut().filter(|a| concerned(a)) {
        action.resumable = resumable;
        let folder = action.path.len() - paths::file_name(&action.path).len();
        let (folder, name) = action.path.split_at(folder);
        let (stem, extension) = match name.rfind('.') {
            Some(dot) if dot > 0 => name.split_at(dot),
            _ => (name, ""),
        };
        let free = (1..).map(|n| format!("{folder}{stem} ({n}){extension}")).find(|p| taken.insert(p.to_lowercase()));
        action.spare = free;
    }
    Ok(())
}

/// Compares chosen entries and finds what the given manner decides about
/// existing files. The other ones still wait for a person.
pub async fn prepare_copy(
    hub: &Hub,
    source: Location,
    target: Location,
    names: Vec<String>,
    manner: &Manner,
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<(Plan, Decisions)> {
    let ftp = |place: &Location| {
        let Some(id) = place.profile else { return Ok::<_, Error>(None) };
        Ok(Some(matches!(hub.store.profile(id)?.protocol, Protocol::Ftp | Protocol::Ftps | Protocol::FtpsImplicit)))
    };
    // Other protocols have no notion of a text, so nothing would undo the
    // conversion made by an FTP server.
    let convertible = source.profile != target.profile
        && matches!((ftp(&source)?, ftp(&target)?), (Some(true), Some(true) | None) | (None, Some(true)));
    let mut plan = prepare_files(hub, source, target, names, cancel, progress).await?;
    if convertible {
        for a in &mut plan.actions {
            a.text = manner.types.is_text(paths::file_name(&a.path));
        }
    }
    let decisions = plan.actions.iter().filter_map(|a| Some((a.path.clone(), manner.existing.decide(a)?))).collect();
    Ok((plan, decisions))
}

/// Whether every existing file was decided about, by a person or by the
/// chosen manner of copying.
pub fn is_settled(plan: &Plan) -> bool {
    plan.actions.iter().all(|a| match a.kind {
        ActionKind::Replace | ActionKind::ReplaceBack | ActionKind::Resume => a.reason.is("reason.decision"),
        ActionKind::Conflict | ActionKind::Blocked | ActionKind::Delete => false,
        _ => true,
    })
}

/// Compares chosen entries with a directory they are to be copied to.
pub async fn prepare_files(
    hub: &Hub,
    source: Location,
    target: Location,
    names: Vec<String>,
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Plan> {
    let label = match target.profile {
        Some(id) => format!("{}: {}", describe(&hub.store.profile(id)?), target.path),
        None => target.path.clone(),
    };
    let pair = Pair { label, project: None, source, target, rules: RuleSet::default(), only: Some(names) };
    let mut plan = prepare(hub, &pair, Options::new(Mode::Update), cancel, progress).await?.plan;
    // Entries that exist only in the target do not concern this operation.
    plan.actions.retain(|a| a.source.is_some() || a.kind == ActionKind::Blocked);
    Ok(plan)
}

/// Servers whose files the plan changes.
pub fn changed_profiles(hub: &Hub, plan: &Plan) -> Result<Vec<Profile>> {
    let forward = plan.target.profile.filter(|_| writes(plan, false));
    let backward = plan.source.profile.filter(|_| writes(plan, true));
    [forward, backward].into_iter().flatten().map(|id| hub.store.profile(id)).collect()
}

/// Plan that deletes chosen entries of a directory.
///
/// Executing it saves a copy of every file first, so it can be reversed.
/// Directories and links are removed afterwards by [`crate::ops::clear`].
pub async fn prepare_deletion(
    hub: &Hub,
    root: &Location,
    names: &[String],
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Plan> {
    let rules = RuleSet::default();
    let backend = hub.open(root.profile, Access::Read).await?;
    let found = partial(&backend, &root.path, names, &rules.compile()?, cancel, progress).await?;
    if let Some((path, reason)) = found.unreadable.first_key_value() {
        return Err(Error::Denied(format!("{path}: {reason}").into()));
    }
    let guard = crate::ops::Guard::new(hub, root.profile)?;
    let mut actions = Vec::new();
    for (path, entry) in &found.entries {
        guard.check(&paths::join(&root.path, path)?, false)?;
        if entry.kind == EntryKind::File {
            actions.push(Action {
                path: path.clone(),
                from: None,
                kind: ActionKind::Delete,
                size: 0,
                reason: msg!("reason.chosen"),
                source: None,
                target: Some(entry.signature()),
                text: false,
                spare: None,
                resumable: false,
            });
        }
    }
    let label = match root.profile {
        Some(id) => format!("{}: {}", describe(&hub.store.profile(id)?), root.path),
        None => root.path.clone(),
    };
    let policy = policy(hub, root, root, &rules)?;
    Ok(Plan::new(t!("deploy.deleting", path = label), Mode::Update, root.clone(), root.clone(), policy, actions))
}

fn within(path: &str, name: &str) -> bool {
    path.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Lists chosen entries of a directory together with their content.
async fn partial(
    backend: &dyn Backend,
    root: &str,
    names: &[String],
    rules: &Matcher,
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Inventory> {
    let mut out = Inventory::default();
    for name in names {
        paths::check_name(name)?;
        let path = paths::join(root, name)?;
        let Some(entry) = backend.stat(&path).await? else { continue };
        if entry.kind == EntryKind::Dir {
            let below = scan::inventory(backend, &path, Some(rules), cancel, progress).await?;
            out.entries.extend(below.entries.into_iter().map(|(p, e)| (format!("{name}/{p}"), e)));
            out.unreadable.extend(below.unreadable.into_iter().map(|(p, e)| (format!("{name}/{p}"), e)));
        }
        out.entries.insert(name.clone(), entry);
    }
    Ok(out)
}

fn place(root: &Location, relative: &str) -> Result<Location> {
    Ok(Location { profile: root.profile, path: paths::join(&root.path, relative)? })
}

/// Identical files without history become the common state.
fn remember_agreement(hub: &Hub, key: &str, baseline: &plan::Baseline, actions: &[Action]) -> Result<()> {
    let equal = |a: &&Action| a.kind == ActionKind::Skip && a.reason.is(plan::SAME) && !baseline.contains_key(&a.path);
    let items: BTreeMap<_, _> = actions
        .iter()
        .filter(equal)
        .filter_map(|a| Some((a.path.clone(), Some((a.source.clone()?, a.target.clone()?)))))
        .collect();
    if items.is_empty() { Ok(()) } else { hub.store.update_baseline(key, &items) }
}

/// Whether the plan needs more than the command that created it.
pub fn needs_consent(plan: &Plan, target: Option<&Profile>) -> bool {
    let s = plan.summary();
    let replaces = plan
        .actions
        .iter()
        .any(|a| matches!(a.kind, ActionKind::Replace | ActionKind::ReplaceBack | ActionKind::Resume));
    (s.writes + s.deletes > 0)
        && (s.deletes > 0 || replaces || target.is_some_and(|p| p.environment == Environment::Prod))
}

pub struct Run<'a> {
    pub hub: &'a Hub,
    pub queue: &'a Arc<Queue>,
    /// Directory for copies of replaced files.
    pub backups: &'a Path,
    /// Compares content after every transfer.
    pub verify: bool,
    pub cancel: &'a CancellationToken,
}

/// Executes an approved plan once.
///
/// All copies are complete before the first change. Deletions start only when
/// every transfer succeeded.
pub async fn execute(run: &Run<'_>, plan: Uuid) -> Result<Deployment> {
    let hub = run.hub;
    let stored = hub.store.plan(plan)?;
    let rules = current_rules(hub, &stored.plan)?;
    let policy = policy(hub, &stored.plan.source, &stored.plan.target, &rules)?;
    stored.plan.check(&policy, &stored.digest, Utc::now())?;
    for (side, changed) in
        [(&stored.plan.target, writes(&stored.plan, false)), (&stored.plan.source, writes(&stored.plan, true))]
    {
        if let (Some(id), true) = (side.profile, changed) {
            hub.store.profile(id)?.ensure_writable()?;
        }
        // Projects may have received new rules since the plan was prepared.
        let guard = crate::ops::Guard::new(hub, side.profile)?;
        let backward = std::ptr::eq(side, &stored.plan.source);
        for a in stored.plan.actions.iter().filter(|a| a.kind.changes_something() && a.kind.is_back() == backward) {
            guard.check(&paths::join(&side.path, &a.path)?, false)?;
        }
    }
    let matcher = rules.compile()?;
    let changing = || stored.plan.actions.iter().filter(|a| a.kind.changes_something());
    if let Some(a) = changing().find(|a| matcher.protected(&a.path).is_some()) {
        return Err(Error::Protected(a.path.clone().into()));
    }
    let plan = hub.store.consume_plan(plan)?.plan;

    let mut report = Deployment {
        id: Uuid::new_v4(),
        plan: plan.plan_id,
        project: plan.project_id,
        target_id: plan.target_id.clone(),
        label: plan.target_label.clone(),
        source: plan.source.clone(),
        target: plan.target.clone(),
        revision: plan.revision.clone(),
        origin: stored.origin,
        started: Utc::now(),
        finished: None,
        // Describes a run interrupted together with the program.
        code: 6,
        error: Some(msg!("deploy.unfinished")),
        items: Vec::new(),
    };
    hub.store.save_deployment(&report)?;
    let result = apply(run, &plan, &mut report).await;
    report.finished = Some(Utc::now());
    let done = report.items.iter().filter(|i| i.state == TransferState::Done).count();
    let failed = report.items.iter().filter(|i| i.state != TransferState::Done).count();
    (report.code, report.error) = match result {
        Ok(None) => (0, None),
        Ok(Some((code, text))) | Err((code, text)) => (if done > 0 && failed > 0 { 6 } else { code }, Some(text)),
    };
    hub.store.save_deployment(&report)?;
    Ok(report)
}

fn writes(plan: &Plan, back: bool) -> bool {
    plan.actions.iter().any(|a| {
        a.kind.changes_something() && matches!(a.kind, ActionKind::CreateBack | ActionKind::ReplaceBack) == back
    })
}

type Failure = (i32, Message);

fn failure(e: Error) -> Failure {
    (e.exit_code(), e.message())
}

/// Returns the first problem of individual files, or fails when nothing ran.
async fn apply(run: &Run<'_>, plan: &Plan, report: &mut Deployment) -> Result<Option<Failure>, Failure> {
    let hub = run.hub;
    let actions: Vec<&Action> = plan.actions.iter().filter(|a| a.kind.changes_something()).collect();
    let copies = save_copies(run, plan, &actions, report.id).await.map_err(failure)?;

    let mut transfers = Vec::new();
    let mut by_id = HashMap::new();
    for &a in actions.iter().filter(|a| a.kind != ActionKind::Delete) {
        let t = transfer(run, plan, a, report.id).map_err(failure)?;
        by_id.insert(t.id, a);
        transfers.push(t);
    }
    run.queue.add(transfers).map_err(failure)?;
    let ids: Vec<Uuid> = by_id.keys().copied().collect();
    let finished = tokio::select! {
        done = run.queue.wait(report.id) => done,
        () = run.cancel.cancelled() => {
            run.queue.pause(&ids).map_err(failure)?;
            run.queue.wait(report.id).await
        }
    };

    let mut problem = None;
    let mut published = Vec::new();
    for t in &finished {
        let Some(&a) = by_id.get(&t.id) else { continue };
        if t.state == TransferState::Done {
            published.push((a, t.source_state.clone()));
        } else if problem.is_none() {
            let text = t.error.clone().unwrap_or_else(|| t.state.label().into());
            problem = Some((t.code.unwrap_or(1), text));
        }
        report.items.push(Item {
            path: a.path.clone(),
            kind: a.kind,
            size: t.size,
            state: t.state,
            verification: t.verification,
            error: t.error.clone(),
        });
    }

    let deletes: Vec<_> = actions.iter().copied().filter(|a| a.kind == ActionKind::Delete).collect();
    let mut removed = Vec::new();
    for a in deletes {
        let result = if problem.is_some() || run.cancel.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            remove(hub, plan, a).await
        };
        let (state, error) = match &result {
            Ok(()) => (TransferState::Done, None),
            Err(Error::Cancelled) => (TransferState::Cancelled, Some(msg!("deploy.deletes_stopped"))),
            Err(e) => (TransferState::Failed, Some(e.message())),
        };
        if let Err(e) = result {
            problem.get_or_insert_with(|| failure(e));
        } else {
            removed.push(a);
        }
        let _ = hub.store.log(&[Event {
            time: Utc::now(),
            job: Some(report.id),
            profile: plan.target.profile,
            operation: Operation::Delete,
            path: a.path.clone(),
            size: 0,
            outcome: state,
            detail: error.clone().unwrap_or_default(),
        }]);
        report.items.push(Item {
            path: a.path.clone(),
            kind: a.kind,
            size: 0,
            state,
            verification: Verification::None,
            error,
        });
    }
    record(hub, plan, &published, &removed, copies).await.map_err(failure)?;
    if problem.is_none() && run.cancel.is_cancelled() {
        problem = Some(failure(Error::Cancelled));
    }
    Ok(problem)
}

/// Both ends of an action in the direction of the data.
fn ends(plan: &Plan, a: &Action) -> Result<(Location, Location)> {
    let source = place(&plan.source, a.from.as_deref().unwrap_or(&a.path))?;
    let target = place(&plan.target, &a.path)?;
    Ok(if matches!(a.kind, ActionKind::CreateBack | ActionKind::ReplaceBack) {
        (target, source)
    } else {
        (source, target)
    })
}

fn transfer(run: &Run<'_>, plan: &Plan, a: &Action, job: Uuid) -> Result<Transfer> {
    let (source, target) = ends(plan, a)?;
    let back = matches!(a.kind, ActionKind::CreateBack | ActionKind::ReplaceBack);
    let (from, to) = if back { (&a.target, &a.source) } else { (&a.source, &a.target) };
    // An interrupted transfer of the same content continues its part file.
    let previous = run.queue.take_interrupted(&source, &target, from.as_ref())?;
    let mut t = previous.unwrap_or_else(|| Transfer::new(job, source, target, a.size));
    t.job = job;
    t.text = a.text;
    t.append = a.kind == ActionKind::Resume;
    t.source_state.clone_from(from);
    t.target_state = Some(to.clone());
    t.verify_content = run.verify || from.as_ref().is_some_and(|s| s.sha256.is_some());
    Ok(t)
}

async fn remove(hub: &Hub, plan: &Plan, a: &Action) -> Result<()> {
    let target = hub.open(plan.target.profile, Access::Write).await?;
    let path = place(&plan.target, &a.path)?.path;
    match (target.stat(&path).await?, &a.target) {
        (None, _) => Ok(()),
        (Some(now), Some(expected)) if now.kind == EntryKind::File && now.signature().same_state(expected) => {
            target.remove_file(&path).await
        }
        _ => Err(Error::Conflict(msg!("deploy.changed", path))),
    }
}

/// Location of a saved copy.
pub fn copy_path(backups: &Path, copy: &Backup) -> PathBuf {
    backups.join(copy.job.to_string()).join(copy.id.to_string())
}

/// Saves everything the plan is going to replace or delete.
async fn save_copies(run: &Run<'_>, plan: &Plan, actions: &[&Action], job: Uuid) -> Result<Vec<Backup>> {
    let old = |a: &Action| {
        // Every byte of a continued file stays where it is.
        if a.kind == ActionKind::Resume {
            None
        } else if matches!(a.kind, ActionKind::CreateBack | ActionKind::ReplaceBack) {
            a.source.clone()
        } else {
            a.target.clone()
        }
    };
    let needed: u64 = actions.iter().filter_map(|a| old(a)).map(|s| s.size).sum();
    if needed > 0 && protect::free_space(run.backups).is_some_and(|free| free < needed.saturating_add(RESERVE)) {
        return Err(Error::Denied(msg!("deploy.no_space", size = needed.div_ceil(1_000_000))));
    }
    let dir = run.backups.join(job.to_string());
    if needed > 0 {
        tokio::fs::create_dir_all(&dir).await?;
    }
    let kept = actions.iter().filter(|a| a.kind != ActionKind::Resume);
    let copies = futures::stream::iter(kept.map(|&a| {
        let state = old(a);
        async move {
            let back = matches!(a.kind, ActionKind::CreateBack | ActionKind::ReplaceBack);
            let place = if back { ends(plan, a)?.1 } else { place(&plan.target, &a.path)? };
            let mut copy = Backup {
                id: Uuid::new_v4(),
                job,
                created: Utc::now(),
                profile: place.profile,
                path: place.path,
                relative: a.path.clone(),
                existed: state.is_some(),
                size: 0,
                sha256: String::new(),
                after: None,
            };
            if let Some(expected) = state {
                if run.cancel.is_cancelled() {
                    return Err(Error::Cancelled);
                }
                save_copy(run, &mut copy, &expected).await?;
            }
            Ok(copy)
        }
    }))
    .boxed()
    .buffer_unordered(PARALLEL)
    .try_collect::<Vec<_>>()
    .await;
    let copies = match copies {
        Ok(copies) => copies,
        Err(e) => {
            // Nothing was changed, so incomplete copies have no use.
            let _ = tokio::fs::remove_dir_all(&dir).await;
            return Err(e);
        }
    };
    run.hub.store.save_backups(&copies)?;
    Ok(copies)
}

async fn save_copy(run: &Run<'_>, copy: &mut Backup, expected: &Signature) -> Result<()> {
    let lease = run.hub.open(copy.profile, Access::Read).await?;
    let now =
        lease.stat(&copy.path).await?.ok_or_else(|| Error::Conflict(msg!("deploy.vanished", path = copy.path)))?;
    if !now.signature().same_state(expected) {
        return Err(Error::Conflict(msg!("deploy.changed", path = copy.path)));
    }
    let path = copy_path(run.backups, copy);
    let mut file = tokio::fs::File::create_new(&path).await?;
    let mut reader = lease.read(&copy.path, 0).await?;
    let mut hash = Sha256::new();
    while let Some(chunk) = reader.next().await? {
        hash.update(&chunk);
        copy.size += chunk.len() as u64;
        file.write_all(&chunk).await?;
    }
    file.sync_all().await?;
    drop(file);
    copy.sha256 = hex::encode(hash.finalize());
    let stored = local::Local.sha256(&local::from_native(&path)).await?;
    if copy.size != now.size || stored.as_deref() != Some(&copy.sha256) {
        return Err(Error::Integrity(msg!("deploy.bad_copy", path = copy.path)));
    }
    Ok(())
}

/// Stores the new common state and the state left by the change.
async fn record(
    hub: &Hub,
    plan: &Plan,
    published: &[(&Action, Option<Signature>)],
    removed: &[&Action],
    mut copies: Vec<Backup>,
) -> Result<()> {
    let after: HashMap<String, Option<Signature>> = futures::stream::iter(published.iter().map(|(a, _)| async move {
        let written = ends(plan, a)?.1;
        let state = hub.open(written.profile, Access::Read).await?.stat(&written.path).await?;
        Ok::<_, Error>((a.path.clone(), state.map(|e| e.signature())))
    }))
    .boxed()
    .buffer_unordered(PARALLEL)
    .filter_map(async |r| r.ok())
    .collect()
    .await;

    let mut agreed = BTreeMap::new();
    let restoring = matches!(plan.revision, Some(Revision::Restore(_)));
    for (a, source) in published {
        let back = matches!(a.kind, ActionKind::CreateBack | ActionKind::ReplaceBack);
        let state = match (source.clone(), after.get(&a.path).cloned().flatten()) {
            // Content restored from a copy has no counterpart in the source.
            _ if plan.revision.is_some() => None,
            // The new name exists only in the target.
            _ if a.kind == ActionKind::Rename => None,
            (Some(from), Some(to)) => Some(if back { (to, from) } else { (from, to) }),
            _ => None,
        };
        agreed.insert(a.path.clone(), state);
    }
    agreed.extend(removed.iter().map(|a| (a.path.clone(), None)));
    let origin = match (&plan.revision, plan.project_id) {
        (Some(_), Some(project)) => hub
            .store
            .find_project(&project.to_string())
            .ok()
            .map(|p| Location { profile: None, path: local::from_native(Path::new(&p.local_root)) }),
        (Some(_), None) => None,
        (None, _) => Some(plan.source.clone()),
    };
    if let Some(origin) = origin {
        hub.store.update_baseline(&pair_key(&origin, &plan.target), &agreed)?;
    }
    if restoring || !copies.is_empty() {
        for copy in &mut copies {
            copy.after = after.get(&copy.relative).cloned().flatten();
        }
        hub.store.save_backups(&copies)?;
    }
    Ok(())
}

/// Plan that brings back files saved before a deployment.
///
/// Files changed since then are conflicts. New files are deleted only with
/// `withdraw`. An empty `selection` means all files.
pub async fn prepare_restore(
    hub: &Hub,
    backups: &Path,
    job: Uuid,
    selection: &[String],
    withdraw: bool,
) -> Result<Plan> {
    let done = hub.store.deployment(job)?;
    let changed: HashMap<&str, &Item> =
        done.items.iter().filter(|i| i.state == TransferState::Done).map(|i| (i.path.as_str(), i)).collect();
    // An interrupted run has no complete list of results.
    let known = |c: &Backup| done.finished.is_none() || changed.contains_key(c.relative.as_str());
    let mut copies = hub.store.backups_of(job)?;
    copies.retain(|c| {
        known(c) && c.profile == done.target.profile && (selection.is_empty() || selection.contains(&c.relative))
    });
    copies.sort_by(|a, b| a.relative.cmp(&b.relative));
    if copies.is_empty() {
        return Err(Error::NotFound(msg!("deploy.no_copies")));
    }
    let source = Location { profile: None, path: local::from_native(&backups.join(job.to_string())) };
    let target = hub.open(done.target.profile, Access::Read).await?;
    let actions = futures::stream::iter(copies.iter().map(|c| {
        let target = &target;
        async move {
            let now = target.stat(&c.path).await?;
            let state = now.as_ref().map(|e| e.signature());
            let untouched = match (&c.after, &state) {
                (Some(after), Some(now)) => after.same_state(now),
                (None, None) => true,
                _ => false,
            };
            let copy =
                if c.existed { local::Local.stat(&local::from_native(&copy_path(backups, c))).await? } else { None };
            let (kind, reason) = match (c.existed, &state) {
                (true, _) if copy.is_none() => (ActionKind::Blocked, msg!("reason.copy_gone")),
                (false, None) => (ActionKind::Skip, msg!("reason.already_gone")),
                _ if !untouched => (ActionKind::Conflict, msg!("reason.changed_later")),
                (true, None) => (ActionKind::Create, msg!("reason.restore_deleted")),
                (true, Some(_)) => (ActionKind::Replace, msg!("reason.restore")),
                (false, Some(_)) if withdraw => (ActionKind::Delete, msg!("reason.withdraw")),
                (false, Some(_)) => (ActionKind::Skip, msg!("reason.new_stays")),
            };
            let from = copy.map(|e| Signature { sha256: Some(c.sha256.clone()), ..e.signature() });
            Ok::<_, Error>(Action {
                path: c.relative.clone(),
                from: Some(c.id.to_string()),
                kind,
                size: if kind.changes_something() { c.size } else { 0 },
                reason,
                source: from,
                target: state,
                text: false,
                spare: None,
                resumable: false,
            })
        }
    }))
    .boxed()
    .buffered(PARALLEL)
    .try_collect::<Vec<_>>()
    .await?;
    let mut plan = Plan::new(
        t!("deploy.restoring", label = done.label),
        Mode::Update,
        source,
        done.target.clone(),
        String::new(),
        actions,
    );
    (plan.project_id, plan.target_id) = (done.project, done.target_id.clone());
    plan.revision = Some(Revision::Restore(job));
    plan.policy = policy(hub, &plan.source, &plan.target, &current_rules(hub, &plan)?)?;
    Ok(plan)
}
