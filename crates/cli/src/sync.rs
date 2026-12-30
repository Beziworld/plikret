//! Copies of the site manager and their exchange between computers.

use plikret_core::i18n::Message;
use plikret_core::sync::{ChangeKind, Copies, Merge, Scope, Sync, computer};
use plikret_core::vault::Vault;
use plikret_core::{Error, Result, msg, t};
use serde_json::{Value, json};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::admin::read_secret;
use crate::args::{Backup, ScopeArgs, Side, SyncAction};
use crate::console::table;
use crate::session::Session;

impl From<ScopeArgs> for Scope {
    fn from(a: ScopeArgs) -> Self {
        Self { keys: a.keys, settings: a.settings, folders: a.folders }
    }
}

fn with<T>(session: &Session, work: impl FnOnce(&mut Sync<'_>) -> Result<T>) -> Result<T> {
    session.unlock()?;
    let mut vault = session.vault();
    let vault: &mut Vault = &mut vault;
    work(&mut Sync { data: &session.data, store: &session.store, vault })
}

fn password(session: &Session, stdin: bool, new: bool) -> Result<Zeroizing<String>> {
    let question = msg!("sync.password");
    match (stdin, new) {
        (true, _) => read_secret(),
        (false, true) => session.console.new_password(&question),
        (false, false) => session.console.password(&question),
    }
}

/// Changes and open questions without any values.
fn describe(merge: &Merge) -> (Value, String) {
    let sign = |kind| match kind {
        ChangeKind::Added => "+",
        ChangeKind::Changed => "~",
        ChangeKind::Removed => "-",
    };
    let conflicts: Vec<_> = merge.conflicts.iter().map(|c| (c, merge.title(c))).collect();
    let json = json!({
        "changes": merge.changes.iter().map(|c| json!({"kind": c.kind, "title": c.title})).collect::<Vec<_>>(),
        "conflicts": conflicts.iter().map(|(c, title)| {
            json!({"item": c.key, "title": title, "computer": c.device})
        }).collect::<Vec<_>>(),
        "skipped": merge.skipped.iter().map(|(file, why)| {
            json!({"file": file, "reason": why.to_string()})
        }).collect::<Vec<_>>(),
    });
    let mut rows: Vec<_> = merge.changes.iter().map(|c| vec![sign(c.kind).to_owned(), c.title.clone()]).collect();
    rows.extend(conflicts.iter().map(|(c, title)| vec!["?".into(), format!("{title} [{}]", c.key)]));
    rows.extend(merge.skipped.iter().map(|(file, why)| vec!["!".into(), format!("{file}: {why}")]));
    (json, table(&rows))
}

fn show(session: &Session, merge: (Value, String), summary: &Message) {
    let (json, list) = merge;
    session.console.result(&json, || format!("{list}\n{summary}").trim_start().to_owned());
}

pub fn backup(session: &Session, action: Backup) -> Result<i32> {
    let console = &session.console;
    match action {
        Backup::List => {
            let list = Sync::copies(&session.data)?;
            console
                .result(&json!(list), || list.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"));
        }
        Backup::Save { file, scope, stdin } => {
            if file.exists() {
                return Err(Error::Conflict(msg!("transfer.exists", path = file.display())));
            }
            session.unlock()?;
            let password = password(session, stdin, true)?;
            let count = with(session, |s| s.export(&file, &scope.into(), &password))?;
            console.result(&json!({"file": file, "sites": count}), || t!("sync.saved", count, file = file.display()));
        }
        Backup::Load { file, exact, replace, dry_run, stdin } => {
            session.unlock()?;
            let password = password(session, stdin, false)?;
            let merge = with(session, |s| s.open_copy(&file, &password, exact))?;
            let shown = describe(&merge);
            let count = merge.changes.len();
            if dry_run {
                show(session, shown, &msg!("sync.nothing_saved", count));
                return Ok(0);
            }
            if !replace && merge.changes.iter().any(|c| c.kind != ChangeKind::Added) {
                console.note(&shown.1);
                console.confirm(&msg!("sync.load_question"))?;
            }
            let open = merge.conflicts.len();
            with(session, |s| s.load_copy(merge, &password))?;
            show(session, shown, &msg!("sync.loaded", count));
            return Ok(if open > 0 { 4 } else { 0 });
        }
        Backup::Auto { enabled, keep, stdin } => {
            session.unlock()?;
            let known = with(session, |s| Ok(s.has_password()))?;
            let password = if enabled && !known { Some(password(session, stdin, true)?) } else { None };
            let mut copies = Sync::copies_config(&session.store)?;
            copies = Copies { enabled, kept: keep.unwrap_or(copies.kept).max(1) };
            with(session, |s| {
                s.set_copies(copies, password.as_ref().map(|p| p.as_str()))?;
                s.copy_changes()
            })?;
            console.result(&json!(copies), || t!("sync.settings_saved"));
        }
    }
    Ok(0)
}

pub fn sync(session: &Session, action: SyncAction) -> Result<i32> {
    let console = &session.console;
    match action {
        SyncAction::Status => {
            let config = Sync::config(&session.store)?;
            let last = Sync::last(&session.store)?;
            console.result(&json!({"config": config, "last": last}), || match &config {
                None => t!("sync.off"),
                Some(c) => {
                    let when = last.map_or_else(|| t!("sync.never"), |d| d.with_timezone(&chrono::Local).to_string());
                    table(&[
                        vec![t!("sync.directory_label"), c.directory.display().to_string()],
                        vec![t!("sync.computer"), c.name.clone()],
                        vec![t!("sync.last"), when],
                    ])
                }
            });
        }
        SyncAction::On { directory, name, scope, stdin } => {
            session.unlock()?;
            // A directory used by another computer already has its password.
            let password = password(session, stdin, false)?;
            let directory = std::path::absolute(&directory)?;
            let name = name.unwrap_or_else(computer);
            with(session, |s| s.enable(&directory, &name, scope.into(), &password))?;
            return exchange(session, false, None);
        }
        SyncAction::Scope { scope } => {
            with(session, |s| s.set_scope(scope.into()))?;
            console.result(&json!(Sync::config(&session.store)?), || t!("sync.settings_saved"));
        }
        SyncAction::Off => {
            with(session, |s| s.disable())?;
            console.result(&json!({"enabled": false}), || t!("sync.turned_off"));
        }
        SyncAction::Run { dry_run } => return exchange(session, dry_run, None),
        SyncAction::Choose { item, side } => return exchange(session, false, Some((&item, side))),
    }
    Ok(0)
}

/// Exchanges changes; an unanswered question ends with the conflict code.
fn exchange(session: &Session, dry_run: bool, choice: Option<(&str, Side)>) -> Result<i32> {
    let (shown, count, open) = with(session, |s| {
        let mut merge = s.prepare()?;
        if let Some((item, side)) = choice {
            if !merge.conflicts.iter().any(|c| c.key == item) {
                return Err(Error::NotFound(item.to_owned().into()));
            }
            let device = Sync::config(s.store)?.map_or(Uuid::nil(), |c| c.device);
            merge.settle(item, matches!(side, Side::Theirs), device);
        }
        let result = (describe(&merge), merge.changes.len(), merge.conflicts.len());
        if !dry_run {
            s.apply(merge)?;
        }
        Ok(result)
    })?;
    let summary = match (dry_run, open) {
        (true, _) => msg!("sync.nothing_saved", count),
        (false, 0) => msg!("sync.exchanged", count),
        (false, _) => msg!("sync.waiting", count = open),
    };
    show(session, shown, &summary);
    Ok(if open > 0 { 4 } else { 0 })
}
