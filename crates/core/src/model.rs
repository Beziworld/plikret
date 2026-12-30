//! Persistent domain types.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::connection::FtpMode;
use crate::i18n::Message;
use crate::plan::{ActionKind, Revision};
use crate::rules::RuleSet;
use crate::steps::{Outcome, Steps, Switch};
use crate::{Error, Result};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Protocol {
    #[default]
    Sftp,
    /// Explicit TLS on the control connection, mandatory for data as well.
    Ftps,
    FtpsImplicit,
    /// Unencrypted FTP; never allowed for production.
    Ftp,
    WebDav,
    S3,
}

impl Protocol {
    pub const ALL: [Self; 6] = [Self::Sftp, Self::Ftps, Self::FtpsImplicit, Self::Ftp, Self::WebDav, Self::S3];

    pub fn default_port(self) -> u16 {
        match self {
            Self::Sftp => 22,
            Self::Ftps | Self::Ftp => 21,
            Self::FtpsImplicit => 990,
            Self::WebDav | Self::S3 => 443,
        }
    }

    pub fn label(self) -> String {
        let name = match self {
            Self::Sftp => "SFTP",
            Self::Ftps => "FTPS",
            Self::FtpsImplicit => "FTPS (implicit)",
            Self::Ftp => return t!("protocol.plain_ftp"),
            Self::WebDav => "WebDAV",
            Self::S3 => "S3",
        };
        name.to_owned()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Environment {
    Dev,
    Test,
    Prod,
    #[default]
    Private,
}

impl Environment {
    pub const ALL: [Self; 4] = [Self::Dev, Self::Test, Self::Prod, Self::Private];

    pub fn label(self) -> String {
        let name = match self {
            Self::Dev => "DEV",
            Self::Test => "TEST",
            Self::Prod => "PROD",
            Self::Private => return t!("environment.private"),
        };
        name.to_owned()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", tag = "kind")]
pub enum Auth {
    Anonymous,
    #[default]
    Password,
    /// The password is requested on every connection and never stored.
    Ask,
    Interactive,
    Key {
        path: String,
    },
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3Options {
    pub region: String,
    pub bucket: String,
    pub path_style: bool,
}

impl Default for S3Options {
    fn default() -> Self {
        Self { region: "us-east-1".into(), bucket: String::new(), path_style: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    /// Client and project path, for example `Klient/Sklep`.
    #[serde(default)]
    pub folder: String,
    pub protocol: Protocol,
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub auth: Auth,
    #[serde(default)]
    pub environment: Environment,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub remote_root: String,
    #[serde(default)]
    pub local_root: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub encoding: Option<String>,
    #[serde(default)]
    pub max_connections: Option<u8>,
    /// Profile of a single SSH jump host.
    #[serde(default)]
    pub jump: Option<Uuid>,
    /// Upload bandwidth limit in KiB/s; zero means unlimited.
    #[serde(default)]
    pub limit_kib: u32,
    /// Side that opens data connections of FTP.
    #[serde(default)]
    pub ftp_mode: FtpMode,
    /// Connects directly even when the program uses a proxy.
    #[serde(default)]
    pub bypass_proxy: bool,
    #[serde(default)]
    pub s3: S3Options,
    #[serde(default)]
    pub notes: String,
}

impl Profile {
    pub fn new(name: impl Into<String>, protocol: Protocol, host: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4(),
            name: name.into(),
            folder: String::new(),
            protocol,
            host: host.into(),
            port: protocol.default_port(),
            user: String::new(),
            auth: Auth::default(),
            environment: Environment::default(),
            read_only: false,
            remote_root: String::new(),
            local_root: String::new(),
            tags: Vec::new(),
            favorite: false,
            encoding: None,
            max_connections: None,
            jump: None,
            limit_kib: 0,
            ftp_mode: FtpMode::default(),
            bypass_proxy: false,
            s3: S3Options::default(),
            notes: String::new(),
        }
    }

    pub fn secret_id(&self) -> String {
        format!("profile/{}", self.id)
    }

    /// Identity of the connection used to recognise duplicates on import.
    pub fn identity(&self) -> (Protocol, String, u16, String, String, String) {
        (
            self.protocol,
            self.host.to_lowercase(),
            self.port,
            self.user.clone(),
            self.remote_root.clone(),
            format!("{}/{}", self.folder, self.name),
        )
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            return Err(Error::invalid(msg!("profile.no_name")));
        }
        if self.host.trim().is_empty() || self.host.contains(|c: char| c.is_whitespace() || c.is_control() || c == '/')
        {
            return Err(Error::invalid(msg!("profile.bad_host")));
        }
        if self.port == 0 {
            return Err(Error::invalid(msg!("profile.bad_port")));
        }
        if self.user.contains(char::is_control) || self.remote_root.contains(char::is_control) {
            return Err(Error::invalid(msg!("profile.control_characters")));
        }
        if self.protocol == Protocol::Ftp && self.environment == Environment::Prod {
            return Err(Error::Protected(msg!("profile.plain_ftp_prod")));
        }
        if self.protocol == Protocol::S3 && self.s3.bucket.is_empty() {
            return Err(Error::invalid(msg!("profile.no_bucket")));
        }
        if self.jump == Some(self.id) {
            return Err(Error::invalid(msg!("profile.own_jump")));
        }
        Ok(())
    }

    pub fn ensure_writable(&self) -> Result<()> {
        if self.read_only {
            return Err(Error::Protected(msg!("profile.read_only", name = self.name)));
        }
        Ok(())
    }

    pub fn matches(&self, query: &str, environment: Option<Environment>) -> bool {
        let query = query.to_lowercase();
        environment.is_none_or(|e| e == self.environment)
            && query.split_whitespace().all(|word| {
                [&self.name, &self.folder, &self.host, &self.user].iter().any(|f| f.to_lowercase().contains(word))
                    || self.tags.iter().any(|t| t.to_lowercase().contains(word))
            })
    }
}

/// What programming agents may do with a server.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentAccess {
    #[default]
    None,
    Read,
    /// Reading and preparing plans that a person has to approve.
    Plan,
}

impl AgentAccess {
    pub const ALL: [Self; 3] = [Self::None, Self::Read, Self::Plan];

    pub fn label(self) -> String {
        match self {
            Self::None => t!("agent.none"),
            Self::Read => t!("agent.read"),
            Self::Plan => t!("agent.plan"),
        }
    }
}

/// One deployment target of a project.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub profile: Uuid,
    pub root: String,
    #[serde(default)]
    pub rules: RuleSet,
    #[serde(default, skip_serializing_if = "Steps::is_empty")]
    pub steps: Steps,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: Uuid,
    pub name: String,
    pub local_root: String,
    #[serde(default)]
    pub template: Option<String>,
    /// Targets keyed by a user-visible name such as `test` or `prod`.
    pub targets: std::collections::BTreeMap<String, Target>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

/// Metadata of a local or remote entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: Option<DateTime<Utc>>,
    pub mode: Option<u32>,
    /// Version marker provided by the server, for example an ETag.
    pub version: Option<String>,
}

impl Entry {
    pub fn signature(&self) -> Signature {
        Signature {
            size: self.size,
            modified: self.modified.map(|m| m.timestamp()),
            version: self.version.clone(),
            sha256: None,
        }
    }
}

/// Observable state of a file used to detect concurrent changes.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub size: u64,
    pub modified: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

impl Signature {
    /// Compares two observations of the same location.
    pub fn same_state(&self, other: &Self) -> bool {
        if let (Some(a), Some(b)) = (&self.version, &other.version) {
            return a == b;
        }
        self.size == other.size && self.modified == other.modified
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verification {
    None,
    Size,
    Checksum,
}

impl Verification {
    pub fn label(self) -> String {
        self.message().to_string()
    }

    pub fn message(self) -> Message {
        match self {
            Self::None => msg!("verification.none"),
            Self::Size => msg!("verification.size"),
            Self::Checksum => msg!("verification.checksum"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TransferState {
    Queued,
    Running,
    Paused,
    Done,
    Skipped,
    Cancelled,
    Failed,
    /// Needs a decision, for example after a concurrent change.
    Conflict,
    /// The connection broke while publishing; the result must be examined.
    Uncertain,
}

impl TransferState {
    pub const ALL: [Self; 9] = [
        Self::Queued,
        Self::Running,
        Self::Paused,
        Self::Done,
        Self::Skipped,
        Self::Cancelled,
        Self::Failed,
        Self::Conflict,
        Self::Uncertain,
    ];

    pub fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Skipped | Self::Cancelled)
    }
    pub fn needs_attention(self) -> bool {
        matches!(self, Self::Failed | Self::Conflict | Self::Uncertain)
    }
    pub fn label(self) -> String {
        match self {
            Self::Queued => t!("state.queued"),
            Self::Running => t!("state.running"),
            Self::Paused => t!("state.paused"),
            Self::Done => t!("state.done"),
            Self::Skipped => t!("state.skipped"),
            Self::Cancelled => t!("state.cancelled"),
            Self::Failed => t!("state.failed"),
            Self::Conflict => t!("state.conflict"),
            Self::Uncertain => t!("state.uncertain"),
        }
    }
}

/// A file location; `profile` is empty for the local disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub profile: Option<Uuid>,
    pub path: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Overwrite {
    /// Existing files produce a conflict.
    #[default]
    Ask,
    Replace,
    Skip,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Transfer {
    pub id: Uuid,
    /// Groups transfers created by a single command or plan.
    pub job: Uuid,
    pub source: Location,
    pub target: Location,
    pub size: u64,
    pub source_state: Option<Signature>,
    /// Expected target state; `Some(None)` means the file must not exist.
    pub target_state: Option<Option<Signature>>,
    pub overwrite: Overwrite,
    pub priority: i32,
    pub state: TransferState,
    pub offset: u64,
    pub part: Option<String>,
    /// Upload of parts that the storage keeps after a broken connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<String>,
    pub attempts: u32,
    pub verification: Verification,
    pub verify_content: bool,
    /// Converts line endings during an FTP transfer.
    #[serde(default)]
    pub text: bool,
    /// Continues the existing target, which holds the beginning of the source.
    #[serde(default)]
    pub append: bool,
    pub backup: Option<Uuid>,
    pub error: Option<Message>,
    /// Exit code matching `error`.
    #[serde(default)]
    pub code: Option<i32>,
    pub created: DateTime<Utc>,
    pub finished: Option<DateTime<Utc>>,
}

impl Transfer {
    pub fn new(job: Uuid, source: Location, target: Location, size: u64) -> Self {
        Self {
            id: Uuid::new_v4(),
            job,
            source,
            target,
            size,
            source_state: None,
            target_state: None,
            overwrite: Overwrite::Ask,
            priority: 0,
            state: TransferState::Queued,
            offset: 0,
            part: None,
            upload: None,
            attempts: 0,
            verification: Verification::None,
            verify_content: false,
            text: false,
            append: false,
            backup: None,
            error: None,
            code: None,
            created: Utc::now(),
            finished: None,
        }
    }
}

/// Outcome of one path of an executed plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub path: String,
    pub kind: ActionKind,
    pub size: u64,
    pub state: TransferState,
    pub verification: Verification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Message>,
}

/// Report of an executed plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    pub id: Uuid,
    pub plan: Uuid,
    pub project: Option<Uuid>,
    pub target_id: Option<String>,
    pub label: String,
    pub source: Location,
    pub target: Location,
    pub revision: Option<Revision>,
    /// Interface that prepared the plan.
    pub origin: String,
    pub started: DateTime<Utc>,
    /// Empty while running and after an interruption of the program.
    pub finished: Option<DateTime<Utc>>,
    /// Exit code of the command line contract.
    pub code: i32,
    pub error: Option<Message>,
    pub items: Vec<Item>,
    /// Commands, changes of releases and the check of the site.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<Switch>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Operation {
    Upload,
    Download,
    /// Copy between two servers.
    Between,
    /// Copy within the local disk.
    Local,
    Delete,
    Rename,
    MakeDir,
    SetMode,
    /// Command started on the server.
    Command,
}

impl Operation {
    pub const ALL: [Self; 9] = [
        Self::Upload,
        Self::Download,
        Self::Between,
        Self::Local,
        Self::Delete,
        Self::Rename,
        Self::MakeDir,
        Self::SetMode,
        Self::Command,
    ];

    pub fn label(self) -> String {
        match self {
            Self::Upload => t!("operation.upload"),
            Self::Download => t!("operation.download"),
            Self::Between => t!("operation.between"),
            Self::Local => t!("operation.local"),
            Self::Delete => t!("operation.delete"),
            Self::Rename => t!("operation.rename"),
            Self::MakeDir => t!("operation.make_dir"),
            Self::SetMode => t!("operation.set_mode"),
            Self::Command => t!("operation.command"),
        }
    }
}

/// Journal entry; it never contains secrets, content or signed addresses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub time: DateTime<Utc>,
    pub job: Option<Uuid>,
    pub profile: Option<Uuid>,
    pub operation: Operation,
    pub path: String,
    pub size: u64,
    pub outcome: TransferState,
    pub detail: Message,
}
