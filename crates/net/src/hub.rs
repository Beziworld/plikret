//! Shared connections to servers.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use plikret_core::model::{Auth, Entry, Profile, Protocol};
use plikret_core::store::Store;
use plikret_core::vault::Vault;
use plikret_core::{Error, Result, msg, t};
use russh::client::Msg;
use russh::{Channel, ChannelMsg};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::backend::{Backend, Capabilities, Context, Credentials, Operator, Part, Question, Sink, Source};
use crate::ftp::Ftp;
use crate::limit::Limiter;
use crate::local::Local;
use crate::proxy::Network;
use crate::s3::S3;
use crate::sftp::Sftp;
use crate::webdav::WebDav;

pub const DEFAULT_PER_HOST: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// Directory of a profile, or of the local disk.
pub(crate) type Folder = (Option<Uuid>, String);

/// How long an existing directory is assumed to stay in place.
const FOLDER_MEMORY: Duration = Duration::from_secs(60);

/// Load of a connection that serves one large file.
pub const FULL_LOAD: u32 = 8;
/// Files below this size may share a connection.
const SMALL: u64 = 1024 * 1024;

/// Part of a connection taken by a transfer.
///
/// SFTP and S3 answer many requests at once. Small files spend most of their
/// time waiting for answers, so several of them share one connection.
pub fn weigh(protocol: Protocol, size: u64) -> u32 {
    if matches!(protocol, Protocol::Sftp | Protocol::S3) && size < SMALL { 1 } else { FULL_LOAD }
}

struct Connection {
    id: Uuid,
    backend: Arc<dyn Backend>,
    profile: Profile,
    /// Connections for browsing are not used by transfers.
    browsing: bool,
    load: u32,
    since: Instant,
}

/// Opens connections, reuses them and keeps limits of servers.
pub struct Hub {
    pub store: Arc<Store>,
    pub vault: Arc<Mutex<Vault>>,
    operator: Arc<dyn Operator>,
    connections: Mutex<Vec<Connection>>,
    /// Serialises connecting, so waiting transfers can share the result and a
    /// wrong password is not sent many times.
    gates: Mutex<HashMap<Uuid, Arc<tokio::sync::Mutex<()>>>>,
    slots: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Secrets typed by the user, kept only until the vault is locked.
    typed: Mutex<HashMap<Uuid, Zeroizing<String>>>,
    limits: Mutex<HashMap<Uuid, Arc<Limiter>>>,
    folders: Mutex<HashMap<Folder, Instant>>,
    pub limit: Limiter,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Longest time an unused connection stays open.
fn patience(protocol: Protocol) -> Duration {
    match protocol {
        // Keep-alive messages detect a broken SSH connection.
        Protocol::Sftp => Duration::from_secs(300),
        Protocol::WebDav | Protocol::S3 => Duration::from_secs(900),
        // FTP servers close idle sessions without a reliable notice.
        Protocol::Ftp | Protocol::Ftps | Protocol::FtpsImplicit => Duration::from_secs(30),
    }
}

fn host_key(profile: &Profile) -> String {
    format!("{}:{}", profile.host.to_lowercase(), profile.port)
}

impl Hub {
    pub fn new(store: Arc<Store>, vault: Arc<Mutex<Vault>>, operator: Arc<dyn Operator>) -> Self {
        Self {
            store,
            vault,
            operator,
            connections: Mutex::default(),
            gates: Mutex::default(),
            slots: Mutex::default(),
            typed: Mutex::default(),
            limits: Mutex::default(),
            folders: Mutex::default(),
            limit: Limiter::default(),
        }
    }

    /// Closes unused connections of one profile.
    pub fn close(&self, profile: Uuid) {
        lock(&self.connections).retain(|c| c.load > 0 || c.profile.id != profile);
    }

    /// Closes unused connections and forgets typed secrets.
    pub fn disconnect(&self) {
        lock(&self.connections).retain(|c| c.load > 0);
        lock(&self.typed).clear();
    }

    /// Limit of data sent to a profile.
    pub fn limiter(&self, profile: &Profile) -> Arc<Limiter> {
        let limiter = lock(&self.limits).entry(profile.id).or_default().clone();
        limiter.set_kib(profile.limit_kib);
        limiter
    }

    pub(crate) fn knows_folder(&self, folder: &Folder) -> bool {
        lock(&self.folders).get(folder).is_some_and(|t| t.elapsed() < FOLDER_MEMORY)
    }

    pub(crate) fn remember_folder(&self, folder: Folder) {
        let mut folders = lock(&self.folders);
        if folders.len() > 10_000 {
            folders.clear();
        }
        folders.insert(folder, Instant::now());
    }

