//! Copies of server files opened in an external editor.
//!
//! A draft remembers the state of the server file it was made from. Saved
//! changes return through an ordinary plan, so a file changed by somebody else
//! in the meantime is reported as a conflict instead of being replaced.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use plikret_core::i18n::Message;
use plikret_core::location::write_atomic;
use plikret_core::model::{Entry, EntryKind, Location, Signature};
use plikret_core::plan::Plan;
use plikret_core::store::Store;
use plikret_core::{Error, Result, msg, path as paths};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::hub::{Access, Hub};
use crate::{Backend, deploy, local, ops};

/// Larger files are not meant for a text editor.
pub const MAX_SIZE: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub id: Uuid,
    /// Directory of the file on the server.
    pub place: Location,
    pub name: String,
    /// State of the server file the draft is based on.
    base: Signature,
    /// State of the local copy at the same moment.
    copy: Signature,
    /// Digest of the content both sides had in common.
    pub sha256: String,
}

impl Draft {
    fn folder(&self, drafts: &Path) -> PathBuf {
        drafts.join(self.id.to_string())
    }

    /// File opened in the editor.
    pub fn file(&self, drafts: &Path) -> PathBuf {
        self.folder(drafts).join(&self.name)
    }

    /// Directory for the current version of the server.
    fn other(&self, drafts: &Path) -> PathBuf {
        drafts.join(format!("{}-server", self.id))
    }

    fn save(&self, drafts: &Path) -> Result<()> {
        write_atomic(&description(drafts, self.id), &serde_json::to_vec_pretty(self)?)
    }

    fn source(&self, drafts: &Path) -> Location {
        Location { profile: None, path: local::from_native(&self.folder(drafts)) }
    }

    fn remember(&self, store: &Store, drafts: &Path) -> Result<()> {
        let state = Some((self.copy.clone(), self.base.clone()));
        let key = deploy::pair_key(&self.source(drafts), &self.place);
        store.update_baseline(&key, &BTreeMap::from([(self.name.clone(), state)]))
    }
}

fn description(drafts: &Path, id: Uuid) -> PathBuf {
    drafts.join(format!("{id}.json"))
}

/// Digest of a file on this computer.
pub fn digest(file: &Path) -> std::io::Result<String> {
    let mut hash = Sha256::new();
    std::io::copy(&mut std::fs::File::open(file)?, &mut hash)?;
    Ok(hex::encode(hash.finalize()))
}

/// Saves the current server file as `file` and returns its state.
async fn fetch(hub: &Hub, place: &Location, name: &str, file: &Path, cancel: &CancellationToken) -> Result<Entry> {
    let path = paths::join(&place.path, name)?;
    let server = hub.open(place.profile, Access::Read).await?;
    let missing = || Error::NotFound(path.clone().into());
    let before = server.stat(&path).await?.ok_or_else(missing)?;
    if before.kind != EntryKind::File {
        return Err(Error::Unsupported(msg!("draft.not_a_file", path)));
    }
    let too_large = || Error::invalid(msg!("draft.too_large", path, limit = MAX_SIZE / 1024 / 1024));
    if before.size > MAX_SIZE {
        return Err(too_large());
    }
    let part = file.with_file_name(format!("{}.part", Uuid::new_v4()));
    let work = async {
        let mut out = tokio::fs::File::create_new(&part).await?;
        let mut source = server.read(&path, 0).await?;
        let mut size = 0;
        while let Some(chunk) = source.next().await? {
            size += chunk.len() as u64;
            if size > MAX_SIZE {
                return Err(too_large());
            }
            out.write_all(&chunk).await?;
        }
        out.sync_all().await?;
        drop((out, source));
        let after = server.stat(&path).await?.ok_or_else(missing)?;
        if size != before.size || !after.signature().same_state(&before.signature()) {
            return Err(Error::Conflict(msg!("draft.changing", path)));
        }
        tokio::fs::rename(&part, file).await?;
        Ok(after)
    };
    let result = tokio::select! {
        result = work => result,
        () = cancel.cancelled() => Err(Error::Cancelled),
    };
    if result.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    result
}

