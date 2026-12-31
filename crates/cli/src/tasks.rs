//! Tasks at a chosen time and encrypted copies of sites.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Local, Utc};
use plikret_core::flow::parse_time;
use plikret_core::sync::MIN_PASSWORD;
use plikret_core::tasks::{Database, State, Task, What, When};
use plikret_core::text::parse_size;
use plikret_core::{Error, Result, archive as format, msg, t};
use plikret_net::archive::{self, Summary};
use plikret_net::deploy;
use plikret_net::tasks::{self, Desk};
use serde_json::{Value, json};
use zeroize::Zeroizing;

use crate::admin::read_secret;
use crate::args::{CopiesOf, SiteCopies, TaskFields, Tasks};
use crate::console::{Console, size, table};
use crate::session::Session;

const KEEP: usize = 7;
/// Night, when sites are used the least.
const AT: u16 = 3 * 60;

fn moment(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%Y-%m-%d %H:%M").to_string()
}

fn next(task: &Task, state: &State) -> Option<DateTime<Utc>> {
    let now = Local::now();
    task.enabled.then(|| task.due(state, now).or_else(|| task.when.next(now))).flatten()
}

fn task_json(task: &Task, state: &State) -> Result<Value> {
    let mut value = serde_json::to_value(task)?;
    value["next"] = json!(next(task, state));
    value["last"] = json!({
        "started": state.started, "finished": state.finished, "failed": state.failed,
        "text": state.text.as_ref().map(ToString::to_string),
    });
    Ok(value)
}

/// Applies given options and returns the newly named databases.
fn change(task: &mut Task, fields: TaskFields) -> Result<Vec<Database>> {
    if let Some(at) = fields.at {
        task.when.at = parse_time(&at)?;
    }
    if let Some(days) = fields.days {
        task.when.days = When::parse_days(&days)?;
    }
    let given: Vec<_> = fields.database.iter().map(|d| Database::parse(d)).collect::<Result<_>>()?;
    match &mut task.what {
        What::Archive { databases, keep, limit, exclude, .. } => {
            *keep = fields.keep.unwrap_or(*keep);
            if let Some(text) = fields.max_size {
                let bytes = parse_size(&text).ok_or_else(|| Error::invalid(msg!("cli.bad_argument", name = text)))?;
                *limit = Some(bytes).filter(|b| *b > 0);
            }
            if !fields.exclude.is_empty() {
                *exclude = fields.exclude;
            }
            if !given.is_empty() {
                databases.clone_from(&given);
            }
        }
        What::Copy { .. } => {
            if fields.keep.is_some() || fields.max_size.is_some() || !fields.exclude.is_empty() || !given.is_empty() {
                return Err(Error::invalid(msg!("cli.archive_only")));
            }
        }
    }
    Ok(given)
}

/// Passwords for the vault. The standard input has one in each line: first the
/// password of new copies, then passwords of the databases in their order.
fn secrets(session: &Session, task: &Task, new: bool, databases: &[Database], stdin: bool) -> Result<Secrets> {
    let given = if stdin { Some(read_secret()?) } else { None };
    let mut lines = given.as_ref().map(|text| text.lines());
    let console = &session.console;
    let mut stored = Vec::new();
    if new && let What::Archive { directory, .. } = &task.what {
        let question = msg!("cli.copies_password", count = MIN_PASSWORD);
        let password = match &mut lines {
            Some(lines) => Zeroizing::new(lines.next().unwrap_or_default().to_owned()),
            None if format::exists(Path::new(directory)) => console.password(&question)?,
            None => console.new_password(&question)?,
        };
        // Creates the directory now, so a mistake shows before the first night.
        format::Archive::open_or_create(Path::new(directory), &password)?;
        stored.push((task.secret_id(), password));
    }
    for d in databases {
        let password = match &mut lines {
            Some(lines) => Zeroizing::new(lines.next().unwrap_or_default().to_owned()),
            None if console.interactive => console.password(&msg!("cli.database_password", name = d.name))?,
            None => Zeroizing::default(),
        };
        if !password.is_empty() {
            stored.push((d.secret_id(), password));
        }
    }
    Ok(stored)
}

type Secrets = Vec<(String, Zeroizing<String>)>;

fn saved(session: &Session, task: &Task) -> Result<()> {
    let state = session.store.task_state(task.id)?;
    let when = next(task, &state).map_or_else(|| t!("tasks.off"), moment);
    session.console.result(&task_json(task, &state)?, || t!("cli.task_saved", name = task.name, when));
    Ok(())
}