    fn slot(&self, profile: &Profile) -> (String, Arc<Semaphore>) {
        let key = host_key(profile);
        let size = profile.max_connections.map_or(DEFAULT_PER_HOST, |n| usize::from(n.max(1)));
        let slot = lock(&self.slots)
            .entry(format!("{key}#{size}"))
            .or_insert_with(|| Arc::new(Semaphore::new(size * FULL_LOAD as usize)))
            .clone();
        (format!("{key}#{size}"), slot)
    }

    /// Opens a connection outside the transfer limit, for browsing and
    /// planning. `None` means the local disk.
    pub async fn open(&self, profile: Option<Uuid>, access: Access) -> Result<Lease<'_>> {
        let profile = profile.map(|id| self.store.profile(id)).transpose()?;
        self.lease(profile, access, None, FULL_LOAD).await
    }

    /// Checks a profile that may not be saved yet.
    pub async fn open_profile(&self, profile: &Profile, access: Access) -> Result<Lease<'_>> {
        self.lease(Some(profile.clone()), access, None, FULL_LOAD).await
    }

    /// Connections for both ends of one transfer of `size` bytes.
    ///
    /// All places are reserved in one order, so transfers in opposite
    /// directions never wait for each other forever.
    pub async fn pair(&self, source: Option<Uuid>, target: Option<Uuid>, size: u64) -> Result<(Lease<'_>, Lease<'_>)> {
        let load = |id: Option<Uuid>| id.map(|id| self.store.profile(id)).transpose();
        let (source, target) = (load(source)?, load(target)?);
        if let Some(target) = &target {
            target.ensure_writable()?;
        }
        let mut needed: BTreeMap<String, (Arc<Semaphore>, u32)> = BTreeMap::new();
        for profile in [&source, &target].into_iter().flatten() {
            let (key, slot) = self.slot(profile);
            needed.entry(key).or_insert((slot, 0)).1 += weigh(profile.protocol, size);
        }
        let mut permits = HashMap::new();
        for (key, (slot, count)) in needed {
            if count > FULL_LOAD && [&source, &target].into_iter().flatten().any(|p| p.max_connections == Some(1)) {
                return Err(Error::invalid(msg!("hub.two_connections")));
            }
            let permit = slot.acquire_many_owned(count).await.map_err(|_| Error::Cancelled)?;
            permits.insert(key, permit);
        }
        let mut take = |profile: &Option<Profile>| {
            let profile = profile.as_ref()?;
            permits.get_mut(&self.slot(profile).0).and_then(|p| p.split(weigh(profile.protocol, size) as usize))
        };
        let (a, b) = (take(&source), take(&target));
        let weight = |p: &Option<Profile>| p.as_ref().map_or(0, |p| weigh(p.protocol, size));
        let (x, y) = (weight(&source), weight(&target));
        let (a, b) = tokio::join!(self.lease(source, Access::Read, a, x), self.lease(target, Access::Write, b, y));
        Ok((a?, b?))
    }

    /// Prevents the server from closing unused connections for browsing.
    pub async fn keep_alive(&self, profiles: &[Profile]) {
        let idle: Vec<Profile> = lock(&self.connections)
            .iter()
            .filter(|c| c.browsing && c.load == 0 && profiles.contains(&c.profile))
            .map(|c| c.profile.clone())
            .collect();
        let work = idle.into_iter().map(|profile| async move {
            // Others wait for this connection instead of opening another one.
            let gate = lock(&self.gates).entry(profile.id).or_default().clone();
            let Ok(_open) = gate.try_lock() else { return };
            if let Some((id, backend)) = self.reuse(&profile, true, FULL_LOAD) {
                let taken = Some((id, FULL_LOAD));
                // Returning the lease also notes the time of the last use.
                let lease =
                    Lease { hub: self, backend, taken, profile: Some(profile), access: Access::Read, _permit: None };
                let _ = lease.backend.keep_alive().await;
            }
        });
        futures::future::join_all(work).await;
    }

    /// Takes a place on an open connection.
    fn reuse(&self, profile: &Profile, browsing: bool, load: u32) -> Option<(Uuid, Arc<dyn Backend>)> {
        let mut list = lock(&self.connections);
        list.retain(|c| c.load > 0 || (c.backend.is_alive() && c.since.elapsed() < patience(c.profile.protocol)));
        let limit = profile.max_connections.map_or(DEFAULT_PER_HOST, |n| usize::from(n.max(1)));
        let fits = |c: &&mut Connection| c.browsing == browsing && c.backend.is_alive() && c.profile == *profile;
        let count = list.iter_mut().filter(fits).count();
        let shared = matches!(profile.protocol, Protocol::Sftp | Protocol::S3);
        let best =
            list.iter_mut().filter(fits).min_by_key(|c| (c.load + load > FULL_LOAD, std::cmp::Reverse(c.load)))?;
        // Beyond the limit of connections a busy one is shared as well.
        if best.load + load > FULL_LOAD && !(shared && (browsing || count >= limit)) {
            return None;
        }
        best.load += load;
        Some((best.id, best.backend.clone()))
    }

    async fn lease(
        &self,
        profile: Option<Profile>,
        access: Access,
        permit: Option<OwnedSemaphorePermit>,
        load: u32,
    ) -> Result<Lease<'_>> {
        let Some(profile) = profile else {
            return Ok(Lease {
                hub: self,
                backend: Arc::new(Local),
                taken: None,
                profile: None,
                access,
                _permit: None,
            });
        };
        if access == Access::Write {
            profile.ensure_writable()?;
        }
        let browsing = permit.is_none();
        let found = match self.reuse(&profile, browsing, load) {
            Some(found) => found,
            None => {
                let gate = lock(&self.gates).entry(profile.id).or_default().clone();
                let _open = gate.lock().await;
                match self.reuse(&profile, browsing, load) {
                    Some(found) => found,
                    None => {
                        let backend: Arc<dyn Backend> = Arc::from(self.connect(&profile).await?);
                        let id = Uuid::new_v4();
                        let (backend_copy, profile) = (backend.clone(), profile.clone());
                        let since = Instant::now();
                        lock(&self.connections).push(Connection {
                            id,
                            backend: backend_copy,
                            profile,
                            browsing,
                            load,
                            since,
                        });
                        (id, backend)
                    }
                }
            }
        };
        let (id, backend) = found;
        Ok(Lease { hub: self, backend, taken: Some((id, load)), profile: Some(profile), access, _permit: permit })
    }

    async fn ask(&self, profile: &Profile, text: String) -> Result<Zeroizing<String>> {
        let question = Question { text, visible: false };
        let answer = self.operator.ask(profile, &profile.name, vec![question]).await;
        answer.and_then(|mut a| a.pop()).ok_or_else(|| Error::Consent(msg!("hub.no_password", name = profile.name)))
    }

    /// Returns the secret and whether it was typed for this attempt.
    async fn secret(&self, profile: &Profile) -> Result<(Credentials, bool)> {
        let found = |password| Ok((Credentials { password: Some(password) }, false));
        if let Some(password) = lock(&self.typed).get(&profile.id).cloned() {
            return found(password);
        }
        let stored = match profile.auth {
            Auth::Anonymous | Auth::Agent => return Ok((Credentials::default(), false)),
            Auth::Ask => None,
            _ => {
                let mut vault = lock(&self.vault);
                // The password may have been changed by another program.
                vault.refresh()?;
                let id = profile.secret_id();
                if vault.is_locked() && vault.contains(&id) {
                    return Err(Error::VaultLocked);
                }
                if vault.is_locked() { None } else { vault.get(&id)? }
            }
        };
        match (stored, &profile.auth) {
            (Some(password), _) => found(password),
            (None, Auth::Password | Auth::Ask) => {
                Ok((Credentials { password: Some(self.ask(profile, t!("hub.password")).await?) }, true))
            }
            (None, _) => Ok((Credentials::default(), false)),
        }
    }

    async fn connect(&self, profile: &Profile) -> Result<Box<dyn Backend>> {
        profile.validate()?;
        let network = Network::load(&self.store, &lock(&self.vault))?;
        let context = Context { trust: self.store.clone(), operator: self.operator.clone(), network };
        let jump = profile.jump.map(|id| self.store.profile(id)).transpose()?;
        let jump_secret = match &jump {
            Some(j) => self.secret(j).await?.0,
            None => Credentials::default(),
        };
        let (mut secret, mut typed) = self.secret(profile).await?;
        loop {
            let jump = jump.as_ref().map(|j| (j, &jump_secret));
            let result: Result<Box<dyn Backend>> = match profile.protocol {
                Protocol::Sftp => Sftp::connect(profile, &secret, jump, &context).await.map(|b| Box::new(b) as _),
                Protocol::Ftp | Protocol::Ftps | Protocol::FtpsImplicit => {
                    Ftp::connect(profile, &secret, &context).await.map(|b| Box::new(b) as _)
                }
                Protocol::WebDav => WebDav::connect(profile, &secret, &context).await.map(|b| Box::new(b) as _),
                Protocol::S3 => S3::connect(profile, &secret, &context).await.map(|b| Box::new(b) as _),
            };
            match result {
                Ok(backend) => {
                    if let Some(password) = secret.password.filter(|_| typed) {
                        lock(&self.typed).insert(profile.id, password);
                    }
                    return Ok(backend);
                }
                // An encrypted key without a remembered passphrase.
                Err(Error::Auth(_))
                    if matches!(profile.auth, Auth::Key { .. }) && secret.password.is_none() && encrypted(profile) =>
                {
                    secret.password = Some(self.ask(profile, t!("hub.key_password")).await?);
                    typed = true;
                }
                Err(e) => {
                    if matches!(e, Error::Auth(_)) {
                        lock(&self.typed).remove(&profile.id);
                    }
                    return Err(e);
                }
            }
        }
    }
}