/// Downloads a server file for editing.
///
/// `previous` is an earlier draft of the same file. Its copy stays at the same
/// path, so an editor that still shows it can reload the content. Changes that
/// were not sent yet are never replaced.
pub async fn open(
    hub: &Hub,
    drafts: &Path,
    place: &Location,
    name: &str,
    previous: Option<&Draft>,
    cancel: &CancellationToken,
) -> Result<Draft> {
    paths::check_windows_name(name)?;
    if let Some(old) = previous
        && digest(&old.file(drafts)).is_ok_and(|now| now != old.sha256)
    {
        return Ok(old.clone());
    }
    let id = previous.map_or_else(Uuid::new_v4, |d| d.id);
    let mut draft = Draft {
        id,
        place: place.clone(),
        name: name.into(),
        base: Signature::default(),
        copy: Signature::default(),
        sha256: String::new(),
    };
    let (folder, file) = (draft.folder(drafts), draft.file(drafts));
    tokio::fs::create_dir_all(&folder).await?;
    let work = async {
        draft.base = fetch(hub, place, name, &file, cancel).await?.signature();
        draft.copy = state(&file).await?;
        draft.sha256 = digest(&file)?;
        draft.save(drafts)
    };
    if let Err(e) = work.await {
        if previous.is_none() {
            let _ = std::fs::remove_dir_all(&folder);
        }
        return Err(e);
    }
    Ok(draft)
}

async fn state(file: &Path) -> Result<Signature> {
    let path = local::from_native(file);
    let entry = local::Local.stat(&path).await?.ok_or_else(|| Error::NotFound(path.into()))?;
    Ok(entry.signature())
}

/// Reason for which changes of the file could not be sent back.
pub fn obstacle(hub: &Hub, place: &Location, name: &str) -> Result<Option<Message>> {
    if let Some(id) = place.profile
        && let Err(e) = hub.store.profile(id)?.ensure_writable()
    {
        return Ok(Some(e.message()));
    }
    let guard = ops::Guard::new(hub, place.profile)?;
    Ok(guard.rule(&paths::join(&place.path, name)?).map(plikret_core::plan::protected_by))
}

/// Compares a draft with the server and prepares the plan of sending it.
pub async fn prepare(hub: &Hub, drafts: &Path, draft: &Draft, cancel: &CancellationToken) -> Result<Plan> {
    if let Some(reason) = obstacle(hub, &draft.place, &draft.name)? {
        return Err(Error::Protected(reason));
    }
    draft.remember(&hub.store, drafts)?;
    let names = vec![draft.name.clone()];
    deploy::prepare_files(hub, draft.source(drafts), draft.place.clone(), names, cancel, &|_| {}).await
}

/// Notes that the server has the content with the given digest.
pub fn sent(store: &Store, drafts: &Path, draft: &mut Draft, sha256: String) -> Result<()> {
    let key = deploy::pair_key(&draft.source(drafts), &draft.place);
    if let Some((copy, base)) = store.baseline(&key)?.remove(&draft.name) {
        (draft.copy, draft.base) = (copy, base);
    }
    draft.sha256 = sha256;
    draft.save(drafts)
}

/// Downloads the current version of the server next to the draft.
pub async fn theirs(hub: &Hub, drafts: &Path, draft: &Draft, cancel: &CancellationToken) -> Result<PathBuf> {
    let folder = draft.other(drafts);
    tokio::fs::create_dir_all(&folder).await?;
    let file = folder.join(&draft.name);
    fetch(hub, &draft.place, &draft.name, &file, cancel).await?;
    Ok(file)
}

/// Removes a draft together with changes that were not sent.
pub fn discard(store: &Store, drafts: &Path, draft: &Draft) -> Result<()> {
    for folder in [draft.folder(drafts), draft.other(drafts)] {
        match std::fs::remove_dir_all(folder) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
    }
    std::fs::remove_file(description(drafts, draft.id))?;
    let key = deploy::pair_key(&draft.source(drafts), &draft.place);
    store.update_baseline(&key, &BTreeMap::from([(draft.name.clone(), None)]))
}

/// Drafts with changes that were not sent before the program was closed.
///
/// Copies equal to the server file are removed. A draft that cannot be read is
/// left on the disk, because it may contain the only copy of somebody's work.
pub fn load(store: &Store, drafts: &Path) -> Result<Vec<Draft>> {
    let mut left = Vec::new();
    for item in std::fs::read_dir(drafts)? {
        let path = item?.path();
        if path.extension().is_none_or(|e| e != "json") {
            continue;
        }
        let Some(draft) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Draft>(&b).ok()) else {
            continue;
        };
        if paths::check_windows_name(&draft.name).is_err() {
            continue;
        }
        match digest(&draft.file(drafts)) {
            Ok(now) if now == draft.sha256 => discard(store, drafts, &draft)?,
            // Other files in the directory may have been saved there by the user.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if std::fs::read_dir(draft.folder(drafts)).is_ok_and(|mut d| d.next().is_none()) {
                    discard(store, drafts, &draft)?;
                }
            }
            _ => left.push(draft),
        }
    }
    left.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(left)
}
