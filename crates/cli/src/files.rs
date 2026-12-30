//! Listing, transferring and comparing single files.

use std::collections::BTreeMap;

use plikret_core::manner::{Existing, Manner};
use plikret_core::model::{EntryKind, Location};
use plikret_core::plan::Plan;
use plikret_core::text::Document;
use plikret_core::{Error, Result, msg, path as paths, t};
use plikret_net::Backend;
use plikret_net::deploy;
use plikret_net::hub::Access;
use serde_json::json;

use crate::args::Transfer;
use crate::console::{size, table};
use crate::plans::{self, Decisions};
use crate::session::Session;

/// Largest file compared as text.
pub const TEXT_LIMIT: u64 = 5 * 1024 * 1024;

pub async fn list(session: &Session, place: &str) -> Result<i32> {
    let (place, _) = session.place(place).await?;
    let mut entries = session.hub.open(place.profile, Access::Read).await?.list(&place.path).await?;
    entries.sort_by_key(|e| (e.kind != EntryKind::Dir, e.name.to_lowercase()));
    let json = json!({"path": place.path, "entries": entries});
    session.console.result(&json, || {
        let rows: Vec<_> = entries
            .iter()
            .map(|e| {
                let time = e
                    .modified
                    .map(|m| m.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
                    .unwrap_or_default();
                let (name, bytes) = match e.kind {
                    EntryKind::Dir => (format!("{}/", e.name), String::new()),
                    EntryKind::Symlink => (format!("{}@", e.name), String::new()),
                    _ => (e.name.clone(), size(e.size)),
                };
                vec![time, e.mode.map(|m| format!("{m:04o}")).unwrap_or_default(), bytes, name]
            })
            .collect();
        table(&rows)
    });
    Ok(0)
}

/// Which ends of a transfer must be on a server.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Get,
    Put,
    Copy,
}

pub async fn transfer(session: &Session, args: &Transfer, direction: Direction) -> Result<i32> {
    let (target, target_profile) = session.place(&args.destination).await?;
    if target_profile.is_some() == (direction == Direction::Get) {
        return Err(Error::invalid(msg!("cli.wrong_side", place = args.destination)));
    }
    // Files from the same directory are compared together.
    let mut groups: BTreeMap<(Option<uuid::Uuid>, String), Vec<String>> = BTreeMap::new();
    for text in &args.sources {
        let (source, profile) = session.place(text).await?;
        if profile.is_some() == (direction == Direction::Put) {
            return Err(Error::invalid(msg!("cli.wrong_side", place = text)));
        }
        let name = paths::file_name(&source.path).to_owned();
        if name.is_empty() || name.ends_with(':') {
            return Err(Error::invalid(msg!("cli.whole_disk", place = text)));
        }
        if session.hub.open(source.profile, Access::Read).await?.stat(&source.path).await?.is_none() {
            return Err(Error::NotFound(source.path.into()));
        }
        let parent = paths::parent(&source.path);
        // A drive root keeps its slash.
        let parent = if parent.ends_with(':') { format!("{parent}/") } else { parent.to_owned() };
        groups.entry((source.profile, parent)).or_default().push(name);
    }
    let mut manner = Manner::load(&session.store, target.profile.is_some())?;
    if args.replace || args.skip_existing {
        manner.existing = Existing::Ask;
    } else if let Some(existing) = args.existing {
        manner.existing = existing.into();
    }
    let decisions = Decisions {
        replace: args.replace,
        skip_existing: args.skip_existing,
        chosen: manner.existing != Existing::Ask,
        verify: args.verify,
    };
    let mut code = 0;
    for ((profile, path), names) in groups {
        let source = Location { profile, path };
        let plan = prepare(session, source, target.clone(), names, &manner).await?;
        if args.dry_run {
            session.console.result(&plans::plan_json(&plan)?, || plans::plan_text(&plan));
            continue;
        }
        let result = plans::carry_out(session, plan, decisions).await?;
        if code == 0 {
            code = result;
        }
        if session.cancel.is_cancelled() {
            break;
        }
    }
    Ok(code)
}

/// Compares chosen entries with a directory they are to be copied to.
pub async fn prepare(
    session: &Session,
    source: Location,
    target: Location,
    names: Vec<String>,
    manner: &Manner,
) -> Result<Plan> {
    let progress = |count: usize| session.console.progress(&t!("cli.comparing", count = count));
    let prepared = deploy::prepare_copy(&session.hub, source, target, names, manner, &session.cancel, &progress).await;
    session.console.progress("");
    let (plan, decisions) = prepared?;
    Ok(if decisions.is_empty() { plan } else { plan.with_decisions(&decisions) })
}

/// Reads a text file of limited size.
pub async fn text(session: &Session, place: &Location) -> Result<Document> {
    let backend = session.hub.open(place.profile, Access::Read).await?;
    let entry = backend.stat(&place.path).await?.ok_or_else(|| Error::NotFound(place.path.clone().into()))?;
    if entry.kind != EntryKind::File {
        return Err(Error::invalid(msg!("transfer.not_file", path = place.path)));
    }
    let too_large = || Error::invalid(msg!("cli.large_text", path = place.path));
    if entry.size > TEXT_LIMIT {
        return Err(too_large());
    }
    let mut content = Vec::new();
    let mut reader = backend.read(&place.path, 0).await?;
    while let Some(chunk) = reader.next().await? {
        content.extend_from_slice(&chunk);
        // The file may grow while it is being read.
        if content.len() as u64 > TEXT_LIMIT {
            return Err(too_large());
        }
    }
    Document::decode(&content).ok_or_else(|| Error::invalid(msg!("cli.binary", path = place.path)))
}

pub async fn diff(session: &Session, left: &str, right: &str) -> Result<i32> {
    let (a, b) = (session.place(left).await?.0, session.place(right).await?.0);
    let (a, b) = (text(session, &a).await?.text, text(session, &b).await?.text);
    let diff = plikret_core::text::unified(&a, &b, left, right);
    session
        .console
        .result(&json!({"equal": a == b, "diff": diff}), || if a == b { t!("cli.equal") } else { diff.clone() });
    Ok(0)
}
