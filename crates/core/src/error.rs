//! Error type shared by all crates, together with stable process exit codes.

use std::io;

use crate::i18n::Message;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
#[error("{}", self.message())]
pub enum Error {
    Invalid(Message),
    NotFound(Message),
    Denied(Message),
    Connection(Message),
    Auth(Message),
    /// The server identity is unknown; `fingerprint` must be confirmed first.
    UnknownHost {
        host: String,
        fingerprint: String,
        key: String,
    },
    /// The server identity differs from the remembered one.
    HostChanged {
        host: String,
        known: String,
        presented: String,
    },
    Conflict(Message),
    Consent(Message),
    Protected(Message),
    Integrity(Message),
    Unsupported(Message),
    /// A command or the check of a site after a deployment failed.
    Step(Message),
    Cancelled,
    VaultLocked,
    Database(#[from] rusqlite::Error),
    Io(#[from] io::Error),
}

fn nested(key: &'static str, message: &Message) -> Message {
    Message::new(key).nest("what", message.clone())
}

impl Error {
    /// Description that can be stored and shown later in another language.
    pub fn message(&self) -> Message {
        match self {
            Self::Invalid(m) => m.clone(),
            Self::NotFound(m) => nested("error.not_found", m),
            Self::Denied(m) => nested("error.denied", m),
            Self::Connection(m) => nested("error.connection", m),
            Self::Auth(m) => nested("error.auth", m),
            Self::Conflict(m) => nested("error.conflict", m),
            Self::Consent(m) => nested("error.consent", m),
            Self::Protected(m) => nested("error.protected", m),
            Self::Integrity(m) => nested("error.integrity", m),
            Self::Step(m) => nested("error.step", m),
            Self::Unsupported(m) => nested("error.unsupported", m),
            Self::UnknownHost { host, fingerprint, .. } => msg!("error.unknown_host", host, fingerprint),
            Self::HostChanged { host, known, presented } => msg!("error.host_changed", host, known, presented),
            Self::Cancelled => msg!("error.cancelled"),
            Self::VaultLocked => msg!("error.vault_locked"),
            Self::Database(e) => msg!("error.database", what = e),
            Self::Io(e) => msg!("error.io", what = e),
        }
    }

    pub fn invalid(message: impl Into<Message>) -> Self {
        Self::Invalid(message.into())
    }

    /// Exit code of the command line contract.
    pub fn exit_code(&self) -> i32 {
        match self {
            Self::Database(_) | Self::Io(_) => 1,
            Self::Invalid(_) | Self::Unsupported(_) | Self::NotFound(_) => 2,
            Self::Denied(_)
            | Self::Connection(_)
            | Self::Auth(_)
            | Self::UnknownHost { .. }
            | Self::HostChanged { .. } => 3,
            Self::Conflict(_) => 4,
            Self::Consent(_) | Self::Protected(_) | Self::VaultLocked => 5,
            Self::Integrity(_) => 7,
            Self::Cancelled => 8,
            Self::Step(_) => 9,
        }
    }

    /// Whether repeating the operation may succeed without user action.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Connection(_) => true,
            Self::Io(e) => matches!(
                e.kind(),
                io::ErrorKind::TimedOut
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            ),
            _ => false,
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Invalid(msg!("file.bad_json", error = e))
    }
}
