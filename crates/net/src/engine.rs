//! Transfer of a single file.
//!
//! Content is written to a part file in the target directory, verified and
//! only then published under the final name. The target is examined again
//! right before publishing, so changes made by others are not overwritten.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use bytes::Bytes;
use chrono::Utc;
use plikret_core::model::{Entry, EntryKind, Overwrite, Signature, Transfer, TransferState, Verification};
use plikret_core::{Error, Result, msg, path as paths};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::Backend;
use crate::backend::Part;
use crate::hub::{Access, Hub, Lease};

pub const PART_SUFFIX: &str = ".plikret-part";
/// Chunks waiting between the reader and the writer of one transfer.
const QUEUED_CHUNKS: usize = 16;
/// Length of the overlap compared before an interrupted file is continued.
const OVERLAP: u64 = 1024 * 1024;

/// Live state of a running transfer.
#[derive(Default)]
pub struct Progress {
    /// Bytes present on the target, including those of earlier attempts.
    pub done: AtomicU64,
}

/// Marks the beginning of an attempt.
///
/// The caller stores the result before calling [`run`]. After a crash it
/// tells that a part file may exist and what its name is.
pub fn prepare(t: &mut Transfer) {
    t.state = TransferState::Running;
    t.attempts += 1;
    t.error = None;
    t.code = None;
    if t.part.is_none() && !t.append {
        t.part = Some(part_path(paths::parent(&t.target.path), t.id));
    }
}

/// Performs a prepared transfer and stores the outcome in it.
///
/// A cancelled transfer keeps its part file, so it can be continued.
/// `keep` stores the transfer during the attempt, when it holds something that
/// would otherwise be lost after a crash.
pub async fn run(
    hub: &Hub,
    t: &mut Transfer,
    progress: &Progress,
    cancel: &CancellationToken,
    keep: &(dyn Fn(&Transfer) + Send + Sync),
) -> Result<()> {
    let mut publishing = false;
    let result = tokio::select! {
        () = cancel.cancelled() => Err(Error::Cancelled),
        result = perform(hub, t, progress, &mut publishing, keep) => result,
    };
    let result = match result {
        // The answer to the final step was lost; the server knows the truth.
        Err(e) if publishing && (e.is_transient() || matches!(e, Error::Cancelled)) => {
            settle(hub, t).await.map_err(|_| {
                t.state = TransferState::Uncertain;
                Error::Integrity(msg!("transfer.uncertain", path = t.target.path))
            })
        }
        other => other,
    };
    match &result {
        Ok(state) => {
            t.state = *state;
            t.finished = Some(Utc::now());
            (t.part, t.upload) = (None, None);
        }
        Err(e) => {
            if t.state != TransferState::Uncertain {
                t.state = match e {
                    Error::Conflict(_) => TransferState::Conflict,
                    Error::Cancelled => TransferState::Paused,
                    _ => TransferState::Failed,
                };
            }
            t.error = Some(e.message());
            t.code = Some(e.exit_code());
        }
    }
    result.map(|_| ())
}

/// Removes data left by a transfer that will not be continued.
pub async fn discard(hub: &Hub, t: &mut Transfer) -> Result<()> {
    let (part, upload) = (t.part.take(), t.upload.take());
    if part.is_none() && upload.is_none() {
        return Ok(());
    }
    let target = hub.open(t.target.profile, Access::Write).await?;
    if let Some(upload) = upload {
        target.abort_parts(&t.target.path, &upload).await?;
    }
    let Some(part) = part else { return Ok(()) };
    match target.remove_file(&part).await {
        Err(Error::NotFound(_)) => Ok(()),
        other => other,
    }
}

/// Creates missing directories of `path`.
pub async fn ensure_dir(backend: &dyn Backend, path: &str) -> Result<()> {
    let mut missing = Vec::new();
    let mut current = path;
    loop {
        match backend.stat(current).await? {
            Some(e) if e.kind == EntryKind::File => {
                return Err(Error::Conflict(msg!("transfer.is_file", path = current)));
            }
            Some(_) => break,
            None if paths::parent(current) == current || current == "/" => break,
            None => {
                missing.push(current);
                current = paths::parent(current);
            }
        }
    }
    for dir in missing.into_iter().rev() {
        if let Err(e) = backend.mkdir(dir).await {
            // Another transfer may have created it in the meantime.
            if backend.stat(dir).await?.is_none() {
                return Err(e);
            }
        }
    }
    Ok(())
}

