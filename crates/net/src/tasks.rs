//! Carrying out tasks at a chosen time and on demand.

use std::collections::BTreeMap;
use std::fs::{File, TryLockError};
use std::path::Path;
use std::sync::Arc;

use chrono::{Duration, Local, Utc};
use plikret_core::i18n::Message;
use plikret_core::model::{Environment, Location, TransferState};
use plikret_core::plan::{ActionKind, Mode, Options, Plan};
use plikret_core::rules::RuleSet;
use plikret_core::steps::Steps;
use plikret_core::tasks::{ORIGIN, State, Task, What};
use plikret_core::text::size;
use plikret_core::{Error, Result, msg};
use tokio_util::sync::CancellationToken;

use crate::archive;
use crate::deploy::{self, Pair, Run};
use crate::hub::{Hub, lock};
use crate::queue::Queue;

/// Attempts made when the server cannot be reached.
const ATTEMPTS: u8 = 3;
const PAUSE: Duration = Duration::minutes(5);
/// The whole list of deletions is shown to a person, so their number is not limited.
const DELETES: usize = 1_000_000;

/// Everything a task needs from the program.
pub struct Desk<'a> {
    pub hub: &'a Hub,
    /// Queue for plain copies between directories.
    pub queue: &'a (dyn Fn(&Location, &Location) -> Result<Arc<Queue>> + Sync),
    pub backups: &'a Path,
    /// Directory for locks shared by all programs with the same data.
    pub work: &'a Path,
    pub cancel: &'a CancellationToken,
    pub progress: archive::Progress<'a>,
}

/// How long a plan left for a person can be approved. Tasks run at night, and
/// every file is compared with the plan again before it changes.
const VALIDITY: chrono::Duration = chrono::Duration::days(7);

/// Result of a finished run.
#[derive(Clone, Debug)]
pub struct Done {
    pub text: Message,
    /// Part of the work was not done.
    pub failed: bool,
    /// A plan waits for a consent.
    pub waiting: Option<uuid::Uuid>,
}

/// Whether the task can start without a person unlocking the vault.
pub fn is_ready(hub: &Hub, task: &Task) -> Result<bool> {
    let vault = lock(&hub.vault);
    if !vault.is_locked() {
        return Ok(true);
    }
    let mut secrets = task.secrets();
    let places = match &task.what {
        What::Archive { source, .. } => vec![source],
        What::Copy { source, target, .. } => vec![source, target],
    };
    for id in places.into_iter().filter_map(|p| p.profile) {
        let mut next = Some(id);
        for _ in 0..4 {
            let Some(id) = next else { break };
            // A missing server is reported by the run itself, which records the failure.
            let Ok(profile) = hub.store.profile(id) else { break };
            secrets.push(profile.secret_id());
            next = profile.jump;
        }
    }
    Ok(!matches!(task.what, What::Archive { .. }) && !secrets.iter().any(|s| vault.contains(s)))
}

/// Carries out a task and records the result. A server that cannot be reached
/// is tried again after a pause.
///
/// A run that nobody `asked` for is skipped when another program has done it
/// since the task was found.
pub async fn carry_out(desk: &Desk<'_>, task: &Task, asked: bool) -> Result<Done> {
    let path = desk.work.join(format!("task-{}.lock", task.id));
    let held = File::options().create(true).truncate(false).write(true).open(path)?;
    match held.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(Error::Conflict(msg!("tasks.running", name = task.name))),
        Err(TryLockError::Error(e)) => return Err(e.into()),
    }
    let store = &desk.hub.store;
    let before = store.task_state(task.id)?;
    if !asked && task.due(&before, Local::now()).is_none() {
        return Ok(Done { text: msg!("tasks.already_done"), failed: false, waiting: None });
    }
    if !is_ready(desk.hub, task)? {
        return Err(Error::VaultLocked);
    }
    let mut state = State { started: Some(Utc::now()), attempts: before.attempts, ..State::default() };
    // Read after an interruption of the program.
    (state.failed, state.text) = (true, Some(msg!("tasks.interrupted")));
    store.set_task_state(task.id, &state)?;
    let result = match &task.what {
        What::Archive { .. } => copy_site(desk, task).await,
        What::Copy { source, target, replace, mirror } => {
            copy_files(desk, task, source, target, *replace, *mirror).await
        }
    };
    state.finished = Some(Utc::now());
    (state.failed, state.text) = match &result {
        Ok(done) => (done.failed, Some(done.text.clone())),
        Err(e) => (true, Some(e.message())),
    };
    let again = matches!(result, Err(Error::Connection(_))) && state.attempts + 1 < ATTEMPTS;
    state.attempts = if again { state.attempts + 1 } else { 0 };
    state.retry = again.then(|| Utc::now() + PAUSE);
    store.set_task_state(task.id, &state)?;
    result
}

