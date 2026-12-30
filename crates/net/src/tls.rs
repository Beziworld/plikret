//! TLS configuration shared by FTPS, WebDAV and S3.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use base64::{Engine, engine::general_purpose::STANDARD_NO_PAD as B64};
use plikret_core::store::TrustedHost;
use plikret_core::{Error, Result};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::{ClientSessionStore, Resumption, Tls12ClientSessionValue, Tls13ClientSessionValue};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, DigitallySignedStruct, NamedGroup, SignatureScheme};
use rustls_platform_verifier::Verifier;
use sha2::{Digest, Sha256};

use crate::trust::Refusal;

/// Accepts certificates valid for the system, or the exact certificate the
/// user confirmed. Hosting providers often use self-signed certificates.
#[derive(Debug)]
struct PinningVerifier {
    system: Verifier,
    host: String,
    pinned: Option<String>,
    refusal: Refusal,
}

impl std::fmt::Debug for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Refusal")
    }
}

impl ServerCertVerifier for PinningVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let key = hex::encode(Sha256::digest(end_entity));
        if self.pinned.as_ref() == Some(&key) {
            return Ok(ServerCertVerified::assertion());
        }
        self.system.verify_server_cert(end_entity, intermediates, server_name, ocsp, now).inspect_err(|_| {
            let fingerprint = format!("SHA256:{}", B64.encode(Sha256::digest(end_entity)));
            self.refusal.set(TrustedHost { host: self.host.clone(), key, fingerprint });
        })
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.system.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.system.supported_verify_schemes()
    }
}

/// Session cache of a single FTPS control connection.
///
/// Many servers require every data connection to resume the session of the
/// control connection. TLS 1.3 tickets are valid for one use, so the cache
/// keeps a supply and the transfer code watches when it runs out.
#[derive(Debug, Default)]
pub(crate) struct ControlSessions(Mutex<Sessions>);

const MAX_TICKETS: usize = 16;

#[derive(Debug, Default)]
struct Sessions {
    groups: HashMap<ServerName<'static>, NamedGroup>,
    tls12: HashMap<ServerName<'static>, Tls12ClientSessionValue>,
    tls13: VecDeque<(ServerName<'static>, Tls13ClientSessionValue)>,
    uses_tickets: bool,
}

impl ControlSessions {
    fn lock(&self) -> std::sync::MutexGuard<'_, Sessions> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether the next data connection could not resume the session.
    pub fn exhausted(&self) -> bool {
        let sessions = self.lock();
        sessions.uses_tickets && sessions.tls13.is_empty()
    }
}

impl ClientSessionStore for ControlSessions {
    fn set_kx_hint(&self, name: ServerName<'static>, group: NamedGroup) {
        self.lock().groups.insert(name, group);
    }
    fn kx_hint(&self, name: &ServerName<'_>) -> Option<NamedGroup> {
        self.lock().groups.get(&name.to_owned()).copied()
    }
    fn set_tls12_session(&self, name: ServerName<'static>, value: Tls12ClientSessionValue) {
        self.lock().tls12.insert(name, value);
    }
    fn tls12_session(&self, name: &ServerName<'_>) -> Option<Tls12ClientSessionValue> {
        self.lock().tls12.get(&name.to_owned()).cloned()
    }
    fn remove_tls12_session(&self, name: &ServerName<'static>) {
        self.lock().tls12.remove(name);
    }
    fn insert_tls13_ticket(&self, name: ServerName<'static>, value: Tls13ClientSessionValue) {
        let mut sessions = self.lock();
        sessions.uses_tickets = true;
        if sessions.tls13.len() >= MAX_TICKETS {
            sessions.tls13.pop_front();
        }
        sessions.tls13.push_back((name, value));
    }
    fn take_tls13_ticket(&self, name: &ServerName<'static>) -> Option<Tls13ClientSessionValue> {
        let mut sessions = self.lock();
        let position = sessions.tls13.iter().rposition(|(n, _)| n == name)?;
        sessions.tls13.remove(position).map(|t| t.1)
    }
}

pub(crate) struct Tls {
    pub config: Arc<ClientConfig>,
    pub refusal: Refusal,
    pub sessions: Arc<ControlSessions>,
}

/// Builds a configuration for one server.
///
/// `reuse_sessions` enables the FTPS session policy; the result must then be
/// used by a single control connection only.
pub(crate) fn client(host: String, known: Option<&TrustedHost>, reuse_sessions: bool) -> Result<Tls> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let failed = |e: rustls::Error| Error::Connection(format!("TLS: {e}").into());
    let refusal = Refusal::default();
    let verifier = PinningVerifier {
        system: Verifier::new(provider.clone()).map_err(failed)?,
        host,
        pinned: known.map(|k| k.key.clone()),
        refusal: refusal.clone(),
    };
    let mut config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(failed)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let sessions = Arc::new(ControlSessions::default());
    if reuse_sessions {
        config.resumption = Resumption::store(sessions.clone());
    }
    Ok(Tls { config: Arc::new(config), refusal, sessions })
}
