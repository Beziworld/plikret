//! Plans: presentation, consent and execution.
//!
//! Every command that changes files on a server goes through [`carry_out`].

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use plikret_core::git;
use plikret_core::location::write_atomic;
use plikret_core::model::{Deployment, Environment, Profile, TransferState};
use plikret_core::plan::{ActionKind, Mode, Options, Plan};
use plikret_core::store::{PlanState, StoredPlan};
use plikret_core::{Error, Result, msg, t};
use plikret_net::deploy::{self, Pair, Run};
use plikret_net::steps;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::args::{Consent, ModeArg, Of, PlanRef, Releases};
use crate::console::{printable, size, table};
use crate::session::Session;

/// Longest list of files shown on the terminal.
const SHOWN: usize = 200;

/// Decisions given together with the command.
#[derive(Clone, Copy, Default)]
pub struct Decisions {
    pub replace: bool,
    pub skip_existing: bool,
    /// The way of treating existing files was chosen before the comparison.
    pub chosen: bool,
    pub verify: bool,
}

/// Plan together with descriptions in the selected language.
pub fn plan_json(plan: &Plan) -> Result<Value> {
    let mut value = serde_json::to_value(plan)?;
    if let Some(actions) = value["actions"].as_array_mut() {
        for (item, action) in actions.iter_mut().zip(&plan.actions) {
            item["reasonText"] = action.reason.to_string().into();
        }
    }
    Ok(value)
}

pub fn deployment_json(d: &Deployment) -> Result<Value> {
    let mut value = serde_json::to_value(d)?;
    value["errorText"] = json!(d.error.as_ref().map(ToString::to_string));
    if let Some(items) = value["items"].as_array_mut() {
        for (item, source) in items.iter_mut().zip(&d.items) {
            item["errorText"] = json!(source.error.as_ref().map(ToString::to_string));
        }
    }
    Ok(value)
}