pub async fn tasks(session: &Session, action: Tasks) -> Result<i32> {
    let (console, store) = (&session.console, &session.store);
    match action {
        Tasks::List => {
            let list = store.tasks()?;
            let states = list.iter().map(|t| store.task_state(t.id)).collect::<Result<Vec<_>>>()?;
            let json = list.iter().zip(&states).map(|(t, s)| task_json(t, s)).collect::<Result<Vec<_>>>()?;
            console.result(&json!(json), || {
                let row = |(t, s): (&Task, &State)| {
                    let when = next(t, s).map_or_else(|| t!("tasks.off"), moment);
                    let last = s.text.as_ref().map(ToString::to_string).unwrap_or_default();
                    vec![t.name.clone(), t.when.label(), when, last]
                };
                table(&list.iter().zip(&states).map(row).collect::<Vec<_>>())
            });
        }
        Tasks::Add { task: name, from, archive, to, replace, mirror, fields, stdin } => {
            session.unlock()?;
            let (source, _) = session.place(&from).await?;
            let what = match (archive, to) {
                (Some(directory), _) => What::Archive {
                    source,
                    directory: std::path::absolute(directory)?.to_string_lossy().into_owned(),
                    databases: Vec::new(),
                    keep: KEEP,
                    limit: None,
                    exclude: Vec::new(),
                },
                (None, to) => {
                    let (target, _) = session.place(&to.unwrap_or_default()).await?;
                    What::Copy { source, target, replace, mirror }
                }
            };
            let mut task = Task::new(&name, When { days: When::EVERY_DAY, at: AT }, what);
            let databases = change(&mut task, fields)?;
            store.check_task(&task)?;
            let stored = secrets(session, &task, true, &databases, stdin)?;
            session.vault().put_all(&stored)?;
            store.save_task(&task)?;
            saved(session, &task)?;
        }
        Tasks::Edit { task, enabled, fields, stdin } => {
            let mut task = store.find_task(&task)?;
            let before = task.secrets();
            task.enabled = enabled.unwrap_or(task.enabled);
            let databases = change(&mut task, fields)?;
            store.check_task(&task)?;
            if !databases.is_empty() {
                session.unlock()?;
                let stored = secrets(session, &task, false, &databases, stdin)?;
                let after = task.secrets();
                let gone: Vec<_> = before.into_iter().filter(|id| !after.contains(id)).collect();
                session.vault().change(&stored, &gone)?;
            }
            store.save_task(&task)?;
            saved(session, &task)?;
        }
        Tasks::Remove { task } => {
            let task = store.find_task(&task)?;
            console.confirm(&msg!("cli.task_question", name = task.name))?;
            session.unlock()?;
            session.vault().change(&[], &task.secrets())?;
            store.delete_task(task.id)?;
            console.result(&json!({"removed": task.id}), || t!("cli.removed", name = task.name));
        }
        Tasks::Run { task, due: _ } => return run(session, task.as_deref()).await,
        Tasks::Clean => {
            let (count, bytes) = deploy::clean_by_settings(store, &session.data.backups())?;
            console.result(&json!({"removed": count, "bytes": bytes}), || t!("cli.cleaned", count, size = size(bytes)));
        }
    }
    Ok(0)
}

async fn run(session: &Session, name: Option<&str>) -> Result<i32> {
    let (console, store) = (&session.console, &session.store);
    let mut list = match name {
        Some(name) => vec![store.find_task(name)?],
        None => store.tasks()?,
    };
    if name.is_none() {
        let mut waiting = Vec::new();
        for task in list {
            if task.due(&store.task_state(task.id)?, Local::now()).is_some() {
                waiting.push(task);
            }
        }
        list = waiting;
    }
    if list.is_empty() {
        console.result(&json!([]), || t!("cli.no_due"));
        return Ok(0);
    }
    let backups = session.data.backups();
    let (mut rows, mut results, mut code) = (Vec::new(), Vec::new(), 0);
    for task in list {
        if !tasks::is_ready(&session.hub, &task)? {
            session.unlock()?;
        }
        // Keeps the queue of a copy to itself until the task ends.
        let own = Mutex::new(Vec::new());
        let desk = Desk {
            hub: &session.hub,
            queue: &|source, target| {
                let opened = session.queue(source, target)?;
                let queue = opened.queue.clone();
                own.lock().unwrap_or_else(PoisonError::into_inner).push(opened);
                Ok(queue)
            },
            backups: &backups,
            work: &session.data.work(),
            cancel: &session.cancel,
            progress: &|done, total| {
                console.progress(&format!("{}: {} / {}", task.name, size(done), size(total)));
            },
        };
        let result = tasks::carry_out(&desk, &task, name.is_some()).await;
        console.progress("");
        let (text, worse, waiting) = match result {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(e) if name.is_some() => return Err(e),
            Err(e) => (e.to_string(), e.exit_code(), None),
            Ok(d) if d.failed => (d.text.to_string(), 6, d.waiting),
            Ok(d) => (d.text.to_string(), if d.waiting.is_some() { 5 } else { 0 }, d.waiting),
        };
        code = if code == 0 { worse } else { code };
        results.push(json!({"task": task.name, "text": text, "code": worse, "plan": waiting}));
        rows.push(vec![task.name.clone(), text]);
    }
    console.result(&json!(results), || table(&rows));
    Ok(code)
}

