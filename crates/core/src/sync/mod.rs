//! Copy of the site manager and its exchange between computers.
//!
//! Computers share a directory kept by any cloud program. Each one writes only
//! its own file, so the cloud never has to choose between two versions of the
//! same file. The content is merged item by item.

mod envelope;
mod merge;
mod sites;

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;
use zeroize::Zeroizing;

pub use envelope::{MIN_PASSWORD, check_password};
pub use merge::{Clock, Conflict, Item, Items};
pub use sites::{BOOKMARKS, summary};

use crate::i18n::Message;
use crate::location::{DataDir, exclusive};
use crate::store::Store;
use crate::vault::{Vault, random};
use crate::{Error, Result};

const CONFIG: &str = "sync-config";
const STATE: &str = "sync-state";
const COPIES: &str = "site-copies";
const COPIED: &str = "site-copies-state";
/// Entries of the vault.
pub const PASSWORD: &str = "sync/password";
const DIGEST_KEY: &str = "sync/digest-key";
const EXTENSION: &str = "plikret";
const PREFIX: &str = "plikret-sync-";
/// Attempts to save while another program keeps changing the database.
const ATTEMPTS: usize = 5;

/// Selection of data that leaves this computer.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Contents of SSH key files.
    #[serde(default)]
    pub keys: bool,
    /// Settings of the program.
    #[serde(default)]
    pub settings: bool,
    /// Folders of profiles; an empty list means all.
    #[serde(default)]
    pub folders: Vec<String>,
}

impl Scope {
    fn includes(&self, folder: &str) -> bool {
        self.folders.is_empty()
            || self
                .folders
                .iter()
                .any(|f| folder == f || folder.strip_prefix(f.as_str()).is_some_and(|r| r.starts_with('/')))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub directory: PathBuf,
    pub device: Uuid,
    /// Name of this computer shown on the others.
    pub name: String,
    /// Computer on which the identifier was created. A copied data directory
    /// needs a new one, because two computers must not write the same file.
    pub host: String,
    #[serde(default)]
    pub scope: Scope,
}

/// Automatic copies kept on this computer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Copies {
    pub enabled: bool,
    pub kept: usize,
}

impl Default for Copies {
    fn default() -> Self {
        Self { enabled: false, kept: 20 }
    }
}

/// Decrypted content of a file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Content {
    pub device: Uuid,
    pub name: String,
    pub created: DateTime<Utc>,
    pub items: Items,
}

/// Remembered result of the last exchange, without any values.
#[derive(Default, Serialize, Deserialize)]
struct State {
    items: BTreeMap<String, Known>,
    /// Digests of files already merged.
    #[serde(default)]
    seen: BTreeMap<String, String>,
    #[serde(default)]
    last: Option<DateTime<Utc>>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    /// Keyed digest of the value; `None` records a removal.
    digest: Option<String>,
    clock: Clock,
    /// Lies outside the chosen folders, so it never leaves this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    held: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChangeKind {
    Added,
    Changed,
    Removed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub title: String,
}

/// Prepared changes of this computer, not saved yet.
pub struct Merge {
    /// Everything on this computer at the time of the comparison.
    whole: Items,
    /// Part of it that takes part in the exchange.
    before: Items,
    after: Items,
    /// Items outside the chosen folders.
    held: Items,
    /// Versions of items that are neither exchanged nor removed.
    carried: BTreeMap<String, Known>,
    seen: BTreeMap<String, String>,
    pub changes: Vec<Change>,
    pub conflicts: Vec<Conflict>,
    /// Files that could not be used, with the reason.
    pub skipped: Vec<(String, Message)>,
    /// Own changes the other computers have not received yet.
    pub outgoing: bool,
    /// Keeps exchanges of other programs with the same data waiting.
    _lock: Option<std::fs::File>,
}

impl Merge {
    /// Name of the item in conflict.
    pub fn title(&self, conflict: &Conflict) -> String {
        let item = if conflict.mine.value.is_some() { &conflict.mine } else { &conflict.theirs };
        sites::title(&conflict.key, item, &self.after)
    }

