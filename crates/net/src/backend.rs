//! Interface shared by all storage protocols.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use plikret_core::model::{Entry, Profile};
use plikret_core::{Error, Result, msg};
use russh::Channel;
use russh::client::Msg;
use zeroize::Zeroizing;

use crate::proxy::Network;
use crate::shell;

/// Limit for operations that do not carry file content.
pub const TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// Interrupted uploads can continue at an offset.
    pub resume_upload: bool,
    /// A completed upload replaces the object atomically without a part file.
    pub atomic_upload: bool,
    pub modes: bool,
    pub set_modified: bool,
    /// Copies within the server do not pass through this computer.
    pub server_copy: bool,
    /// The server can compute a content digest.
    pub checksum: bool,
    /// Line endings can be converted during a transfer.
    pub text: bool,
}

/// Sequential reader of remote content.
#[async_trait]
pub trait Source: Send {
    /// Returns the next chunk, or `None` after the complete content was read.
    async fn next(&mut self) -> Result<Option<Bytes>>;
}

/// Sequential writer of remote content.
#[async_trait]
pub trait Sink: Send {
    async fn write(&mut self, data: Bytes) -> Result<()>;

    /// Completes the write. Returns `true` when the server itself verified the
    /// content against a digest computed on this computer.
    async fn finish(self: Box<Self>) -> Result<bool>;
}

/// One connection to a storage. Paths are absolute and use `/`.
#[async_trait]
pub trait Backend: Send + Sync {
    fn capabilities(&self) -> Capabilities;

    /// Initial directory of the account.
    async fn home(&self) -> Result<String> {
        Ok("/".into())
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>>;

    /// Describes the entry itself without following symbolic links.
    async fn stat(&self, path: &str) -> Result<Option<Entry>>;

    async fn read(&self, path: &str, offset: u64) -> Result<Box<dyn Source>>;

    /// Opens a file for writing at `offset`; zero replaces existing content.
    async fn write(&self, path: &str, offset: u64, size: u64) -> Result<Box<dyn Sink>>;

    /// Reads a text file with line endings of this computer.
    async fn read_text(&self, path: &str) -> Result<Box<dyn Source>> {
        self.read(path, 0).await
    }

    /// Writes a text file, leaving its line endings to the server.
    async fn write_text(&self, path: &str, size: u64) -> Result<Box<dyn Sink>> {
        self.write(path, 0, size).await
    }

    async fn mkdir(&self, path: &str) -> Result<()>;
    async fn remove_file(&self, path: &str) -> Result<()>;

    /// Removes an empty directory.
    async fn remove_dir(&self, path: &str) -> Result<()>;

    /// Moves an entry. Without `replace` an existing target is an error.
    async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()>;

    async fn set_mode(&self, _path: &str, _mode: u32) -> Result<()> {
        Err(Error::Unsupported(msg!("feature.modes")))
    }

    async fn set_modified(&self, _path: &str, _time: DateTime<Utc>) -> Result<()> {
        Err(Error::Unsupported(msg!("feature.modified")))
    }

    /// SHA-256 computed by the server, when it can do so.
    async fn sha256(&self, _path: &str) -> Result<Option<String>> {
        Ok(None)
    }

    /// Copies a file within the server; `false` means it is not supported.
    async fn copy(&self, _from: &str, _to: &str) -> Result<bool> {
        Ok(false)
    }

    /// Temporary public link to a single file.
    async fn presign(&self, _path: &str, _valid: Duration) -> Result<String> {
        Err(Error::Unsupported(msg!("feature.link")))
    }

    /// Opens a terminal with a shell, together with its first output.
    async fn shell(&self, _size: shell::Size) -> Result<(Channel<Msg>, Vec<Bytes>)> {
        Err(Error::Unsupported(msg!("feature.shell")))
    }

    /// Tells the server that the connection is still needed.
    async fn keep_alive(&self) -> Result<()> {
        Ok(())
    }

    /// Whether the connection can serve another operation.
    fn is_alive(&self) -> bool {
        true
    }
}

/// Secrets used for a single connection attempt.
#[derive(Clone, Default)]
pub struct Credentials {
    /// Account password, or the passphrase of a private key.
    pub password: Option<Zeroizing<String>>,
}

#[derive(Clone, Debug)]
pub struct Question {
    pub text: String,
    /// Whether the answer may be visible while typing.
    pub visible: bool,
}

/// Human able to answer questions of the server, for example a one-time code.
#[async_trait]
pub trait Operator: Send + Sync {
    /// Returns `None` when nobody can answer.
    async fn ask(&self, profile: &Profile, title: &str, questions: Vec<Question>) -> Option<Vec<Zeroizing<String>>>;
}

/// Operator for unattended work.
pub struct Nobody;

#[async_trait]
impl Operator for Nobody {
    async fn ask(&self, _: &Profile, _: &str, _: Vec<Question>) -> Option<Vec<Zeroizing<String>>> {
        None
    }
}

/// Everything a protocol needs to open a connection.
#[derive(Clone)]
pub struct Context {
    pub trust: Arc<dyn crate::trust::HostTrust>,
    pub operator: Arc<dyn Operator>,
    pub network: Network,
}

pub(crate) async fn timed<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(TIMEOUT, work).await.unwrap_or_else(|_| Err(Error::Connection(msg!("net.timeout"))))
}