fn same(a: Option<&Signature>, b: Option<&Signature>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.same_state(b),
        (None, None) => true,
        _ => false,
    }
}

async fn file(backend: &dyn Backend, path: &str) -> Result<Entry> {
    match backend.stat(path).await? {
        Some(e) if e.kind == EntryKind::File => Ok(e),
        Some(e) if e.kind == EntryKind::Symlink => Err(Error::Unsupported(msg!("transfer.is_link", path))),
        Some(_) => Err(Error::invalid(msg!("transfer.not_file", path))),
        None => Err(Error::NotFound(path.into())),
    }
}

async fn target_state(backend: &dyn Backend, path: &str) -> Result<Option<Entry>> {
    match backend.stat(path).await? {
        Some(e) if e.kind != EntryKind::File => Err(Error::Conflict(msg!("transfer.occupied", path))),
        other => Ok(other),
    }
}

async fn perform(
    hub: &Hub,
    t: &mut Transfer,
    progress: &Progress,
    publishing: &mut bool,
    keep: &(dyn Fn(&Transfer) + Send + Sync),
) -> Result<TransferState> {
    if t.source == t.target {
        return Err(Error::invalid(msg!("transfer.same")));
    }
    let (source, target) = hub.pair(t.source.profile, t.target.profile, t.size).await?;
    let from = file(&source, &t.source.path).await?;
    let from_state = from.signature();
    if t.source_state.as_ref().is_some_and(|s| !s.same_state(&from_state)) {
        return Err(Error::Conflict(msg!("transfer.source_changed", path = t.source.path)));
    }
    if t.source_state.is_none() {
        // Parts of an earlier version of the file cannot be continued.
        abandon_upload(&target, t).await;
    }
    t.source_state = Some(from_state.clone());
    t.size = from.size;

    let existing = target_state(&target, &t.target.path).await?;
    let found = existing.as_ref().map(Entry::signature);
    match (&t.target_state, &found) {
        // An interrupted continuation left a longer beginning, which is
        // compared with the source before anything is added.
        (Some(Some(expected)), Some(now))
            if t.append && t.attempts > 1 && (expected.size..=from.size).contains(&now.size) => {}
        (Some(expected), _) if !same(expected.as_ref(), found.as_ref()) => {
            return Err(Error::Conflict(msg!("transfer.target_changed", path = t.target.path)));
        }
        (Some(_), _) | (None, None) => {}
        (None, Some(_)) => match t.overwrite {
            Overwrite::Ask => return Err(Error::Conflict(msg!("transfer.exists", path = t.target.path))),
            Overwrite::Skip => return Ok(TransferState::Skipped),
            Overwrite::Replace => {}
        },
    }
    t.target_state = Some(found.clone());
    let folder = (t.target.profile, paths::parent(&t.target.path).to_owned());
    let assumed = existing.is_some() || hub.knows_folder(&folder);
    if !assumed {
        ensure_dir(&target, &folder.1).await?;
        hub.remember_folder(folder.clone());
    }

    let caps = target.capabilities();
    let same_storage = t.source.profile == t.target.profile;
    let direct = caps.atomic_upload;
    if t.append && !caps.resume_upload {
        return Err(Error::Unsupported(msg!("feature.resume")));
    }
    let text = t.text && !t.append && !same_storage && (caps.text || source.capabilities().text);
    let destination = match &t.part {
        _ if t.append => t.target.path.clone(),
        Some(part) if !direct => part.clone(),
        Some(_) | None if direct => {
            t.part = None;
            t.target.path.clone()
        }
        _ => return Err(Error::invalid(msg!("transfer.unprepared"))),
    };

    // Copying inside the storage would replace the file that is to be continued.
    let hash = if same_storage && !t.append && caps.server_copy && target.copy(&t.source.path, &destination).await? {
        progress.done.store(from.size, Ordering::Relaxed);
        Copied { hash: None, confirmed: false, length: from.size, lines: 0 }
    } else {
        let mut parts = Vec::new();
        if caps.resume_parts && !text {
            parts = confirmed(&source, &target, t).await?;
            if t.upload.is_none() {
                t.upload = target.begin_parts(&destination, t.size).await?;
                if t.upload.is_some() {
                    keep(t);
                }
            }
        }
        let offset = if !parts.is_empty() {
            parts.iter().map(|p| p.length).sum()
        } else if t.append {
            continued(&source, &target, t, found.as_ref().map_or(0, |f| f.size)).await?
        } else if caps.resume_upload && !direct && !text {
            resume_offset(&source, &target, t, &destination).await?
        } else {
            0
        };
        t.offset = offset;
        progress.done.store(offset, Ordering::Relaxed);
        let guard = direct.then_some(&found);
        match copy(hub, &source, &target, t, &destination, (offset, parts), text, guard, progress).await {
            // The directory disappeared since it was last seen.
            Err(Error::NotFound(_)) if assumed && !direct => {
                ensure_dir(&target, &folder.1).await?;
                copy(hub, &source, &target, t, &destination, (offset, Vec::new()), text, guard, progress).await?
            }
            other => other?,
        }
    };

    // The content may have changed while it was being read.
    if !file(&source, &t.source.path).await?.signature().same_state(&from_state) {
        abandon(&target, t).await;
        return Err(Error::Conflict(msg!("transfer.source_changed_during", path = t.source.path)));
    }
    let written = file(&target, &destination).await?;
    // The size of a converted file depends on the server, but it changes at
    // most by one byte in every line.
    let fits = match (text, caps.text) {
        (true, true) => written.size.abs_diff(hash.length) <= hash.lines,
        (true, false) => written.size == hash.length,
        (false, _) => written.size == from.size,
    };
    if !fits {
        abandon(&target, t).await;
        return Err(Error::Integrity(msg!("transfer.size", path = t.target.path)));
    }
    t.verification = match hash.confirmed {
        true => Verification::Checksum,
        false if text => Verification::None,
        false => Verification::Size,
    };
    if t.verify_content && !hash.confirmed && !text {
        let expected = match hash.hash {
            Some(hash) => hash,
            None => digest(&source, &t.source.path).await?,
        };
        if digest(&target, &destination).await? != expected {
            abandon(&target, t).await;
            return Err(Error::Integrity(msg!("transfer.checksum", path = t.target.path)));
        }
        t.verification = Verification::Checksum;
    }
    if direct {
        return Ok(TransferState::Done);
    }
    if t.append {
        if let Some(modified) = from.modified.filter(|_| caps.set_modified) {
            optional(target.set_modified(&destination, modified).await)?;
        }
        return Ok(TransferState::Done);
    }

    if let Some(mode) = existing.as_ref().and_then(|e| e.mode).filter(|_| caps.modes) {
        optional(target.set_mode(&destination, mode).await)?;
    }
    let set_time = async {
        match from.modified.filter(|_| caps.set_modified) {
            Some(modified) => optional(target.set_modified(&destination, modified).await),
            None => Ok(()),
        }
    };
    let (time, now) = tokio::join!(set_time, target_state(&target, &t.target.path));
    time?;
    let now = now?.map(|e| e.signature());
    if !same(now.as_ref(), found.as_ref()) {
        abandon(&target, t).await;
        return Err(Error::Conflict(msg!("transfer.target_changed_during", path = t.target.path)));
    }
    *publishing = true;
    target
        .rename(&destination, &t.target.path, found.is_some())
        .await
        .inspect_err(|e| *publishing = e.is_transient())?;
    *publishing = false;
    Ok(TransferState::Done)
}