    /// Records a decision about one conflict.
    pub fn settle(&mut self, key: &str, take_theirs: bool, device: Uuid) {
        let Some(at) = self.conflicts.iter().position(|c| c.key == key) else { return };
        let conflict = self.conflicts.remove(at);
        self.after.insert(conflict.key.clone(), merge::settle(&conflict, take_theirs, device));
        self.outgoing = true;
        self.changes = describe(&self.before, &self.after);
    }

    /// Nothing changes on this computer and nothing waits to be sent.
    pub fn is_idle(&self) -> bool {
        self.changes.is_empty() && self.conflicts.is_empty() && !self.outgoing
    }
}

fn describe(before: &Items, after: &Items) -> Vec<Change> {
    let value = |items: &Items, key: &str| items.get(key).and_then(|i| i.value.clone());
    after
        .iter()
        .filter_map(|(key, next)| {
            let kind = match (value(before, key), &next.value) {
                (None, Some(_)) => ChangeKind::Added,
                (Some(_), None) => ChangeKind::Removed,
                (Some(a), Some(b)) if a != *b => ChangeKind::Changed,
                _ => return None,
            };
            let shown = if next.value.is_some() { next } else { before.get(key)? };
            let names = if next.value.is_some() { after } else { before };
            Some(Change { kind, title: sites::title(key, shown, names) })
        })
        .collect()
}

/// Access to the data exchanged between computers.
pub struct Sync<'a> {
    pub data: &'a DataDir,
    pub store: &'a Store,
    pub vault: &'a mut Vault,
}

