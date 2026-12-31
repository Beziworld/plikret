//! Work on whole trees of files: searching, sizes, permissions and archives.

use plikret_core::find::{Found, Matcher, Query};
use plikret_core::model::{Entry, EntryKind, Location, Operation};
use plikret_core::{Error, Result, msg, path as paths};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::Backend;
use crate::command::{Call, quote};
use crate::hub::{Access, Hub};
use crate::ops::{Guard, TEXT_LIMIT, journal};

/// Most results of one search.
pub const RESULTS: usize = 5_000;
/// Longest list of files with a searched text.
const LIST: usize = 4 * 1024 * 1024;
/// Exit code of a script that found an entry where nothing should be.
const TAKEN: u32 = 94;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Search {
    pub found: Vec<Found>,
    /// There were more results than could be shown.
    pub cut: bool,
    /// Directories and files that could not be read.
    pub skipped: usize,
}

/// Whether an error concerns only one entry, so the rest can still be visited.
fn is_local(error: &Error) -> bool {
    !matches!(error, Error::Connection(_) | Error::Cancelled | Error::VaultLocked | Error::Auth(_))
}

/// Visits everything below a directory, without entering links. Returns the
/// number of directories that could not be read.
async fn walk(
    backend: &dyn Backend,
    root: &str,
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
    visit: &mut (dyn FnMut(&str, Entry) -> Result<bool> + Send),
) -> Result<usize> {
    let mut waiting = vec![String::new()];
    let (mut seen, mut skipped) = (0, 0);
    while let Some(dir) = waiting.pop() {
        let path = if dir.is_empty() { root.to_owned() } else { paths::join(root, &dir)? };
        let listing = tokio::select! {
            result = backend.list(&path) => result,
            () = cancel.cancelled() => return Err(Error::Cancelled),
        };
        let entries = match listing {
            Ok(entries) => entries,
            Err(e) if !dir.is_empty() && is_local(&e) => {
                skipped += 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        seen += entries.len();
        progress(seen);
        for entry in entries {
            let inside = if dir.is_empty() { entry.name.clone() } else { format!("{dir}/{}", entry.name) };
            if entry.kind == EntryKind::Dir {
                waiting.push(inside.clone());
            }
            if !visit(&inside, entry)? {
                return Ok(skipped);
            }
        }
    }
    Ok(skipped)
}

/// Finds entries below a directory.
pub async fn search(
    hub: &Hub,
    place: &Location,
    query: &Query,
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Search> {
    let matcher = query.compile()?;
    if let (false, Some(profile)) = (query.text.is_empty(), place.profile) {
        return search_text(hub, profile, &place.path, query, &matcher, cancel).await;
    }
    let backend = hub.open(place.profile, Access::Read).await?;
    let mut result = Search::default();
    let mut visit = |path: &str, entry: Entry| {
        if matcher.accepts(&entry) {
            if result.found.len() == RESULTS {
                result.cut = true;
                return Ok(false);
            }
            result.found.push(Found { path: path.into(), entry });
        }
        Ok(true)
    };
    let skipped = walk(&backend, &place.path, cancel, progress, &mut visit).await?;
    result.skipped = skipped;
    if !query.text.is_empty() {
        let mut found = Vec::new();
        for item in std::mem::take(&mut result.found) {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            match contains(&backend, &paths::join(&place.path, &item.path)?, item.entry.size, &query.text).await {
                Ok(true) => found.push(item),
                Ok(false) => {}
                Err(e) if is_local(&e) => result.skipped += 1,
                Err(e) => return Err(e),
            }
        }
        result.found = found;
    }
    result.found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(result)
}

async fn contains(backend: &dyn Backend, path: &str, size: u64, text: &str) -> Result<bool> {
    if size > TEXT_LIMIT {
        return Err(Error::invalid(msg!("cli.large_text", path)));
    }
    let mut content = Vec::new();
    let mut reader = backend.read(path, 0).await?;
    while let Some(chunk) = reader.next().await? {
        content.extend_from_slice(&chunk);
    }
    Ok(!content.contains(&0) && String::from_utf8_lossy(&content).contains(text))
}

/// Lets the server look into the files, so nothing has to be downloaded.
async fn search_text(
    hub: &Hub,
    profile: Uuid,
    root: &str,
    query: &Query,
    matcher: &Matcher<'_>,
    cancel: &CancellationToken,
) -> Result<Search> {
    let command = format!("cd {} && LC_ALL=C grep -rlIF --null -e {} .", quote(root), quote(&query.text));
    let call = Call { limit: LIST, ..Call::new(&command) };
    let done = hub.command(profile, Access::Read, call, cancel).await?;
    // Two means that some files could not be read, which is common.
    if !matches!(done.code, Some(0..=2)) || (done.code == Some(2) && done.out.bytes().is_empty()) {
        return done.check().map(|_| Search::default());
    }
    let mut result = Search { cut: done.out.cut, ..Search::default() };
    let text = done.out.text();
    let backend = hub.open(Some(profile), Access::Read).await?;
    // The beginning of a shortened list may be a part of a path.
    for path in text.split('\0').skip(usize::from(done.out.cut)).filter(|p| !p.is_empty()) {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let path = path.strip_prefix("./").unwrap_or(path);
        let entry = match paths::join(root, path) {
            Ok(full) => backend.stat(&full).await,
            Err(e) => Err(e),
        };
        match entry {
            Ok(Some(entry)) if matcher.accepts(&entry) => {
                if result.found.len() == RESULTS {
                    result.cut = true;
                    break;
                }
                result.found.push(Found { path: path.into(), entry });
            }
            Ok(_) => {}
            Err(e) if is_local(&e) => result.skipped += 1,
            Err(e) => return Err(e),
        }
    }
    result.found.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(result)
}

/// Sizes of chosen entries with everything inside them.
pub async fn sizes(
    hub: &Hub,
    place: &Location,
    names: &[String],
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Vec<(String, u64)>> {
    if let Some(profile) = place.profile {
        match sizes_by_server(hub, profile, &place.path, names, cancel).await {
            Err(Error::Unsupported(_) | Error::Step(_)) => {}
            other => return other,
        }
    }
    let backend = hub.open(place.profile, Access::Read).await?;
    let mut result = Vec::new();
    for name in names {
        paths::check_name(name)?;
        let path = paths::join(&place.path, name)?;
        let entry = backend.stat(&path).await?.ok_or_else(|| Error::NotFound(path.clone().into()))?;
        let mut total = if entry.kind == EntryKind::File { entry.size } else { 0 };
        if entry.kind == EntryKind::Dir {
            let mut visit = |_: &str, e: Entry| {
                total += if e.kind == EntryKind::File { e.size } else { 0 };
                Ok(true)
            };
            walk(&backend, &path, cancel, progress, &mut visit).await?;
        }
        result.push((name.clone(), total));
    }
    Ok(result)
}

async fn sizes_by_server(
    hub: &Hub,
    profile: Uuid,
    root: &str,
    names: &[String],
    cancel: &CancellationToken,
) -> Result<Vec<(String, u64)>> {
    let mut result = Vec::new();
    // One command for each entry keeps names with unusual characters apart.
    for name in names {
        paths::check_name(name)?;
        let command = format!("du -sk {}", quote(&paths::join(root, name)?));
        let text = hub.examine(profile, &command, LIST, cancel).await?;
        let kib = text.split_whitespace().next().and_then(|n| n.parse::<u64>().ok());
        let kib = kib.ok_or_else(|| Error::Step(msg!("explore.unreadable")))?;
        result.push((name.clone(), kib.saturating_mul(1024)));
    }
    Ok(result)
}

/// Space on the disk that holds a directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Space {
    pub total: u64,
    pub free: u64,
}

pub async fn space(hub: &Hub, place: &Location, cancel: &CancellationToken) -> Result<Space> {
    let Some(profile) = place.profile else {
        let (total, free) = plikret_core::system::space(&crate::local::to_native(&place.path))?;
        return Ok(Space { total, free });
    };
    let command = format!("LC_ALL=C df -Pk {}", quote(&place.path));
    let text = hub.examine(profile, &command, LIST, cancel).await?;
    parse_space(&text).ok_or_else(|| Error::Step(msg!("explore.unreadable")))
}

/// Reads the portable output of `df`. The name of a file system may contain
/// spaces, so columns are counted from the percentage.
fn parse_space(text: &str) -> Option<Space> {
    let columns: Vec<_> = text.lines().last()?.split_whitespace().collect();
    let percent = columns.iter().position(|c| c.ends_with('%') || *c == "-")?;
    let number = |i: usize| columns.get(percent.checked_sub(i)?)?.parse::<u64>().ok();
    Some(Space { total: number(3)?.saturating_mul(1024), free: number(1)?.saturating_mul(1024) })
}

/// Changes permissions of chosen entries and everything inside them. Files and
/// directories have separate permissions; missing ones stay as they are.
pub async fn set_modes(
    hub: &Hub,
    parent: &Location,
    names: &[String],
    (files, dirs): (Option<u32>, Option<u32>),
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<usize> {
    let backend = hub.open(parent.profile, Access::Write).await?;
    let guard = Guard::new(hub, parent.profile)?;
    let mut list = Vec::new();
    for name in names {
        paths::check_name(name)?;
        let path = paths::join(&parent.path, name)?;
        let entry = backend.stat(&path).await?.ok_or_else(|| Error::NotFound(path.clone().into()))?;
        list.push((path.clone(), entry.kind));
        if entry.kind == EntryKind::Dir {
            let mut inside = Vec::new();
            let mut visit = |p: &str, e: Entry| {
                inside.push((paths::join(&path, p)?, e.kind));
                Ok(true)
            };
            let skipped = walk(&backend, &path, cancel, progress, &mut visit).await?;
            if skipped > 0 {
                return Err(Error::Conflict(msg!("explore.skipped", count = skipped)));
            }
            list.extend(inside);
        }
    }
    // Everything is checked before the first change.
    list.retain(|(_, kind)| match kind {
        EntryKind::File => files.is_some(),
        EntryKind::Dir => dirs.is_some(),
        _ => false,
    });
    for (path, _) in &list {
        guard.check(path, false)?;
    }
    // A directory may lose the permission to be entered, so its content goes first.
    list.sort_by_key(|(path, kind)| (*kind == EntryKind::Dir, std::cmp::Reverse(path.matches('/').count())));
    let mut count = 0;
    let result = async {
        for (path, kind) in &list {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if let Some(mode) = if *kind == EntryKind::Dir { dirs } else { files } {
                backend.set_mode(path, mode & 0o7777).await?;
                count += 1;
                progress(count);
            }
        }
        Ok(())
    }
    .await;
    let show = |mode: Option<u32>| mode.map_or_else(|| "-".to_owned(), |m| format!("{m:04o}"));
    let detail = msg!("explore.modes", files = show(files), dirs = show(dirs), count);
    for name in names {
        let place = Location { profile: parent.profile, path: paths::join(&parent.path, name)? };
        journal(hub, &place, Operation::SetMode, detail.clone(), &result)?;
    }
    result.map(|()| count)
}

/// Whether the name belongs to an archive this program can create.
fn is_zip(name: &str) -> Result<bool> {
    let name = name.to_lowercase();
    match () {
        () if name.ends_with(".zip") => Ok(true),
        () if name.ends_with(".tar.gz") || name.ends_with(".tgz") => Ok(false),
        () => Err(Error::Unsupported(msg!("explore.archive_kind"))),
    }
}

/// Directory name for the content of an archive, when it is one.
pub fn archive_stem(name: &str) -> Option<&str> {
    const ENDINGS: [&str; 7] = [".tar.gz", ".tar.bz2", ".tar.xz", ".tgz", ".tbz2", ".tar", ".zip"];
    ENDINGS.iter().find_map(|e| {
        let at = name.len().checked_sub(e.len()).filter(|at| *at > 0)?;
        name.get(at..).is_some_and(|end| end.eq_ignore_ascii_case(e)).then(|| &name[..at])
    })
}

/// Packs entries into a new archive in the same directory.
pub async fn pack(
    hub: &Hub,
    parent: &Location,
    names: &[String],
    archive: &str,
    cancel: &CancellationToken,
) -> Result<()> {
    paths::check_name(archive)?;
    let zip = is_zip(archive)?;
    let mut list = String::new();
    for name in names {
        paths::check_name(name)?;
        list.push(' ');
        list.push_str(&quote(&format!("./{name}")));
    }
    let target = quote(&format!("./{archive}"));
    let tool = if zip { format!("zip -qr -{list}") } else { format!("tar -czf -{list}") };
    // The shell refuses to open an existing file, so nothing is replaced.
    let script = format!(
        "cd {} || exit 1\n[ -e {target} ] || [ -L {target} ] && exit {TAKEN}\nset -C\n: > {target} || exit {TAKEN}\n\
         set +C\n{tool} > {target} && exit 0\ncode=$?\nrm -f {target}\nexit $code",
        quote(&parent.path)
    );
    let place = Location { profile: parent.profile, path: paths::join(&parent.path, archive)? };
    Guard::new(hub, parent.profile)?.check(&place.path, false)?;
    let result = change(hub, &place, &script, cancel).await;
    journal(hub, &place, Operation::Command, msg!("explore.packed", count = names.len()), &result)?;
    result
}

/// Unpacks an archive into a new directory next to it.
pub async fn unpack(hub: &Hub, parent: &Location, archive: &str, into: &str, cancel: &CancellationToken) -> Result<()> {
    paths::check_name(archive)?;
    paths::check_name(into)?;
    if archive_stem(archive).is_none() {
        return Err(Error::Unsupported(msg!("explore.archive_kind")));
    }
    let (source, target) = (quote(&format!("./{archive}")), quote(&format!("./{into}")));
    let tool = if archive.to_lowercase().ends_with(".zip") {
        format!("unzip -qn {source} -d {target}")
    } else {
        format!("tar -xof {source} -C {target}")
    };
    // A new directory cannot hold anything that the archive would replace.
    let script = format!(
        "cd {} || exit 1\n[ -e {target} ] || [ -L {target} ] && exit {TAKEN}\nmkdir {target} || exit 1\n\
         {tool} && exit 0\ncode=$?\nrm -rf {target}\nexit $code",
        quote(&parent.path)
    );
    let place = Location { profile: parent.profile, path: paths::join(&parent.path, into)? };
    Guard::new(hub, parent.profile)?.check(&place.path, true)?;
    let result = change(hub, &place, &script, cancel).await;
    journal(hub, &place, Operation::Command, msg!("explore.unpacked", name = archive), &result)?;
    result
}

async fn change(hub: &Hub, place: &Location, script: &str, cancel: &CancellationToken) -> Result<()> {
    let profile = place.profile.ok_or_else(|| Error::Unsupported(msg!("feature.commands")))?;
    let done = hub.command(profile, Access::Write, Call::new(script), cancel).await?;
    if done.code == Some(TAKEN) {
        return Err(Error::Conflict(msg!("explore.taken", path = place.path)));
    }
    done.check().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_space_is_read_despite_spaces_in_names() {
        let text =
            "Filesystem 1024-blocks Used Available Capacity Mounted on\nC:/Program Files 1000 400 600 40% /a b\n";
        assert_eq!(parse_space(text), Some(Space { total: 1_024_000, free: 614_400 }));
        assert_eq!(parse_space(""), None);
        assert_eq!(parse_space("df: error"), None);
    }

    #[test]
    fn archives_are_recognized_by_name() {
        assert_eq!(archive_stem("strona.TAR.gz"), Some("strona"));
        assert_eq!(archive_stem("ż.zip"), Some("ż"));
        assert_eq!(archive_stem(".zip"), None);
        assert_eq!(archive_stem("index.php"), None);
        assert!(is_zip("a.zip").unwrap() && !is_zip("a.tgz").unwrap() && is_zip("a.rar").is_err());
    }
}