fn part_path(folder: &str, id: uuid::Uuid) -> String {
    format!("{}/.{}{PART_SUFFIX}", folder.trim_end_matches('/'), id.simple())
}

/// Attributes are a convenience; a server may refuse to change them.
fn optional(result: Result<()>) -> Result<()> {
    match result {
        Err(Error::Unsupported(_) | Error::Denied(_) | Error::NotFound(_)) => Ok(()),
        other => other,
    }
}

async fn abandon(target: &Lease<'_>, t: &mut Transfer) {
    if let Some(part) = t.part.take() {
        let _ = target.remove_file(&part).await;
    }
}

async fn abandon_upload(target: &Lease<'_>, t: &mut Transfer) {
    if let Some(upload) = t.upload.take() {
        let _ = target.abort_parts(&t.target.path, &upload).await;
    }
}

/// Parts of an interrupted upload that can be continued.
///
/// The last one is compared with the source. When it differs, the upload is
/// removed and the file is sent again.
async fn confirmed(source: &Lease<'_>, target: &Lease<'_>, t: &mut Transfer) -> Result<Vec<Part>> {
    let Some(upload) = t.upload.clone() else { return Ok(Vec::new()) };
    let parts = match target.parts(&t.target.path, &upload, t.size).await {
        // The storage removes old uploads on its own.
        Err(Error::NotFound(_)) => {
            t.upload = None;
            return Ok(Vec::new());
        }
        other => other?,
    };
    let Some(last) = parts.last() else { return Ok(parts) };
    let end: u64 = parts.iter().map(|p| p.length).sum();
    let mut reader = source.read(&t.source.path, end - last.length).await?;
    let (mut hash, mut left) = (md5::Context::new(), last.length);
    while left > 0 {
        let Some(chunk) = reader.next().await? else { break };
        let used = chunk.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        hash.consume(&chunk[..used]);
        left -= used as u64;
    }
    if left == 0 && last.tag.trim_matches('"').eq_ignore_ascii_case(&format!("{:x}", hash.finalize())) {
        return Ok(parts);
    }
    abandon_upload(target, t).await;
    Ok(Vec::new())
}