impl Sync<'_> {
    pub fn config(store: &Store) -> Result<Option<Config>> {
        store.setting::<Option<Config>>(CONFIG).map(Option::flatten)
    }

    pub fn last(store: &Store) -> Result<Option<DateTime<Utc>>> {
        Ok(store.setting::<State>(STATE)?.and_then(|s| s.last))
    }

    /// Turns synchronization on. With files of other computers present, the
    /// password has to open them, so a typing error cannot split the group.
    pub fn enable(&mut self, directory: &Path, name: &str, scope: Scope, password: &str) -> Result<Config> {
        check_password(password)?;
        if !directory.is_absolute() || !directory.is_dir() {
            return Err(Error::NotFound(msg!("sync.directory", path = directory.display())));
        }
        if directory.starts_with(self.data.root()) {
            return Err(Error::invalid(msg!("sync.inside_data")));
        }
        let _lock = self.lock()?;
        for file in shared_files(directory)? {
            match envelope::decode(&envelope::read(&file)?, password) {
                Ok(_) | Err(Error::Conflict(_)) => {}
                Err(e) => return Err(e),
            }
        }
        self.remember(password)?;
        // A new identifier keeps versions apart from those of an earlier setup.
        let config =
            Config { directory: directory.into(), device: Uuid::new_v4(), name: name.into(), host: computer(), scope };
        self.store.set_setting(STATE, &State::default())?;
        self.store.set_setting(CONFIG, &Some(&config))?;
        Ok(config)
    }

    /// Only one program at a time exchanges the same data.
    fn lock(&self) -> Result<std::fs::File> {
        exclusive(&self.data.root().join("sync.lock"))
    }

    fn remember(&mut self, password: &str) -> Result<()> {
        let mut entries = vec![(PASSWORD.to_owned(), Zeroizing::new(password.to_owned()))];
        if !self.vault.contains(DIGEST_KEY) {
            let key: [u8; 32] = random()?;
            entries.push((DIGEST_KEY.into(), Zeroizing::new(hex::encode(key))));
        }
        self.vault.put_all(&entries)
    }

    /// Turns synchronization off. Profiles stay, as do files of other computers.
    pub fn disable(&mut self) -> Result<()> {
        let _lock = self.lock()?;
        if let Some(config) = Self::config(self.store)? {
            match std::fs::remove_file(config.directory.join(own_file(config.device))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        if !Self::copies_config(self.store)?.enabled {
            self.vault.change(&[], &[PASSWORD.into(), DIGEST_KEY.into()])?;
        }
        self.store.set_setting(CONFIG, &None::<Config>)?;
        self.store.set_setting(STATE, &State::default())
    }

    /// Changes the selection of data. Files already read are read again.
    pub fn set_scope(&self, scope: Scope) -> Result<()> {
        let _lock = self.lock()?;
        let mut config = Self::config(self.store)?.ok_or_else(|| Error::invalid(msg!("sync.off")))?;
        config.scope = scope;
        let mut state: State = self.store.setting(STATE)?.unwrap_or_default();
        state.seen.clear();
        // Items removed only here may be received again.
        state.items.retain(|_, k| !k.held || k.digest.is_some());
        self.store.set_setting(STATE, &state)?;
        self.store.set_setting(CONFIG, &Some(config))
    }

    /// Settings with an identifier that no other computer uses.
    ///
    /// The own file being ahead of the database means that an older database
    /// was restored. Counting from its state would repeat numbers already
    /// known to other computers, which would silently discard new changes.
    fn identity(&self, state: &State, password: &str) -> Result<Config> {
        let mut config = Self::config(self.store)?.ok_or_else(|| Error::invalid(msg!("sync.off")))?;
        let mut foreign = config.host != computer();
        let name = own_file(config.device);
        let path = config.directory.join(&name);
        if !foreign && path.exists() {
            let data = envelope::read(&path)?;
            if state.seen.get(&name) != Some(&digest(&data))
                && let Ok(content) = envelope::decode(&data, password)
            {
                let known = |key: &str| state.items.get(key).map_or(0, |k| k.clock.count(config.device));
                foreign = content.items.iter().any(|(key, i)| i.clock.count(config.device) > known(key));
            }
        }
        if foreign {
            if config.host != computer() {
                (config.host, config.name) = (computer(), computer());
            }
            config.device = Uuid::new_v4();
            self.store.set_setting(CONFIG, &Some(&config))?;
        }
        Ok(config)
    }

    /// Records that the directory was checked and nothing has to be saved here.
    ///
    /// Versions and read files are remembered, so the same files do not have to
    /// be decrypted every time.
    pub fn note_exchange(&self, merge: &Merge) -> Result<()> {
        let mut state: State = self.store.setting(STATE)?.unwrap_or_default();
        let own = Self::config(self.store)?.map(|c| own_file(c.device));
        let own = own.and_then(|name| state.seen.remove_entry(&name));
        state.items = self.known(merge)?;
        state.seen = merge.seen.clone();
        state.seen.extend(own);
        state.last = Some(Utc::now());
        self.store.set_setting(STATE, &state)
    }

    /// Compares this computer with files of the others. Nothing is written.
    pub fn prepare(&mut self) -> Result<Merge> {
        let lock = self.lock()?;
        self.vault.refresh()?;
        let state: State = self.store.setting(STATE)?.unwrap_or_default();
        let password = self.vault.get(PASSWORD)?.ok_or_else(|| Error::invalid(msg!("sync.off")))?;
        let config = self.identity(&state, &password)?;
        let whole = sites::collect(self.store, self.vault, &everywhere(&config.scope))?;
        let before = sites::collect(self.store, self.vault, &config.scope)?;
        let mut merge = Merge {
            whole,
            before,
            after: Items::new(),
            held: Items::new(),
            carried: BTreeMap::new(),
            seen: BTreeMap::new(),
            changes: Vec::new(),
            conflicts: Vec::new(),
            skipped: Vec::new(),
            outgoing: false,
            _lock: Some(lock),
        };
        self.versions(&mut merge, &state, &config)?;
        merge.outgoing = self.known(&merge)? != state.items;
        let mut own = merge.after.clone();
        own.extend(merge.held.clone());
        let (mut offered, mut met) = (Items::new(), false);
        for file in shared_files(&config.directory)? {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if name == own_file(config.device) {
                // A file that was not saved or was replaced has to be written again.
                met = true;
                merge.outgoing |= state.seen.get(&name) != Some(&digest(&envelope::read(&file)?));
                continue;
            }
            let content = envelope::read(&file).and_then(|data| {
                let digest = digest(&data);
                // Conflicts are not remembered, so their files stay unseen.
                if state.seen.get(&name) == Some(&digest) {
                    return Ok((digest, None));
                }
                Ok((digest, Some(envelope::decode(&data, &password)?)))
            });
            match content {
                Ok((digest, content)) => {
                    let mut clean = true;
                    if let Some(mut content) = content.filter(|c| c.device != config.device) {
                        let unusable = sites::restrict(&mut content.items, &config.scope);
                        if unusable > 0 {
                            merge.skipped.push((name.clone(), msg!("sync.items_unusable", count = unusable)));
                        }
                        offered.extend(content.items.iter().map(|(k, i)| (k.clone(), i.clone())));
                        admit(&mut merge, &mut content.items);
                        let found = merge::merge(&mut merge.after, &content.items, &content.name);
                        clean = found.is_empty() && unusable == 0;
                        merge.conflicts.extend(found);
                    }
                    if clean {
                        merge.seen.insert(name, digest);
                    }
                }
                Err(e) => merge.skipped.push((name, e.message())),
            }
        }
        merge.outgoing |= !met;
        let settled = merge.conflicts.len();
        self.guard_hosts(&own, &mut merge.after, &mut merge.conflicts);
        let mut open = merge.conflicts.len() > settled;
        open |= keep_references(&mut merge, &own, &offered, config.device);
        if open {
            // Files with an open question have to be read again next time.
            merge.seen.clear();
        }
        // A later file may already include the answer to an earlier conflict.
        merge.conflicts.retain(|c| merge.after.get(&c.key) == Some(&c.mine));
        let mut keys = BTreeSet::new();
        merge.conflicts.retain(|c| keys.insert(c.key.clone()));
        merge.changes = describe(&merge.before, &merge.after);
        Ok(merge)
    }

    /// A changed identity of a server is never accepted without a decision.
    fn guard_hosts(&self, before: &Items, after: &mut Items, conflicts: &mut Vec<Conflict>) {
        for (key, known) in before.iter().filter(|(k, _)| k.starts_with("host/")) {
            let Some(next) = after.get(key).filter(|n| n.value.is_some() && n.value != known.value) else { continue };
            let theirs = next.clone();
            conflicts.push(Conflict { key: key.clone(), mine: known.clone(), theirs, device: String::new() });
            after.insert(key.clone(), known.clone());
        }
    }

    /// Saves the merged state here and the own file for other computers.
    ///
    /// The previous state is kept in a copy, so it can be restored.
    pub fn apply(&mut self, merge: Merge) -> Result<()> {
        let config = Self::config(self.store)?.ok_or_else(|| Error::invalid(msg!("sync.off")))?;
        let password = self.vault.get(PASSWORD)?.ok_or_else(|| Error::invalid(msg!("sync.off")))?;
        let mut state = State { items: self.known(&merge)?, seen: merge.seen.clone(), last: Some(Utc::now()) };
        let content =
            Content { device: config.device, name: config.name, created: Utc::now(), items: merge.after.clone() };
        let name = own_file(config.device);
        let file = config.directory.join(&name);
        // Encryption is slow, so it comes before the comparison and the change.
        let encoded = if merge.outgoing || !merge.changes.is_empty() || !file.exists() {
            Some(envelope::encode(&content, &password)?)
        } else {
            None
        };
        // Remembered before writing, so a failed write is repeated next time.
        let own = match &encoded {
            Some(data) => digest(data),
            None => digest(&envelope::read(&file)?),
        };
        state.seen.insert(name, own);
        if !merge.changes.is_empty() {
            self.keep_copy(&password)?;
        }
        let extra = [(STATE.to_owned(), serde_json::to_value(&state)?)].into();
        self.write(&merge, &everywhere(&config.scope), &extra)?;
        encoded.map_or(Ok(()), |data| crate::location::write_atomic(&file, &data))
    }

    /// Saves the result, but only over the state it was prepared for.
    fn write(&mut self, merge: &Merge, scope: &Scope, extra: &BTreeMap<String, serde_json::Value>) -> Result<()> {
        let keys = self.data.root().join("keys");
        for _ in 0..ATTEMPTS {
            let at = self.store.revision()?;
            self.vault.refresh()?;
            if values(&sites::collect(self.store, self.vault, scope)?) != values(&merge.whole) {
                break;
            }
            let mut writer = sites::Writer { store: self.store, vault: self.vault, keys: keys.clone() };
            // Any other record, for example of a transfer, may have changed.
            if writer.write(&merge.before, &merge.after, extra.clone(), at)? {
                return Ok(());
            }
        }
        Err(Error::Conflict(msg!("sync.changed_meanwhile")))
    }

    /// Adds versions to the current values, including removed items.
    fn versions(&self, merge: &mut Merge, state: &State, config: &Config) -> Result<()> {
        let digests = self.states(&merge.whole)?;
        for (key, item) in &merge.whole {
            let (mut item, known) = (item.clone(), state.items.get(key));
            item.clock = known.map(|k| k.clock.clone()).unwrap_or_default();
            if known.and_then(|k| k.digest.as_ref()) != digests.get(key).and_then(|d| d.digest.as_ref()) {
                item.clock.advance(config.device);
            }
            let part = if merge.before.contains_key(key) { &mut merge.after } else { &mut merge.held };
            part.insert(key.clone(), item);
        }
        for (key, known) in state.items.iter().filter(|(key, _)| !merge.whole.contains_key(*key)) {
            let mut known = known.clone();
            if known.digest.is_some() {
                if !self.is_removed(key, config)? {
                    merge.carried.insert(key.clone(), known);
                    continue;
                }
                known.digest = None;
                known.clock.advance(config.device);
            }
            if known.held {
                merge.carried.insert(key.clone(), known);
            } else {
                merge.after.insert(key.clone(), Item { value: None, local: None, clock: known.clock });
            }
        }
        Ok(())
    }

    /// Distinguishes a missing item from one excluded by a narrower scope.
    fn is_removed(&self, key: &str, config: &Config) -> Result<bool> {
        let excluded = (key.starts_with("key/") && (!config.scope.keys || self.has_key_login(key)?))
            || (!config.scope.settings && (key.starts_with("setting/") || key.ends_with("proxy")));
        Ok(!excluded)
    }

    /// A key file missing on this computer is still needed by its profile.
    fn has_key_login(&self, key: &str) -> Result<bool> {
        let id = key.trim_start_matches("key/");
        Ok(self
            .store
            .profiles()?
            .iter()
            .any(|p| p.id.to_string() == id && matches!(p.auth, crate::model::Auth::Key { .. })))
    }

    /// Versions remembered until the next exchange.
    fn known(&self, merge: &Merge) -> Result<BTreeMap<String, Known>> {
        let mut known = merge.carried.clone();
        known.extend(self.states(&merge.held)?.into_iter().map(|(key, k)| (key, Known { held: true, ..k })));
        known.extend(self.states(&merge.after)?);
        Ok(known)
    }

    fn states(&self, items: &Items) -> Result<BTreeMap<String, Known>> {
        let key = self.vault.get(DIGEST_KEY)?.ok_or_else(|| Error::invalid(msg!("sync.off")))?;
        items
            .iter()
            .map(|(name, item)| {
                let digest = item
                    .value
                    .as_ref()
                    .map(|v| {
                        let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes())
                            .map_err(|_| Error::Integrity(msg!("sync.damaged")))?;
                        mac.update(&serde_json::to_vec(&sites::normal(name, v))?);
                        Ok::<_, Error>(hex::encode(mac.finalize().into_bytes()))
                    })
                    .transpose()?;
                Ok((name.clone(), Known { digest, clock: item.clock.clone(), held: false }))
            })
            .collect()
    }

    // Copies

    /// Saves everything in a single file protected with its own password.
    pub fn export(&mut self, file: &Path, scope: &Scope, password: &str) -> Result<usize> {
        self.vault.refresh()?;
        let items = sites::collect(self.store, self.vault, scope)?;
        let count = items.keys().filter(|k| k.starts_with("profile/")).count();
        let content = Content { device: Uuid::nil(), name: computer(), created: Utc::now(), items };
        envelope::write(file, &content, password)?;
        Ok(count)
    }

    /// Compares a copy with this computer. Items missing in the copy stay
    /// unless `exact` asks for the same state as in the copy.
    pub fn open_copy(&mut self, file: &Path, password: &str, exact: bool) -> Result<Merge> {
        let mut content = envelope::decode(&envelope::read(file)?, password)?;
        self.vault.refresh()?;
        let scope = Scope { keys: true, settings: true, folders: Vec::new() };
        let before = sites::collect(self.store, self.vault, &scope)?;
        let mut after = before.clone();
        if exact {
            let kept = |key: &str| key.starts_with("setting/") || key.starts_with("key/") || key.ends_with("proxy");
            for (_, item) in after.iter_mut().filter(|(key, _)| !kept(key)) {
                item.value = None;
            }
        }
        let mut skipped = Vec::new();
        let unusable = sites::restrict(&mut content.items, &scope);
        if unusable > 0 {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            skipped.push((name, msg!("sync.items_unusable", count = unusable)));
        }
        after.extend(content.items.into_iter().filter(|(_, i)| i.value.is_some()));
        let mut conflicts = Vec::new();
        self.guard_hosts(&before, &mut after, &mut conflicts);
        let changes = describe(&before, &after);
        Ok(Merge {
            whole: before.clone(),
            before,
            after,
            held: Items::new(),
            carried: BTreeMap::new(),
            seen: BTreeMap::new(),
            changes,
            conflicts,
            skipped,
            outgoing: false,
            _lock: None,
        })
    }

    /// Loads an opened copy. Synchronization later treats it as own changes.
    pub fn load_copy(&mut self, merge: Merge, password: &str) -> Result<()> {
        let _lock = self.lock()?;
        let scope = Scope { keys: true, settings: true, folders: Vec::new() };
        self.keep_copy(password)?;
        self.write(&merge, &scope, &BTreeMap::new())
    }

    /// Automatic copies in the data directory, the newest first.
    pub fn copies(data: &DataDir) -> Result<Vec<PathBuf>> {
        let mut list = match files(&copies_dir(data)) {
            Err(Error::NotFound(_)) => Vec::new(),
            other => other?,
        };
        list.sort_unstable_by(|a, b| b.cmp(a));
        Ok(list)
    }

    pub fn copies_config(store: &Store) -> Result<Copies> {
        Ok(store.setting(COPIES)?.unwrap_or_default())
    }

    /// Changes automatic copies. The password is needed when none is known.
    pub fn set_copies(&mut self, copies: Copies, password: Option<&str>) -> Result<()> {
        if copies.enabled && !self.has_password() {
            let password = password.unwrap_or_default();
            check_password(password)?;
            self.remember(password)?;
        }
        if !copies.enabled && Self::config(self.store)?.is_none() {
            self.vault.change(&[], &[PASSWORD.into(), DIGEST_KEY.into()])?;
        }
        self.store.set_setting(COPIES, &copies)
    }

    /// Whether a password of copies is already known.
    pub fn has_password(&self) -> bool {
        self.vault.contains(PASSWORD)
    }

    /// Saves a copy when something changed since the last one.
    pub fn copy_changes(&mut self) -> Result<bool> {
        if !Self::copies_config(self.store)?.enabled || self.vault.is_locked() {
            return Ok(false);
        }
        self.vault.refresh()?;
        let Some(password) = self.vault.get(PASSWORD)? else { return Ok(false) };
        let scope = Scope { keys: false, settings: true, folders: Vec::new() };
        let items = sites::collect(self.store, self.vault, &scope)?;
        let now: BTreeMap<_, _> = self.states(&items)?.into_iter().map(|(key, k)| (key, k.digest)).collect();
        if self.store.setting(COPIED)?.as_ref() == Some(&now) {
            return Ok(false);
        }
        self.keep_copy(&password)?;
        self.store.set_setting(COPIED, &now)?;
        Ok(true)
    }

    fn keep_copy(&mut self, password: &str) -> Result<()> {
        let dir = copies_dir(self.data);
        std::fs::create_dir_all(&dir)?;
        let name = format!("{}.{EXTENSION}", Utc::now().format("%Y%m%d-%H%M%S%3f"));
        self.export(&dir.join(name), &Scope { keys: false, settings: true, folders: Vec::new() }, password)?;
        for old in Self::copies(self.data)?.iter().skip(Self::copies_config(self.store)?.kept.max(1)) {
            std::fs::remove_file(old)?;
        }
        Ok(())
    }
}

