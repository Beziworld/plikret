//! Searching, permissions, archives, links and tunnels.

use std::collections::BTreeMap;
use std::time::Duration;

use chrono::Utc;
use plikret_core::find::Query;
use plikret_core::model::{Environment, Location};
use plikret_core::rename::{self, Step};
use plikret_core::text::parse_size;
use plikret_core::{Error, Result, msg, path as paths, t};
use plikret_net::{explore, ops, tunnel};
use serde_json::json;

use crate::args::{Conditions, RenameFields};
use crate::console::{size, table};
use crate::session::Session;

fn progress(session: &Session) -> impl Fn(usize) + Sync {
    |count| session.console.progress(&t!("cli.comparing", count = count))
}

fn bytes(text: Option<&str>) -> Result<Option<u64>> {
    text.map(|t| parse_size(t).ok_or_else(|| Error::invalid(msg!("cli.bad_argument", name = t)))).transpose()
}

pub async fn find(session: &Session, place: &str, c: Conditions) -> Result<i32> {
    let (place, _) = session.place(place).await?;
    let ago = |days: Option<u32>| days.map(|d| Utc::now() - chrono::Duration::days(d.into()));
    let query = Query {
        name: c.name.unwrap_or_default(),
        text: c.text.unwrap_or_default(),
        min: bytes(c.min.as_deref())?,
        max: bytes(c.max.as_deref())?,
        after: ago(c.newer_days),
        before: ago(c.older_days),
    };
    let result = explore::search(&session.hub, &place, &query, &session.cancel, &progress(session)).await;
    session.console.progress("");
    let result = result?;
    if result.cut {
        session.console.note(t!("tools.cut"));
    }
    if result.skipped > 0 {
        session.console.note(t!("tools.skipped", count = result.skipped));
    }
    session.console.result(&json!({"path": place.path, "found": result.found, "cut": result.cut}), || {
        let time = |t: chrono::DateTime<Utc>| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string();
        let row = |f: &plikret_core::find::Found| {
            vec![f.entry.modified.map(time).unwrap_or_default(), size(f.entry.size), f.path.clone()]
        };
        table(&result.found.iter().map(row).collect::<Vec<_>>())
    });
    Ok(0)
}

/// Changes made without a plan need a person on production servers.
fn agreed(session: &Session, place: &Location) -> Result<()> {
    let Some(id) = place.profile else { return Ok(()) };
    let profile = session.store.profile(id)?;
    profile.ensure_writable()?;
    if profile.environment != Environment::Prod {
        return Ok(());
    }
    session.console.confirm_by_name(&msg!("cli.direct_prod", name = profile.name), &profile.name)
}

/// Splits places into directories with the names chosen in them.
async fn groups(session: &Session, places: &[String]) -> Result<Vec<(Location, Vec<String>)>> {
    let mut groups: BTreeMap<(Option<uuid::Uuid>, String), Vec<String>> = BTreeMap::new();
    for text in places {
        let (place, _) = session.place(text).await?;
        let name = paths::file_name(&place.path).to_owned();
        if name.is_empty() || name.ends_with(':') {
            return Err(Error::invalid(msg!("cli.whole_disk", place = text)));
        }
        let parent = paths::parent(&place.path);
        let parent = if parent.ends_with(':') { format!("{parent}/") } else { parent.to_owned() };
        groups.entry((place.profile, parent)).or_default().push(name);
    }
    Ok(groups.into_iter().map(|((profile, path), names)| (Location { profile, path }, names)).collect())
}

pub async fn sizes(session: &Session, places: &[String]) -> Result<i32> {
    let (mut rows, mut list, mut space) = (Vec::new(), Vec::new(), None);
    for (parent, names) in groups(session, places).await? {
        let sizes = explore::sizes(&session.hub, &parent, &names, &session.cancel, &progress(session)).await;
        session.console.progress("");
        for (name, bytes) in sizes? {
            let path = paths::join(&parent.path, &name)?;
            list.push(json!({"path": path, "size": bytes}));
            rows.push(vec![size(bytes), path]);
        }
        space = explore::space(&session.hub, &parent, &session.cancel).await.ok();
    }
    session.console.result(&json!({"entries": list, "disk": space}), || {
        let free = space.map(|s| t!("tools.space", free = size(s.free), total = size(s.total)));
        [table(&rows), free.unwrap_or_default()].join("\n").trim_end().to_owned()
    });
    Ok(0)
}