fn encrypted(profile: &Profile) -> bool {
    let Auth::Key { path } = &profile.auth else { return false };
    matches!(russh::keys::load_secret_key(path, None), Err(russh::keys::Error::KeyIsEncrypted))
}

/// Borrowed connection. A lease for reading refuses every change.
pub struct Lease<'a> {
    hub: &'a Hub,
    backend: Arc<dyn Backend>,
    taken: Option<(Uuid, u32)>,
    pub profile: Option<Profile>,
    access: Access,
    _permit: Option<OwnedSemaphorePermit>,
}

impl Lease<'_> {
    /// Connection that outlives the lease. It must have been leased for writing.
    pub(crate) fn share(&self) -> Arc<dyn Backend> {
        self.backend.clone()
    }

    fn change(&self) -> Result<&dyn Backend> {
        if self.access == Access::Read {
            return Err(Error::Protected(msg!("hub.read_only")));
        }
        Ok(self.backend.as_ref())
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let Some((id, load)) = self.taken else { return };
        let mut list = lock(&self.hub.connections);
        if let Some(position) = list.iter().position(|c| c.id == id) {
            let c = &mut list[position];
            c.load -= load;
            c.since = Instant::now();
            if c.load == 0 && !c.backend.is_alive() {
                list.swap_remove(position);
            }
        }
    }
}