pub fn plan_text(plan: &Plan) -> String {
    let s = plan.summary();
    let important: Vec<_> = plan.actions.iter().filter(|a| a.kind != ActionKind::Skip).collect();
    let mut rows: Vec<_> = important
        .iter()
        .take(SHOWN)
        .map(|a| {
            vec![
                a.kind.label(),
                a.path.clone(),
                if a.size > 0 { size(a.size) } else { String::new() },
                a.reason.to_string(),
            ]
        })
        .collect();
    if important.len() > SHOWN {
        rows.push(vec!["...".into(), t!("cli.more", count = important.len() - SHOWN)]);
    }
    let summary = t!(
        "cli.summary",
        writes = s.writes,
        size = size(s.bytes),
        deletes = s.deletes,
        conflicts = s.conflicts + s.blocked,
        skipped = s.skipped
    );
    [printable(&plan.target_label), table(&rows), steps_text(plan), summary]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Everything the plan does besides changing files.
fn steps_text(plan: &Plan) -> String {
    let rows: Vec<_> = plan.other_work().into_iter().map(|(label, text)| vec![label, text]).collect();
    if plan.steps.commands().next().is_some() {
        return format!("{}\n{}", table(&rows), t!("steps.no_undo"));
    }
    table(&rows)
}

/// Results of the steps; the output is shown only for those that failed.
fn outcomes_text(d: &Deployment) -> String {
    let mut out = Vec::new();
    for s in &d.steps {
        let result = s.error.as_ref().map_or_else(|| TransferState::Done.label(), ToString::to_string);
        out.push(table(&[vec![s.stage.label(), s.what.clone(), result]]));
        if s.error.is_some() && !s.output.trim().is_empty() {
            out.push(s.output.trim().lines().map(|l| format!("  {}", printable(l))).collect::<Vec<_>>().join("\n"));
        }
    }
    out.join("\n")
}

pub fn deployment_text(d: &Deployment) -> String {
    let rows: Vec<_> = d
        .items
        .iter()
        .take(SHOWN)
        .map(|i| {
            let detail = i.error.as_ref().map_or_else(
                || if i.kind == ActionKind::Delete { String::new() } else { i.verification.label() },
                ToString::to_string,
            );
            vec![i.kind.label(), i.path.clone(), i.state.label(), detail]
        })
        .collect();
    let done = d.items.iter().filter(|i| i.state == TransferState::Done).count();
    let result = match &d.error {
        Some(e) => t!("cli.run_failed", id = d.id, done, total = d.items.len(), error = e),
        None => t!("cli.run_done", id = d.id, done),
    };
    [printable(&d.label), table(&rows), outcomes_text(d), result]
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub async fn compare(session: &Session, pair: &Pair, options: Options) -> Result<Plan> {
    for profile in [pair.source.profile, pair.target.profile].into_iter().flatten() {
        session.connect(&session.store.profile(profile)?).await?;
    }
    let progress = |count: usize| session.console.progress(&t!("cli.comparing", count));
    let prepared = deploy::prepare(&session.hub, pair, options, &session.cancel, &progress).await;
    session.console.progress("");
    Ok(prepared?.plan)
}

/// Applies decisions about existing files, then obtains consent and executes.
pub async fn carry_out(session: &Session, plan: Plan, decisions: Decisions) -> Result<i32> {
    for profile in deploy::changed_profiles(&session.hub, &plan)? {
        profile.ensure_writable()?;
    }
    let plan = settle(session, plan, decisions)?;
    if plan.summary().conflicts + plan.summary().blocked > 0 {
        session.console.result(&plan_json(&plan)?, || plan_text(&plan));
        return Err(Error::Conflict(msg!(
            "plan.unresolved",
            count = plan.summary().conflicts + plan.summary().blocked
        )));
    }
    if !plan.changes_something() {
        session.console.result(&plan_json(&plan)?, || plan_text(&plan));
        return Ok(0);
    }
    let digest = session.store.save_plan(&plan, "cli")?;
    let agreed = decisions.replace || (decisions.chosen && deploy::is_settled(&plan));
    consent(session, &plan, &digest, agreed)?;
    execute(session, &plan, decisions.verify).await
}

fn settle(session: &Session, plan: Plan, decisions: Decisions) -> Result<Plan> {
    let of = |kinds: &[ActionKind], to: ActionKind| -> BTreeMap<String, ActionKind> {
        plan.actions.iter().filter(|a| kinds.contains(&a.kind)).map(|a| (a.path.clone(), to)).collect()
    };
    if decisions.skip_existing {
        return Ok(plan.with_decisions(&of(&[ActionKind::Conflict, ActionKind::Replace], ActionKind::Skip)));
    }
    let conflicts = of(&[ActionKind::Conflict], ActionKind::Replace);
    // Choosing one side automatically is acceptable only in one direction.
    if conflicts.is_empty() || plan.mode == Mode::TwoWay {
        return Ok(plan);
    }
    if !decisions.replace {
        if !session.console.interactive {
            return Ok(plan);
        }
        session.console.note(plan_text(&plan));
        session.console.confirm(&msg!("cli.replace_question", count = conflicts.len()))?;
    }
    Ok(plan.with_decisions(&conflicts))
}

/// Records a consent for exactly this plan.
fn consent(session: &Session, plan: &Plan, digest: &str, agreed: bool) -> Result<()> {
    let profiles = deploy::changed_profiles(&session.hub, plan)?;
    let production = profiles.iter().find(|p| p.environment == Environment::Prod);
    let needed = profiles.iter().any(|p| deploy::needs_consent(plan, Some(p))) || deploy::needs_consent(plan, None);
    let given = !needed || (agreed && production.is_none() && plan.summary().deletes == 0);
    if !given {
        if !session.console.interactive {
            session.console.note(plan_text(plan));
            return Err(Error::Consent(msg!("cli.plan_waits", id = plan.plan_id)));
        }
        ask(session, plan, production)?;
    }
    session.store.decide_plan(plan.plan_id, digest, true)
}

fn ask(session: &Session, plan: &Plan, production: Option<&Profile>) -> Result<()> {
    session.console.note(plan_text(plan));
    match production {
        Some(p) => {
            session.console.confirm_by_name(&msg!("cli.production_question", name = printable(&p.name)), &p.name)
        }
        None => session.console.confirm(&msg!("cli.execute_question")),
    }
}

async fn execute(session: &Session, plan: &Plan, verify: bool) -> Result<i32> {
    let done = perform(session, plan, verify).await?;
    session.console.result(&deployment_json(&done)?, || deployment_text(&done));
    Ok(done.code)
}

/// Executes an approved plan without printing anything to the standard output.
pub async fn perform(session: &Session, plan: &Plan, verify: bool) -> Result<Deployment> {
    let own = session.queue(&plan.source, &plan.target)?;
    let backups = session.data.backups();
    let run = Run { hub: &session.hub, queue: &own.queue, backups: &backups, verify, cancel: &session.cancel };
    let watch = async {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            let s = own.queue.totals();
            session.console.progress(&t!(
                "cli.progress",
                waiting = s.waiting + s.running,
                done = s.finished,
                size = size(s.bytes_left)
            ));
        }
    };
    let done = tokio::select! {
        done = deploy::execute(&run, plan.plan_id) => done,
        () = watch => unreachable!("progress is reported until the end"),
    };
    session.console.progress("");
    done
}

pub async fn plan(
    session: &Session,
    of: &Of,
    mode: ModeArg,
    max_deletes: Option<usize>,
    commits: Option<&str>,
    out: Option<&Path>,
) -> Result<i32> {
    let project = session.store.find_project(&of.project)?;
    let target = project
        .targets
        .get(&of.target)
        .ok_or_else(|| Error::NotFound(msg!("deploy.target_gone", target = of.target)))?;
    let profile = session.store.profile(target.profile)?;
    let mut options = Options::new(mode.into());
    if let Some(limit) = max_deletes {
        options.max_deletes = limit;
    }
    let mut pair = Pair::of_project(&project, &of.target, &profile)?;
    if let Some(range) = commits {
        let (from, to) = range.split_once("..").unwrap_or((range, ""));
        let to = if to.is_empty() { "HEAD" } else { to };
        pair.range = Some(git::changes(Path::new(&project.local_root), from, to)?);
    }
    let plan = compare(session, &pair, options).await?;
    session.store.save_plan(&plan, "cli")?;
    let json = plan_json(&plan)?;
    if let Some(path) = out {
        write_atomic(path, serde_json::to_string_pretty(&json)?.as_bytes())?;
    }
    session.console.result(&json, || format!("{}\n{}", plan_text(&plan), t!("cli.plan_id", id = plan.plan_id)));
    Ok(0)
}

/// Finds the locally stored plan; a file must match it exactly.
fn stored(session: &Session, which: &PlanRef) -> Result<StoredPlan> {
    let Some(path) = &which.plan else {
        return session.store.plan(which.id.unwrap_or_default());
    };
    let file: Plan = serde_json::from_slice(&std::fs::read(path)?)?;
    let stored = session.store.plan(file.plan_id)?;
    if file.digest()? != stored.digest {
        return Err(Error::Conflict(msg!("plan.altered")));
    }
    Ok(stored)
}

pub fn show(session: &Session, which: &PlanRef) -> Result<i32> {
    let stored = stored(session, which)?;
    session.console.result(&plan_json(&stored.plan)?, || plan_text(&stored.plan));
    Ok(0)
}

pub async fn apply(session: &Session, which: &PlanRef, replace: bool, verify: bool) -> Result<i32> {
    let stored = stored(session, which)?;
    for profile in [stored.plan.source.profile, stored.plan.target.profile].into_iter().flatten() {
        session.connect(&session.store.profile(profile)?).await?;
    }
    if !stored.plan.changes_something() && stored.plan.summary().conflicts == 0 {
        session.console.result(&plan_json(&stored.plan)?, || plan_text(&stored.plan));
        return Ok(0);
    }
    // Unresolved items make the plan impossible to execute, so no question is asked.
    let open = stored.plan.summary().conflicts + stored.plan.summary().blocked;
    if open > 0 {
        return Err(Error::Conflict(msg!("plan.unresolved", count = open)));
    }
    if stored.state == PlanState::Pending {
        if chrono::Utc::now() >= stored.plan.expires_at {
            return Err(Error::Conflict(msg!("plan.expired")));
        }
        // A plan of an agent needs a person, whatever it contains.
        if stored.origin == crate::mcp::ORIGIN {
            decide(session, stored.plan.plan_id, true)?;
        } else {
            consent(session, &stored.plan, &stored.digest, replace)?;
        }
    }
    execute(session, &stored.plan, verify).await
}

/// Decision of a person about a plan; it always needs a terminal.
fn decide(session: &Session, id: Uuid, approve: bool) -> Result<()> {
    let stored = session.store.plan(id)?;
    if approve {
        let profiles = deploy::changed_profiles(&session.hub, &stored.plan)?;
        ask(session, &stored.plan, profiles.iter().find(|p| p.environment == Environment::Prod))?;
    }
    session.store.decide_plan(id, &stored.digest, approve)
}

pub fn consents(session: &Session, action: Consent) -> Result<i32> {
    match action {
        Consent::List => {
            let mut plans = session.store.pending_plans()?;
            // Consent does not start a plan, so approved ones stay visible.
            plans.extend(session.store.approved_plans()?);
            let json: Vec<_> = plans
                .iter()
                .map(|p| {
                    let s = p.plan.summary();
                    json!({"plan": p.plan.plan_id, "state": p.state, "origin": p.origin, "label": p.plan.target_label, "expiresAt": p.plan.expires_at,
                        "writes": s.writes, "deletes": s.deletes, "bytes": s.bytes})
                })
                .collect();
            let row = |p: &StoredPlan| {
                let s = p.plan.summary();
                vec![
                    p.plan.plan_id.to_string(),
                    p.origin.clone(),
                    p.plan.target_label.clone(),
                    t!("cli.counts", writes = s.writes, deletes = s.deletes),
                    if p.state == PlanState::Approved {
                        format!("plikret apply {}", p.plan.plan_id)
                    } else {
                        String::new()
                    },
                ]
            };
            session.console.result(&json.into(), || table(&plans.iter().map(row).collect::<Vec<_>>()));
        }
        Consent::Approve { id: plan } => {
            decide(session, plan, true)?;
            session.console.result(&json!({"plan": plan, "state": "approved"}), || t!("cli.approved", id = plan));
        }
        Consent::Reject { id: plan } => {
            decide(session, plan, false)?;
            session.console.result(&json!({"plan": plan, "state": "rejected"}), || t!("cli.rejected", id = plan));
        }
    }
    Ok(0)
}

pub async fn releases(session: &Session, action: Releases) -> Result<i32> {
    let (Releases::List { of } | Releases::Return { of, .. }) = &action;
    let project = session.store.find_project(&of.project)?;
    let target = project
        .targets
        .get(&of.target)
        .ok_or_else(|| Error::NotFound(msg!("deploy.target_gone", target = of.target)))?;
    session.connect(&session.store.profile(target.profile)?).await?;
    if let Releases::Return { release, .. } = &action {
        let plan = deploy::prepare_return(&session.hub, &project, &of.target, release.as_deref()).await?;
        return carry_out(session, plan, Decisions::default()).await;
    }
    let current = steps::current(&session.hub, target.profile, &target.root, &session.cancel).await?;
    let list = steps::releases(&session.hub, target.profile, &target.root).await?;
    let serves = |id: &String| Some(id) == current.as_ref();
    let json: Vec<_> = list.iter().map(|id| json!({"id": id, "current": serves(id)})).collect();
    let row = |id: &String| vec![id.clone(), if serves(id) { t!("steps.current") } else { String::new() }];
    session.console.result(&json.into(), || table(&list.iter().map(row).collect::<Vec<_>>()));
    Ok(0)
}

pub fn report(session: &Session, of: &Of, last: bool) -> Result<i32> {
    let project = session.store.find_project(&of.project)?;
    let list = session.store.deployments(Some(project.id), Some(&of.target), if last { 1 } else { 20 })?;
    if last {
        let d = list.first().ok_or_else(|| Error::NotFound(msg!("store.deployment")))?;
        session.console.result(&deployment_json(d)?, || deployment_text(d));
        return Ok(0);
    }
    let row = |d: &Deployment| {
        let time = d.started.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string();
        vec![
            time,
            d.id.to_string(),
            d.items.len().to_string(),
            d.code.to_string(),
            d.error.as_ref().map(ToString::to_string).unwrap_or_default(),
        ]
    };
    let json = list.iter().map(deployment_json).collect::<Result<Vec<_>>>()?;
    session.console.result(&json.into(), || table(&list.iter().map(row).collect::<Vec<_>>()));
    Ok(0)
}

pub async fn restore(session: &Session, job: Uuid, files: &[String], withdraw: bool, replace: bool) -> Result<i32> {
    let deployment = session.store.deployment(job)?;
    if let Some(id) = deployment.target.profile {
        session.connect(&session.store.profile(id)?).await?;
    }
    let plan = deploy::prepare_restore(&session.hub, &session.data.backups(), job, files, withdraw).await?;
    // A later edit is never replaced by an old copy, even on request.
    if plan.summary().conflicts > 0 {
        session.console.result(&plan_json(&plan)?, || plan_text(&plan));
        return Err(Error::Conflict(msg!("plan.unresolved", count = plan.summary().conflicts)));
    }
    carry_out(session, plan, Decisions { replace, verify: true, ..Decisions::default() }).await
}
