//! Verification of server identity.

use std::sync::{Arc, Mutex};

use plikret_core::store::{Store, TrustedHost};
use plikret_core::{Error, Result};

/// Source of remembered identities. It cannot add new ones: trusting a server
/// is a decision made outside the connection code.
pub trait HostTrust: Send + Sync {
    fn known(&self, host: &str) -> Result<Option<TrustedHost>>;
}

impl HostTrust for Store {
    fn known(&self, host: &str) -> Result<Option<TrustedHost>> {
        self.trusted_host(host)
    }
}

/// Identity captured during a handshake that was refused.
#[derive(Clone, Default)]
pub(crate) struct Refusal(Arc<Mutex<Option<TrustedHost>>>);

impl Refusal {
    pub fn set(&self, host: TrustedHost) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(host);
    }

    /// Converts a failed handshake into the reason the user has to decide on.
    pub fn explain(&self, known: Option<&TrustedHost>, fallback: Error) -> Error {
        let presented = self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        match (presented, known) {
            (Some(p), Some(k)) => {
                Error::HostChanged { host: p.host, known: k.fingerprint.clone(), presented: p.fingerprint }
            }
            (Some(p), None) => Error::UnknownHost { host: p.host, fingerprint: p.fingerprint, key: p.key },
            (None, _) => fallback,
        }
    }
}

/// Key under which an identity is remembered.
pub(crate) fn host_id(scheme: &str, host: &str, port: u16) -> String {
    format!("{scheme}://[{}]:{port}", host.to_lowercase())
}
