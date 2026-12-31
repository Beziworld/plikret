//! Data of the program opened for a single command.

use std::fs::{File, TryLockError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use plikret_core::flow;
use plikret_core::location::DataDir;
use plikret_core::model::{Location, Profile, TransferState};
use plikret_core::store::{Store, TrustedHost};
use plikret_core::vault::Vault;
use plikret_core::{Error, Result, msg, path as paths};
use plikret_net::hub::{Access, Hub};
use plikret_net::queue::Queue;
use plikret_net::{Backend, local};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::console::Console;

pub struct Session {
    pub data: DataDir,
    pub store: Arc<Store>,
    pub hub: Arc<Hub>,
    pub console: Console,
    pub cancel: CancellationToken,
}

/// A queue that belongs to this process as long as the value exists.
pub struct OwnQueue {
    pub queue: Arc<Queue>,
    _lock: File,
}

impl Session {
    pub fn new(data: DataDir, store: Arc<Store>, console: Console) -> Result<Self> {
        let vault = Arc::new(Mutex::new(Vault::open(&data.vault())?));
        let hub = Arc::new(Hub::new(store.clone(), vault, Arc::new(console)));
        Ok(Self { data, store, hub, console, cancel: CancellationToken::new() })
    }

    pub fn vault(&self) -> MutexGuard<'_, Vault> {
        self.hub.vault.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Unlocks the vault when the master password is needed.
    pub fn unlock(&self) -> Result<()> {
        let mut vault = self.vault();
        if !vault.is_locked() {
            return Ok(());
        }
        if !self.console.interactive {
            return Err(Error::VaultLocked);
        }
        vault.unlock(&self.console.password(&msg!("cli.master_password"))?)
    }

    /// Confirms the identity of the server and the ability to log in.
    ///
    /// A changed identity is never accepted by a question alone.
    pub async fn connect(&self, profile: &Profile) -> Result<()> {
        let chain = [profile.jump.map(|j| self.store.profile(j)).transpose()?, Some(profile.clone())];
        if chain.iter().flatten().any(|p| self.vault().contains(&p.secret_id())) {
            self.unlock()?;
        }
        // A jump host and the server behind it have separate identities.
        for _ in 0..3 {
            match self.hub.open_profile(profile, Access::Read).await {
                Err(Error::UnknownHost { host, fingerprint, key }) if self.console.interactive => {
                    self.console.confirm(&msg!("cli.trust_question", host, fingerprint))?;
                    self.store.trust_host(&TrustedHost { host, key, fingerprint })?;
                }
                other => return other.map(|_| ()),
            }
        }
        self.hub.open_profile(profile, Access::Read).await.map(|_| ())
    }

    /// Interprets `site:path`, or a path on this computer.
    ///
    /// A single letter before the colon is a Windows drive.
    pub async fn place(&self, text: &str) -> Result<(Location, Option<Profile>)> {
        let site = text.split_once(':').filter(|(site, _)| site.chars().count() > 1 || !cfg!(windows));
        let Some((site, path)) = site else {
            let path = std::path::absolute(text)?;
            return Ok((Location { profile: None, path: local::from_native(&path) }, None));
        };
        let profile = self.store.find_profile(site)?;
        self.connect(&profile).await?;
        let path = if path.starts_with('/') {
            paths::normalize(path)?
        } else {
            let root = if profile.remote_root.is_empty() {
                self.hub.open_profile(&profile, Access::Read).await?.home().await?
            } else {
                profile.remote_root.clone()
            };
            paths::join(&root, path)?
        };
        Ok((Location { profile: Some(profile.id), path }, Some(profile)))
    }

    /// Opens the queue used for a pair of directories.
    ///
    /// The same command run again finds its interrupted transfers there, while
    /// two commands cannot write to the same place at once.
    pub fn queue(&self, source: &Location, target: &Location) -> Result<OwnQueue> {
        let digest = Sha256::digest(serde_json::to_vec(&(source, target))?);
        self.queue_named(&format!("cli-{}", hex::encode(&digest[..12])))
    }

    pub fn queue_named(&self, owner: &str) -> Result<OwnQueue> {
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.data.work().join(format!("{owner}.lock")))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::Conflict(msg!("cli.busy"))),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
        // Consent covered the previous run, so nothing may start on its own.
        let mut left = self.store.recover_transfers(owner)?;
        left.retain(|t| t.state == TransferState::Queued);
        for t in &mut left {
            t.state = TransferState::Paused;
        }
        self.store.save_transfers(owner, &left)?;
        let queue = Queue::start(self.hub.clone(), owner, || {})?;
        queue.set_retry(self.store.setting(flow::RETRY)?.unwrap_or_default());
        let hours = self.store.setting(flow::HOURS)?.unwrap_or_default();
        self.hub.limit.set_hours(self.store.setting(flow::LIMIT)?.unwrap_or(0), hours);
        queue.clear_finished()?;
        Ok(OwnQueue { queue, _lock: lock })
    }
}
