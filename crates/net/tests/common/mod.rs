//! Real servers running on this computer with generated data.
#![allow(dead_code)]

pub mod relay;
mod ssh;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use plikret_core::model::{Location, Profile, Protocol, Transfer};
use plikret_core::store::{Store, TrustedHost};
use plikret_core::vault::Vault;
use plikret_core::{Error, Result};
use plikret_net::backend::{Context, Credentials, Nobody};
use plikret_net::hub::{Access, Hub};
use plikret_net::proxy::Network;
use plikret_net::queue::Queue;
use plikret_net::trust::HostTrust;
use plikret_net::{Backend, local};
use tempfile::TempDir;
use uuid::Uuid;

pub use ssh::*;

/// Deterministic content without repeating blocks.
pub fn content(size: usize) -> Bytes {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut out = Vec::with_capacity(size + 8);
    while out.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(size);
    out.into()
}

#[derive(Default)]
pub struct Trust(pub Mutex<HashMap<String, TrustedHost>>);

impl HostTrust for Trust {
    fn known(&self, host: &str) -> Result<Option<TrustedHost>> {
        Ok(self.0.lock().unwrap().get(host).cloned())
    }
}

impl Trust {
    pub fn accept(&self, error: Error) {
        let Error::UnknownHost { host, fingerprint, key } = error else { panic!("unexpected error: {error}") };
        assert!(fingerprint.starts_with("SHA256:"));
        self.0.lock().unwrap().insert(host.clone(), TrustedHost { host, key, fingerprint });
    }
}

pub fn context(trust: Arc<Trust>) -> Context {
    Context { trust, operator: Arc::new(Nobody), network: Network::default() }
}

pub fn password(text: &str) -> Credentials {
    Credentials { password: Some(text.to_owned().into()) }
}

#[derive(Debug)]
struct Users;

#[async_trait]
impl unftp_core::auth::Authenticator for Users {
    async fn authenticate(
        &self,
        user: &str,
        creds: &unftp_core::auth::Credentials,
    ) -> Result<unftp_core::auth::Principal, unftp_core::auth::AuthenticationError> {
        if user == "jan" && creds.password.as_deref() == Some("tajne") {
            Ok(unftp_core::auth::Principal { username: user.into() })
        } else {
            Err(unftp_core::auth::AuthenticationError::BadPassword)
        }
    }
}

pub struct FtpServer {
    pub dir: TempDir,
    pub address: SocketAddr,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FtpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FtpServer {
    /// Server refusing unencrypted sessions and data connections that do not
    /// resume the TLS session.
    pub async fn start() -> Self {
        let dir = temp();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let (cert_file, key_file) = (dir.path().join("cert.pem"), dir.path().join("key.pem"));
        std::fs::write(&cert_file, cert.cert.pem()).unwrap();
        std::fs::write(&key_file, cert.signing_key.serialize_pem()).unwrap();
        let server = libunftp::ServerBuilder::with_authenticator(
            Box::new(move || unftp_sbe_fs::Filesystem::new(root.clone()).unwrap()),
            Arc::new(Users),
        )
        .ftps(cert_file, key_file)
        .ftps_required(true, true)
        .ftps_session_reuse(true)
        .build()
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { server.listen_with_listener(listener).await.unwrap() });
        Self { dir, address, task }
    }

    /// Server without encryption that accepts only one way of opening data
    /// connections.
    pub async fn plain(mode: libunftp::options::ActivePassiveMode) -> Self {
        let dir = temp();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let server = libunftp::ServerBuilder::with_authenticator(
            Box::new(move || unftp_sbe_fs::Filesystem::new(root.clone()).unwrap()),
            Arc::new(Users),
        )
        .active_passive_mode(mode)
        .build()
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let task = tokio::spawn(async move { server.listen_with_listener(listener).await.unwrap() });
        Self { dir, address, task }
    }

    pub fn plain_profile(&self) -> Profile {
        Profile { protocol: Protocol::Ftp, ..self.profile() }
    }

    pub fn profile(&self) -> Profile {
        let mut p = Profile::new("ftps", Protocol::Ftps, "127.0.0.1");
        p.port = self.address.port();
        p.user = "jan".into();
        p
    }
}