#[async_trait]
impl Backend for Lease<'_> {
    fn capabilities(&self) -> Capabilities {
        self.backend.capabilities()
    }
    async fn home(&self) -> Result<String> {
        self.backend.home().await
    }
    async fn begin_parts(&self, path: &str, size: u64) -> Result<Option<String>> {
        self.change()?.begin_parts(path, size).await
    }
    async fn parts(&self, path: &str, upload: &str, size: u64) -> Result<Vec<Part>> {
        self.backend.parts(path, upload, size).await
    }
    async fn write_parts(&self, path: &str, upload: &str, done: Vec<Part>, size: u64) -> Result<Box<dyn Sink>> {
        self.change()?.write_parts(path, upload, done, size).await
    }
    async fn abort_parts(&self, path: &str, upload: &str) -> Result<()> {
        self.change()?.abort_parts(path, upload).await
    }
    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        self.backend.list(path).await
    }
    async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        self.backend.stat(path).await
    }
    async fn read(&self, path: &str, offset: u64) -> Result<Box<dyn Source>> {
        self.backend.read(path, offset).await
    }
    async fn write(&self, path: &str, offset: u64, size: u64) -> Result<Box<dyn Sink>> {
        self.change()?.write(path, offset, size).await
    }
    async fn read_text(&self, path: &str) -> Result<Box<dyn Source>> {
        self.backend.read_text(path).await
    }
    async fn write_text(&self, path: &str, size: u64) -> Result<Box<dyn Sink>> {
        self.change()?.write_text(path, size).await
    }
    async fn mkdir(&self, path: &str) -> Result<()> {
        self.change()?.mkdir(path).await
    }
    async fn remove_file(&self, path: &str) -> Result<()> {
        self.change()?.remove_file(path).await
    }
    async fn remove_dir(&self, path: &str) -> Result<()> {
        self.change()?.remove_dir(path).await
    }
    async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        self.change()?.rename(from, to, replace).await
    }
    async fn set_mode(&self, path: &str, mode: u32) -> Result<()> {
        self.change()?.set_mode(path, mode).await
    }
    async fn set_modified(&self, path: &str, time: DateTime<Utc>) -> Result<()> {
        self.change()?.set_modified(path, time).await
    }
    async fn sha256(&self, path: &str) -> Result<Option<String>> {
        self.backend.sha256(path).await
    }
    async fn copy(&self, from: &str, to: &str) -> Result<bool> {
        self.change()?.copy(from, to).await
    }
    async fn presign(&self, path: &str, valid: Duration) -> Result<String> {
        self.backend.presign(path, valid).await
    }
    async fn exec(&self, command: &str) -> Result<(Channel<Msg>, Vec<ChannelMsg>)> {
        self.change()?.exec(command).await
    }
    async fn forward(&self, host: &str, port: u16) -> Result<Channel<Msg>> {
        self.change()?.forward(host, port).await
    }
    async fn examine(&self, command: &str) -> Result<(Channel<Msg>, Vec<ChannelMsg>)> {
        self.backend.examine(command).await
    }
    fn is_alive(&self) -> bool {
        self.backend.is_alive()
    }
}
