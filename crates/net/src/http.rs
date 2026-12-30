//! HTTP client shared by WebDAV and S3.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use plikret_core::model::Profile;
use plikret_core::store::TrustedHost;
use plikret_core::{Error, Result, msg};
use reqwest::{Response, StatusCode, redirect};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::backend::Context;
use crate::proxy::Network;
use crate::tls;
use crate::trust::{Refusal, host_id};

/// Everything except the characters that never need encoding.
const RESERVED: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
const PATH: &AsciiSet = &RESERVED.remove(b'/');
/// Largest accepted document describing a directory or an error.
const MAX_DOCUMENT: usize = 64 * 1024 * 1024;

pub fn encode(text: &str) -> String {
    utf8_percent_encode(text, RESERVED).to_string()
}

pub fn encode_path(path: &str) -> String {
    utf8_percent_encode(path, PATH).to_string()
}

pub struct Http {
    pub client: reqwest::Client,
    pub base: String,
    known: Option<TrustedHost>,
    refusal: Refusal,
}

impl Http {
    /// Prepares a client. `host` may differ from the profile address when the
    /// protocol places an account name in it.
    pub fn new(profile: &Profile, host: &str, context: &Context) -> Result<Self> {
        // Unencrypted connections are limited to services on this computer.
        let loopback = matches!(profile.host.as_str(), "localhost" | "127.0.0.1" | "::1" | "[::1]");
        let secure = !loopback || matches!(profile.port, 443 | 8443);
        let id = host_id("https", host, profile.port);
        let known = context.trust.known(&id)?;
        let tls = tls::client(id, known.as_ref(), false)?;
        let client = reqwest::Client::builder()
            // Only the proxy chosen in the program is used.
            .no_proxy()
            .use_preconfigured_tls(tls.config.as_ref().clone())
            // A redirect could send credentials to another server.
            .redirect(redirect::Policy::none())
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .http1_only()
            .user_agent("Plikret");
        let client = context
            .network
            .of(profile)
            .apply(client)?
            .build()
            .map_err(|e| Error::Connection(format!("HTTP: {e}").into()))?;
        let scheme = if secure { "https" } else { "http" };
        let standard = profile.port == if secure { 443 } else { 80 };
        let host = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host.to_owned() };
        let base = if standard { format!("{scheme}://{host}") } else { format!("{scheme}://{host}:{}", profile.port) };
        Ok(Self { client, base, known, refusal: tls.refusal })
    }

    /// Host with a port, exactly as sent in the request.
    pub fn authority(&self) -> &str {
        self.base.split_once("://").map_or("", |p| p.1)
    }

    pub fn explain(&self, e: &reqwest::Error) -> Error {
        self.refusal.explain(self.known.as_ref(), describe(e))
    }
}

/// Client for addresses outside the site manager. Certificates are verified
/// by the operating system and no credentials are ever sent.
pub fn public(network: &Network, follow: redirect::Policy) -> Result<reqwest::Client> {
    let failed = |e: rustls::Error| Error::Connection(format!("TLS: {e}").into());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let verifier = rustls_platform_verifier::Verifier::new(provider.clone()).map_err(failed)?;
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(failed)?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth();
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .redirect(follow)
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(60))
        .user_agent("Plikret");
    network.apply(client)?.build().map_err(|e| describe(&e))
}

pub fn describe(e: &reqwest::Error) -> Error {
    let mut text = String::new();
    let mut cause: Option<&dyn std::error::Error> = std::error::Error::source(e);
    while let Some(e) = cause {
        text = e.to_string();
        cause = e.source();
    }
    Error::Connection(if text.is_empty() { msg!("net.broken") } else { format!("HTTP: {text}").into() })
}

/// Error for a status without details from the server.
pub fn status(code: StatusCode, path: &str) -> Error {
    match code.as_u16() {
        401 => Error::Auth(msg!("net.refused")),
        403 => Error::Denied(path.into()),
        404 | 410 => Error::NotFound(path.into()),
        409 | 412 => Error::Conflict(path.into()),
        405 | 501 => Error::Unsupported(msg!("net.operation", path)),
        507 => Error::Denied(msg!("net.server_full", text = path)),
        423 => Error::Denied(msg!("net.locked", path)),
        408 | 429 | 500..=599 => Error::Connection(msg!("net.code", code)),
        300..=399 => Error::Connection(msg!("net.redirect")),
        _ => Error::Denied(msg!("net.path_code", path, code)),
    }
}

/// Reads a document of limited size.
pub async fn document(mut response: Response) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| describe(&e))? {
        if out.len() + chunk.len() > MAX_DOCUMENT {
            return Err(Error::Integrity(msg!("net.large_answer")));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

pub fn date(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc2822(text)
        .or_else(|_| DateTime::parse_from_rfc3339(text))
        .ok()
        .map(|t| t.with_timezone(&Utc))
}

pub fn basic(user: &str, password: &str) -> String {
    format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}")))
}

/// Body of a download. Servers that ignore the requested range send the file
/// from the beginning, so the surplus is dropped here.
pub struct Download {
    response: Response,
    skip: u64,
}

impl Download {
    pub fn new(response: Response, offset: u64, path: &str) -> Result<Self> {
        let skip = match response.status().as_u16() {
            200 => offset,
            206 => {
                let start = response
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok()?.strip_prefix("bytes ")?.split('-').next()?.parse::<u64>().ok());
                if start != Some(offset) {
                    return Err(Error::Integrity(msg!("net.wrong_range", path)));
                }
                0
            }
            _ => return Err(status(response.status(), path)),
        };
        Ok(Self { response, skip })
    }
}

#[async_trait::async_trait]
impl crate::Source for Download {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        while let Some(mut chunk) = self.response.chunk().await.map_err(|e| describe(&e))? {
            let drop = self.skip.min(chunk.len() as u64);
            self.skip -= drop;
            let _ = chunk.split_to(drop as usize);
            if !chunk.is_empty() {
                return Ok(Some(chunk));
            }
        }
        Ok(None)
    }
}

/// Upload whose request runs in the background and reads from a channel.
pub struct Upload {
    data: Option<mpsc::Sender<std::io::Result<Bytes>>>,
    task: JoinHandle<Result<()>>,
}

impl Upload {
    pub fn start<F>(send: impl FnOnce(reqwest::Body) -> F) -> Self
    where
        F: Future<Output = Result<()>> + Send + 'static,
    {
        let (data, receiver) = mpsc::channel(4);
        let stream = futures::stream::unfold(receiver, |mut r| async move { r.recv().await.map(|item| (item, r)) });
        let task = tokio::spawn(send(reqwest::Body::wrap_stream(stream)));
        Self { data: Some(data), task }
    }

    async fn result(&mut self) -> Result<()> {
        (&mut self.task).await.unwrap_or(Err(Error::Cancelled))
    }
}

#[async_trait::async_trait]
impl crate::Sink for Upload {
    async fn write(&mut self, data: Bytes) -> Result<()> {
        let Some(sender) = &self.data else { return Err(Error::Cancelled) };
        if sender.send(Ok(data)).await.is_err() {
            self.data = None;
            self.result().await?;
            return Err(Error::Connection(msg!("net.stopped")));
        }
        Ok(())
    }

    async fn finish(mut self: Box<Self>) -> Result<bool> {
        self.data = None;
        self.result().await.map(|()| false)
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        self.task.abort();
    }
}