pub async fn modes(session: &Session, places: &[String], files: Option<&str>, dirs: Option<&str>) -> Result<i32> {
    let parse = |text: Option<&str>| {
        let mode = |t: &str| u32::from_str_radix(t, 8).ok().filter(|m| *m <= 0o7777);
        text.map(|t| mode(t).ok_or_else(|| Error::invalid(msg!("cli.bad_argument", name = t)))).transpose()
    };
    let modes = (parse(files)?, parse(dirs)?);
    if modes == (None, None) {
        return Err(Error::invalid(msg!("cli.missing_argument", name = "--files, --dirs")));
    }
    let mut count = 0;
    for (parent, names) in groups(session, places).await? {
        agreed(session, &parent)?;
        let done = explore::set_modes(&session.hub, &parent, &names, modes, &session.cancel, &progress(session)).await;
        session.console.progress("");
        count += done?;
    }
    session.console.result(&json!({"changed": count}), || t!("cli.modes_changed", count = count));
    Ok(0)
}

pub async fn rename(session: &Session, place: &str, f: RenameFields) -> Result<i32> {
    let (parent, _) = session.place(place).await?;
    let mut steps = Vec::new();
    if let Some(find) = f.find {
        let with = f.with.unwrap_or_default();
        steps.push(if f.regex { Step::Regex { pattern: find, with } } else { Step::Replace { find, with } });
    }
    steps.extend(f.prefix.map(|text| Step::Prefix { text }));
    steps.extend(f.suffix.map(|text| Step::Suffix { text }));
    if let Some(start) = f.counter {
        steps.push(Step::Counter { start, step: 1, width: 2 });
    }
    let listing = plikret_net::Backend::list(
        &session.hub.open(parent.profile, plikret_net::hub::Access::Read).await?,
        &parent.path,
    )
    .await?;
    let query = Query { name: f.name, ..Query::default() };
    let chosen = query.compile()?;
    let mut names: Vec<_> = listing.iter().filter(|e| chosen.accepts(e)).map(|e| e.name.clone()).collect();
    names.sort();
    let mut pairs = rename::preview(&names, &steps)?;
    pairs.retain(|(a, b)| a != b);
    if !f.dry_run && !pairs.is_empty() {
        agreed(session, &parent)?;
        ops::rename_many(&session.hub, &parent, &pairs).await?;
    } else {
        rename::schedule(&pairs, &listing.into_iter().map(|e| e.name).collect())?;
    }
    let json: Vec<_> = pairs.iter().map(|(a, b)| json!({"from": a, "to": b})).collect();
    session.console.result(&json.into(), || {
        table(&pairs.iter().map(|(a, b)| vec![a.clone(), "→".into(), b.clone()]).collect::<Vec<_>>())
    });
    Ok(0)
}

pub async fn pack(session: &Session, places: &[String], archive: &str) -> Result<i32> {
    let groups = groups(session, places).await?;
    let [(parent, names)] = groups.as_slice() else { return Err(Error::invalid(msg!("cli.one_directory"))) };
    agreed(session, parent)?;
    explore::pack(&session.hub, parent, names, archive, &session.cancel).await?;
    let path = paths::join(&parent.path, archive)?;
    session.console.result(&json!({"path": path}), || t!("cli.created", path = path));
    Ok(0)
}

pub async fn unpack(session: &Session, archive: &str, into: Option<String>) -> Result<i32> {
    let (place, _) = session.place(archive).await?;
    let name = paths::file_name(&place.path);
    let into = into.or_else(|| explore::archive_stem(name).map(str::to_owned));
    let into = into.ok_or_else(|| Error::Unsupported(msg!("explore.archive_kind")))?;
    let parent = Location { profile: place.profile, path: paths::parent(&place.path).to_owned() };
    agreed(session, &parent)?;
    explore::unpack(&session.hub, &parent, name, &into, &session.cancel).await?;
    let path = paths::join(&parent.path, &into)?;
    session.console.result(&json!({"path": path}), || t!("cli.created", path = path));
    Ok(0)
}

pub async fn link(session: &Session, place: &str, hours: u64) -> Result<i32> {
    let (place, _) = session.place(place).await?;
    let url = ops::link(&session.hub, &place, Duration::from_secs(hours.saturating_mul(3600))).await?;
    session.console.result(&json!({"url": url, "hours": hours}), || url.clone());
    Ok(0)
}

/// Keeps a tunnel open until the program is interrupted.
pub async fn tunnel(session: &Session, site: &str, address: &str) -> Result<i32> {
    let (local, host, port) = tunnel::parse(address)?;
    let profile = session.store.find_profile(site)?;
    session.connect(&profile).await?;
    let open = session.hub.tunnel(profile.id, local, &host, port).await?;
    let text = open.address.to_string();
    session.console.result(&json!({"address": text}), || format!("{text} → {host}:{port}"));
    session.console.note(t!("tunnel.until_stopped"));
    session.cancel.cancelled().await;
    Ok(0)
}