pub struct HttpServer {
    pub dir: TempDir,
    pub port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for HttpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HttpServer {
    pub async fn webdav() -> Self {
        use dav_server::{DavHandler, fakels::FakeLs, localfs::LocalFs};
        let dir = temp();
        let handler = DavHandler::builder()
            .filesystem(LocalFs::new(dir.path(), false, false, false))
            .locksystem(FakeLs::new())
            .build_handler();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected = "Basic amFuOnRham5l";
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let handler = handler.clone();
                let service = hyper::service::service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
                    let handler = handler.clone();
                    async move {
                        if request.headers().get("authorization").is_none_or(|v| v != expected) {
                            let mut refused = hyper::Response::new(dav_server::body::Body::empty());
                            *refused.status_mut() = hyper::StatusCode::UNAUTHORIZED;
                            return Ok::<_, std::convert::Infallible>(refused);
                        }
                        Ok(handler.handle(request).await)
                    }
                });
                let io = hyper_util::rt::TokioIo::new(stream);
                tokio::spawn(hyper::server::conn::http1::Builder::new().serve_connection(io, service));
            }
        });
        Self { dir, port, task }
    }

    /// Server that verifies request signatures on its own.
    pub async fn s3() -> Self {
        let dir = temp();
        std::fs::create_dir(dir.path().join("sklep")).unwrap();
        let mut builder = s3s::service::S3ServiceBuilder::new(s3s_fs::FileSystem::new(dir.path()).unwrap());
        builder.set_auth(s3s::auth::SimpleAuth::from_single("jan", "tajne"));
        let service = builder.build();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let io = hyper_util::rt::TokioIo::new(stream);
                tokio::spawn(hyper::server::conn::http1::Builder::new().serve_connection(io, service.clone()));
            }
        });
        Self { dir, port, task }
    }

    pub fn profile(&self, protocol: Protocol) -> Profile {
        let mut p = Profile::new("http", protocol, "127.0.0.1");
        p.port = self.port;
        p.user = "jan".into();
        p.s3.bucket = "sklep".into();
        p.s3.path_style = true;
        p
    }
}

pub async fn put(backend: &dyn Backend, path: &str, data: &Bytes, offset: usize) -> Result<bool> {
    let mut sink = backend.write(path, offset as u64, data.len() as u64).await?;
    let mut rest = data.slice(offset..);
    while !rest.is_empty() {
        let part = rest.split_to(rest.len().min(300_001));
        sink.write(part).await?;
    }
    sink.finish().await
}

pub async fn get(backend: &dyn Backend, path: &str, offset: usize) -> Result<Vec<u8>> {
    let mut source = backend.read(path, offset as u64).await?;
    let mut out = Vec::new();
    while let Some(part) = source.next().await? {
        out.extend_from_slice(&part);
    }
    Ok(out)
}

/// Program state in a temporary directory.
pub struct Lab {
    pub dir: TempDir,
    pub hub: Arc<Hub>,
    pub queue: Arc<Queue>,
}

impl Lab {
    pub fn new() -> Self {
        let dir = temp();
        let store = Arc::new(Store::open(&dir.path().join("db")).unwrap());
        let mut vault = Vault::open(&dir.path().join("vault")).unwrap();
        vault.set_password("główne hasło testowe").unwrap();
        let hub = Arc::new(Hub::new(store, Arc::new(Mutex::new(vault)), Arc::new(Nobody)));
        let queue = Queue::start(hub.clone(), "test", || {}).unwrap();
        Self { dir, hub, queue }
    }

    /// Saves a profile and trusts its server.
    pub async fn add(&self, profile: &Profile, secret: Option<&str>) {
        self.hub.store.save_profile(profile).unwrap();
        if let Some(secret) = secret {
            self.hub.vault.lock().unwrap().put(&profile.secret_id(), secret).unwrap();
        }
        if let Err(Error::UnknownHost { host, fingerprint, key }) = self.hub.open(Some(profile.id), Access::Read).await
        {
            self.hub.store.trust_host(&TrustedHost { host, key, fingerprint }).unwrap();
        }
        self.hub.open(Some(profile.id), Access::Read).await.unwrap();
    }

    pub fn file(&self, name: &str, data: &[u8]) -> Location {
        let path = self.dir.path().join(name);
        std::fs::write(&path, data).unwrap();
        Location { profile: None, path: local::from_native(&path) }
    }

    pub async fn run(&self, source: Location, target: Location, change: impl FnOnce(&mut Transfer)) -> Transfer {
        let mut t = Transfer::new(Uuid::new_v4(), source, target, 0);
        change(&mut t);
        let job = t.job;
        self.queue.add(vec![t]).unwrap();
        self.queue.wait(job).await.pop().unwrap()
    }
}

pub fn remote(profile: &Profile, path: &str) -> Location {
    Location { profile: Some(profile.id), path: path.into() }
}