async fn copy_site(desk: &Desk<'_>, task: &Task) -> Result<Done> {
    let report = archive::run(desk.hub, task, desk.cancel, desk.progress).await?;
    if let Some(why) = report.unpruned {
        let text = msg!("tasks.not_pruned", files = report.files).nest("why", why);
        return Ok(Done { text, failed: true, waiting: None });
    }
    let text = match report.missing.first() {
        None => msg!("tasks.copied", files = report.files, size = size(report.bytes), read = report.read),
        Some((path, why)) => msg!("tasks.incomplete", missing = report.missing.len(), path).nest("why", why.clone()),
    };
    Ok(Done { text, failed: !report.missing.is_empty(), waiting: None })
}

async fn prepare(desk: &Desk<'_>, task: &Task, source: &Location, target: &Location, mirror: bool) -> Result<Plan> {
    let profile = target.profile.map(|id| desk.hub.store.profile(id)).transpose()?;
    let place = profile.as_ref().map_or_else(|| target.path.clone(), deploy::describe);
    let pair = Pair {
        label: format!("{} ({place})", task.name),
        project: None,
        source: source.clone(),
        target: target.clone(),
        rules: RuleSet::default(),
        only: None,
        range: None,
        steps: Steps::default(),
    };
    let options = Options {
        max_deletes: DELETES,
        max_delete_percent: 100,
        ..Options::new(if mirror { Mode::Mirror } else { Mode::Update })
    };
    Ok(deploy::prepare(desk.hub, &pair, options, desk.cancel, &|_| {}).await?.plan)
}

/// Gives the same decision to all actions of the chosen kinds.
fn decide(plan: Plan, kinds: &[ActionKind], to: ActionKind) -> Plan {
    let chosen: BTreeMap<_, _> =
        plan.actions.iter().filter(|a| kinds.contains(&a.kind)).map(|a| (a.path.clone(), to)).collect();
    if chosen.is_empty() { plan } else { plan.with_decisions(&chosen) }
}

/// Leaves a plan for a person.
fn leave(desk: &Desk<'_>, task: &Task, plan: &Plan) -> Result<()> {
    let plan = Plan { expires_at: plan.created_at + VALIDITY, ..plan.clone() };
    desk.hub.store.save_plan(&plan, &task.origin()).map(|_| ())
}

async fn copy_files(
    desk: &Desk<'_>,
    task: &Task,
    source: &Location,
    target: &Location,
    replace: bool,
    mirror: bool,
) -> Result<Done> {
    let store = &desk.hub.store;
    let profile = target.profile.map(|id| store.profile(id)).transpose()?;
    if let Some(profile) = &profile {
        profile.ensure_writable()?;
    }
    let existing = [ActionKind::Conflict, ActionKind::Replace];
    let settle = |plan| decide(plan, &existing, if replace { ActionKind::Replace } else { ActionKind::Skip });
    let plan = settle(prepare(desk, task, source, target, mirror).await?);
    // An earlier plan described a state that may have changed since.
    store.withdraw_plans(&task.origin())?;
    let unknown = plan.actions.iter().filter(|a| a.kind == ActionKind::Blocked).count();
    let plan = decide(plan, &[ActionKind::Blocked], ActionKind::Skip);
    let waits = |plan: &Plan| Done {
        text: msg!("tasks.waiting", count = plan.summary().writes + plan.summary().deletes),
        failed: false,
        waiting: Some(plan.plan_id),
    };
    if profile.is_some_and(|p| p.environment == Environment::Prod) && plan.changes_something() {
        leave(desk, task, &plan)?;
        return Ok(waits(&plan));
    }
    // Deletions wait for a person, but new content does not wait for them.
    let deletes = plan.summary().deletes > 0;
    let plan = if deletes { without_deletions(&plan) } else { plan };
    let mut copied = 0;
    if plan.changes_something() {
        let digest = store.save_plan(&plan, ORIGIN)?;
        // Creating the task was the consent for this kind of changes.
        store.decide_plan(plan.plan_id, &digest, true)?;
        let queue = (desk.queue)(source, target)?;
        let run = Run { hub: desk.hub, queue: &queue, backups: desk.backups, verify: false, cancel: desk.cancel };
        let done = deploy::execute(&run, plan.plan_id).await?;
        copied = done.items.iter().filter(|i| i.state == TransferState::Done).count();
        if let Some(error) = done.error {
            if done.code == 8 {
                return Err(Error::Cancelled);
            }
            let text = msg!("tasks.copy_failed", done = copied, total = done.items.len()).nest("why", error);
            return Ok(Done { text, failed: true, waiting: None });
        }
    }
    if deletes {
        let rest = settle(prepare(desk, task, source, target, true).await?);
        let rest = decide(rest, &[ActionKind::Blocked], ActionKind::Skip);
        if rest.changes_something() {
            leave(desk, task, &rest)?;
            return Ok(waits(&rest));
        }
    }
    Ok(match unknown {
        0 => Done { text: msg!("tasks.files_copied", count = copied), failed: false, waiting: None },
        _ => Done { text: msg!("tasks.unreadable", count = unknown), failed: true, waiting: None },
    })
}

/// Same plan with every deletion left out.
fn without_deletions(plan: &Plan) -> Plan {
    decide(plan.clone(), &[ActionKind::Delete], ActionKind::Skip)
}
