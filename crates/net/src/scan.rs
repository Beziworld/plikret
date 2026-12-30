//! Recursive listing of directories.

use futures::stream::{FuturesUnordered, StreamExt};
use plikret_core::model::EntryKind;
use plikret_core::plan::Inventory;
use plikret_core::rules::Matcher;
use plikret_core::{Error, Result, msg, path as paths};
use tokio_util::sync::CancellationToken;

use crate::Backend;

/// Directories listed at the same time through one connection.
const PARALLEL: usize = 16;
/// Protects memory against endless structures created by a faulty server.
const MAX_ENTRIES: usize = 5_000_000;
const MAX_DEPTH: usize = 200;

/// Collects entries below `root` keyed by relative path.
///
/// Excluded directories are not entered. Unreadable directories are recorded
/// instead of being treated as empty. Symbolic links are never followed.
pub async fn inventory(
    backend: &dyn Backend,
    root: &str,
    rules: Option<&Matcher>,
    cancel: &CancellationToken,
    progress: &(dyn Fn(usize) + Sync),
) -> Result<Inventory> {
    let mut out = Inventory::default();
    let mut waiting = vec![String::new()];
    let mut running = FuturesUnordered::new();
    loop {
        while running.len() < PARALLEL
            && let Some(dir) = waiting.pop()
        {
            running.push(async move {
                let list = match paths::join(root, &dir) {
                    Ok(path) => backend.list(&path).await,
                    Err(e) => Err(e),
                };
                (dir, list)
            });
        }
        let next = tokio::select! {
            () = cancel.cancelled() => return Err(Error::Cancelled),
            next = running.next() => next,
        };
        let Some((dir, list)) = next else { break };
        let list = match list {
            Ok(list) => list,
            Err(e @ (Error::Connection(_) | Error::Auth(_))) => return Err(e),
            Err(e) if dir.is_empty() => return Err(e),
            Err(e) => {
                out.unreadable.insert(dir, e.message());
                continue;
            }
        };
        for entry in list {
            let path = if dir.is_empty() { entry.name.clone() } else { format!("{dir}/{}", entry.name) };
            if rules.is_some_and(|r| r.excluded(&path).is_some()) {
                continue;
            }
            if entry.kind == EntryKind::Dir {
                if path.matches('/').count() >= MAX_DEPTH {
                    out.unreadable.insert(path.clone(), msg!("scan.deep"));
                } else {
                    waiting.push(path.clone());
                }
            }
            out.entries.insert(path, entry);
        }
        if out.entries.len() > MAX_ENTRIES {
            return Err(Error::invalid(msg!("scan.large")));
        }
        progress(out.entries.len());
    }
    Ok(out)
}