/// Position from which an interrupted transfer can continue.
///
/// The end of the part file is compared with the source. A difference means
/// that the data cannot be trusted and the file is sent again.
async fn resume_offset(source: &Lease<'_>, target: &Lease<'_>, t: &Transfer, part: &str) -> Result<u64> {
    if t.attempts <= 1 && t.offset == 0 {
        return Ok(0);
    }
    let Some(entry) = target.stat(part).await? else { return Ok(0) };
    if entry.kind != EntryKind::File || entry.size == 0 || entry.size > t.size {
        return Ok(0);
    }
    let start = entry.size.saturating_sub(OVERLAP);
    let length = entry.size - start;
    let (a, b) = tokio::join!(excerpt(source, &t.source.path, start, length), excerpt(target, part, start, length));
    Ok(if a? == b? { entry.size } else { 0 })
}

/// Checks that the existing target is the beginning of the source and returns
/// its length.
async fn continued(source: &Lease<'_>, target: &Lease<'_>, t: &Transfer, size: u64) -> Result<u64> {
    let start = size.saturating_sub(OVERLAP);
    let length = size - start;
    let path = &t.target.path;
    let (a, b) =
        tokio::try_join!(excerpt(source, &t.source.path, start, length), excerpt(target, path, start, length))?;
    if a == b { Ok(size) } else { Err(Error::Conflict(msg!("transfer.different_start", path))) }
}

async fn excerpt(backend: &Lease<'_>, path: &str, offset: u64, length: u64) -> Result<Vec<u8>> {
    let mut reader = backend.read(path, offset).await?;
    let mut out = Vec::new();
    while (out.len() as u64) < length {
        let Some(chunk) = reader.next().await? else { break };
        out.extend_from_slice(&chunk);
    }
    out.truncate(length as usize);
    Ok(out)
}

/// Digest computed by the server, or from downloaded content.
async fn digest(backend: &Lease<'_>, path: &str) -> Result<String> {
    if let Some(sum) = backend.sha256(path).await? {
        return Ok(sum);
    }
    let mut reader = backend.read(path, 0).await?;
    let mut hash = Sha256::new();
    while let Some(chunk) = reader.next().await? {
        hash.update(&chunk);
    }
    Ok(hex::encode(hash.finalize()))
}

struct Copied {
    hash: Option<String>,
    /// The server compared the content with a digest from this computer.
    confirmed: bool,
    /// Bytes passed to the target, including those of earlier attempts.
    length: u64,
    /// Line feeds among them.
    lines: u64,
}