/// The same kinds of data from every folder.
fn everywhere(scope: &Scope) -> Scope {
    Scope { folders: Vec::new(), ..scope.clone() }
}

/// Decides about received items that this computer does not exchange itself.
///
/// A version that includes the one from here replaces it, for example when a
/// server was moved to a chosen folder. Any other one is left out, because the
/// item was changed or removed here on purpose.
fn admit(merge: &mut Merge, theirs: &mut Items) {
    theirs.retain(|key, other| {
        if let Some(own) = merge.held.get(key) {
            let newer = own.clock.compare(&other.clock) == Some(Ordering::Less);
            // Removals stay private too, and identities of servers need consent.
            if !newer || other.value.is_none() || key.starts_with("host/") {
                return false;
            }
            if let Some(own) = merge.held.remove(key) {
                merge.before.insert(key.clone(), own.clone());
                merge.after.insert(key.clone(), own);
            }
        } else if let Some(known) = merge.carried.get(key) {
            if known.clock.compare(&other.clock) != Some(Ordering::Less) {
                return false;
            }
            merge.carried.remove(key);
        }
        true
    });
}

/// Keeps every profile that a project or another profile needs.
///
/// The missing profile comes from this computer or from the read files. When it
/// is nowhere to be found, the item that needs it keeps its own version, which
/// is reported. Returns whether that happened.
fn keep_references(merge: &mut Merge, own: &Items, offered: &Items, device: Uuid) -> bool {
    let mut reverted = false;
    loop {
        let exists = |id: &str| {
            let key = format!("profile/{id}");
            [&merge.after, &merge.held].iter().any(|items| items.get(&key).is_some_and(|i| i.value.is_some()))
        };
        let needed = merge.held.iter().chain(&merge.after).flat_map(|(key, item)| {
            sites::references(key, item).into_iter().filter(|id| !exists(id)).map(|id| (key.clone(), id))
        });
        let Some((user, id)) = needed.collect::<Vec<_>>().into_iter().next() else { return reverted };
        let keys = [format!("profile/{id}"), format!("secret/profile/{id}")];
        let source = [own, offered].into_iter().find(|items| items.get(&keys[0]).is_some_and(|i| i.value.is_some()));
        if let Some(source) = source {
            for key in keys {
                let Some(old) = source.get(&key).filter(|i| i.value.is_some()) else { continue };
                let item = merge.after.entry(key).or_default();
                if item.value.is_none() {
                    (item.value, item.local) = (old.value.clone(), old.local.clone());
                    item.clock.join(&old.clock);
                    item.clock.advance(device);
                }
            }
            merge.outgoing = true;
            continue;
        }
        let Some(item) = merge.after.remove(&user) else { return reverted };
        reverted = true;
        merge.skipped.push((sites::title(&user, &item, &merge.after), msg!("sync.server_missing")));
        if let Some(old) = own.get(&user).filter(|o| o.value != item.value) {
            merge.after.insert(user, old.clone());
        }
    }
}