async fn opened(session: &Session, of: &CopiesOf) -> Result<(PathBuf, Zeroizing<String>)> {
    let task = match session.store.find_task(&of.of) {
        Ok(task) => Some(task),
        Err(Error::NotFound(_)) => None,
        Err(e) => return Err(e),
    };
    match task {
        Some(task) => {
            let What::Archive { directory, .. } = &task.what else {
                return Err(Error::invalid(msg!("cli.archive_only")));
            };
            session.unlock()?;
            Ok((PathBuf::from(directory), archive::password(&session.vault(), &task)?))
        }
        // Another computer has only the directory and the password.
        None => {
            let root = std::path::absolute(&of.of)?;
            if !format::exists(&root) {
                return Err(Error::NotFound(msg!("archive.none", path = root.display())));
            }
            let question = msg!("cli.copies_password", count = MIN_PASSWORD);
            Ok((root, if of.stdin { read_secret()? } else { session.console.password(&question)? }))
        }
    }
}

fn reported(console: Console) -> Arc<dyn Fn(u64, u64) + Send + Sync> {
    Arc::new(move |done, total| console.progress(&format!("{} / {}", size(done), size(total))))
}

pub async fn copies(session: &Session, action: SiteCopies) -> Result<i32> {
    let console = &session.console;
    match action {
        SiteCopies::List { of } => {
            let (root, password) = opened(session, &of).await?;
            let list = archive::versions(&root, password).await?;
            console.result(&json!(list), || {
                let row = |v: &Summary| {
                    let gaps = match v.missing.len() {
                        _ if v.unreadable => t!("tasks.unreadable_version"),
                        0 => String::new(),
                        n => format!("! {n}"),
                    };
                    vec![v.id.clone(), moment(v.created), v.files.to_string(), size(v.bytes), v.source.clone(), gaps]
                };
                table(&list.iter().map(row).collect::<Vec<_>>())
            });
        }
        SiteCopies::Check { of, version } => {
            let (root, password) = opened(session, &of).await?;
            let (v, damaged) = archive::check(&root, password, version, &session.cancel, reported(*console)).await?;
            console.progress("");
            console.result(&json!({"version": v, "damaged": damaged}), || {
                if !damaged.is_empty() {
                    t!("cli.copy_damaged", names = damaged.join(", "))
                } else if v.missing.is_empty() {
                    t!("cli.copy_right", id = v.id, files = v.files, size = size(v.bytes))
                } else {
                    t!("cli.copy_partial", id = v.id, missing = v.missing.join(", "))
                }
            });
            return Ok(if v.missing.is_empty() && damaged.is_empty() { 0 } else { 6 });
        }
        SiteCopies::Restore { of, into, version } => {
            let (root, password) = opened(session, &of).await?;
            let into = std::path::absolute(into)?;
            let progress = reported(*console);
            let (v, left) = archive::restore(&root, password, version, into.clone(), &session.cancel, progress).await?;
            console.progress("");
            let json = json!({"version": v, "directory": into, "skipped": left.names, "damaged": left.damaged});
            console.result(&json, || {
                let mut text = t!("cli.copy_restored", id = v.id, path = into.display());
                if !left.names.is_empty() {
                    text += &format!("\n{}", t!("cli.copy_skipped", names = left.names.join(", ")));
                }
                if !left.damaged.is_empty() {
                    text += &format!("\n{}", t!("cli.copy_damaged", names = left.damaged.join(", ")));
                }
                text
            });
            return Ok(if left.is_empty() { 0 } else { 6 });
        }
    }
    Ok(0)
}