/// Copies content from `offset`, after the parts confirmed earlier. `guard` is the expected state of a file that
/// the target replaces at once, without a part file.
#[allow(clippy::too_many_arguments)]
async fn copy(
    hub: &Hub,
    source: &Lease<'_>,
    target: &Lease<'_>,
    t: &Transfer,
    path: &str,
    (offset, parts): (u64, Vec<Part>),
    text: bool,
    guard: Option<&Option<Signature>>,
    progress: &Progress,
) -> Result<Copied> {
    let limiter = target.profile.as_ref().map(|p| hub.limiter(p));
    let hashing = t.verify_content && offset == 0 && !text;
    // The length is known in advance only when the source sends exact bytes.
    let exact = !(text && source.capabilities().text);
    let complete = AtomicBool::new(false);
    let complete = &complete;
    let (sender, mut receiver) = mpsc::channel::<Bytes>(QUEUED_CHUNKS);
    let read = async move {
        let mut hash = hashing.then(Sha256::new);
        let mut left = t.size - offset;
        if left > 0 {
            let mut reader = if text {
                source.read_text(&t.source.path).await?
            } else {
                source.read(&t.source.path, offset).await?
            };
            while let Some(chunk) = reader.next().await? {
                if exact {
                    left = left.checked_sub(chunk.len() as u64).ok_or_else(|| changed(t))?;
                }
                if let Some(hash) = &mut hash {
                    hash.update(&chunk);
                }
                if sender.send(chunk).await.is_err() {
                    // The writer failed and reports the cause.
                    return Ok(None);
                }
            }
        }
        if left > 0 && exact {
            return Err(changed(t));
        }
        complete.store(true, Ordering::Release);
        Ok(hash.map(|h| hex::encode(h.finalize())))
    };
    let write = async {
        let mut writer = match &t.upload {
            _ if text => target.write_text(path, t.size).await?,
            Some(upload) => target.write_parts(path, upload, parts, t.size).await?,
            None => target.write(path, offset, t.size).await?,
        };
        let (mut sent, mut lines) = (offset, 0);
        while let Some(chunk) = receiver.recv().await {
            let length = chunk.len();
            if text {
                lines += chunk.iter().filter(|b| **b == b'\n').count() as u64;
            }
            hub.limit.take(length).await;
            if let Some(limiter) = &limiter {
                limiter.take(length).await;
            }
            writer.write(chunk).await?;
            sent += length as u64;
            progress.done.store(sent.min(t.size), Ordering::Relaxed);
        }
        if !complete.load(Ordering::Acquire) || (!text && sent != t.size) {
            // The reader failed; the incomplete file must not be confirmed.
            return Err(changed(t));
        }
        if let Some(expected) = guard {
            let now = target_state(target, path).await?.map(|e| e.signature());
            if !same(now.as_ref(), expected.as_ref()) {
                return Err(Error::Conflict(msg!("transfer.target_changed_during", path)));
            }
        }
        Ok((writer.finish().await?, sent, lines))
    };
    let (hash, (confirmed, length, lines)) = tokio::try_join!(read, write)?;
    Ok(Copied { hash, confirmed, length, lines })
}

fn changed(t: &Transfer) -> Error {
    Error::Conflict(msg!("transfer.length", path = t.source.path))
}

/// Determines the outcome of publishing after the connection was lost.
async fn settle(hub: &Hub, t: &Transfer) -> Result<TransferState> {
    let target = hub.open(t.target.profile, Access::Read).await?;
    let part = match &t.part {
        Some(part) => target.stat(part).await?,
        None => None,
    };
    let current = target.stat(&t.target.path).await?;
    match current {
        Some(e) if part.is_none() && e.kind == EntryKind::File => {
            // The size of a converted file is unknown, but it is a new file.
            let replaced = t.target_state.as_ref().is_some_and(|old| !same(old.as_ref(), Some(&e.signature())));
            if e.size == t.size || (t.text && replaced) {
                Ok(TransferState::Done)
            } else {
                Err(Error::Integrity(msg!("transfer.unknown")))
            }
        }
        _ => Err(Error::Integrity(msg!("transfer.unknown"))),
    }
}