/// Identifies both versions of an item, so that a decision made about them is
/// not used for other ones.
pub fn fingerprint(conflict: &Conflict) -> Result<String> {
    Ok(digest(&serde_json::to_vec(&(&conflict.key, &conflict.mine, &conflict.theirs))?))
}

fn digest(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn values(items: &Items) -> BTreeMap<&String, &Option<serde_json::Value>> {
    items.iter().map(|(k, i)| (k, &i.value)).collect()
}

fn own_file(device: Uuid) -> String {
    format!("{PREFIX}{device}.{EXTENSION}")
}

fn copies_dir(data: &DataDir) -> PathBuf {
    data.root().join("site-copies")
}

/// Name of this computer.
pub fn computer() -> String {
    std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_else(|_| "Plikret".into())
}

/// Files of the site manager in a directory, in a stable order.
fn files(dir: &Path) -> Result<Vec<PathBuf>> {
    let list = std::fs::read_dir(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(msg!("sync.directory", path = dir.display())),
        _ => e.into(),
    })?;
    let mut found = Vec::new();
    for entry in list {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == EXTENSION) {
            found.push(path);
        }
    }
    found.sort_unstable();
    Ok(found)
}

/// Files written by computers that exchange changes, without other copies
/// that may lie in the same directory.
fn shared_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut list = files(dir)?;
    list.retain(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(PREFIX)));
    Ok(list)
}

#[cfg(test)]
mod tests;
