//! SFTP over SSH.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use futures::stream::{FuturesOrdered, FuturesUnordered, StreamExt};
use plikret_core::model::{Auth, Entry, EntryKind, Profile};
use plikret_core::store::TrustedHost;
use plikret_core::{Error, Result, msg, path as paths};
use russh::client::Msg;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::{Algorithm, HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{Channel, ChannelMsg, MethodKind};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::rawsession::{Limits, PendingWrite};
use russh_sftp::client::{Config as SftpConfig, RawSftpSession};
use russh_sftp::protocol::{Data, FileAttributes, OpenFlags, SftpHandle, StatusCode};
use zeroize::Zeroizing;

use crate::backend::{Backend, Capabilities, Context, Credentials, Question, Sink, Source, timed};
use crate::command;
use crate::shell;
use crate::trust::{Refusal, host_id};

/// Data requested or sent ahead of confirmations. It bounds both the memory
/// of a transfer and the throughput on links with high latency.
const WINDOW: usize = 8 * 1024 * 1024;
/// Request size every server accepts.
const SAFE_CHUNK: usize = 32 * 1024;
const MAX_CHUNK: usize = 255 * 1024;

pub struct Client {
    host: String,
    known: Option<TrustedHost>,
    refusal: Refusal,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, presented: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        // Certificates are never offered, so only plain keys can appear.
        let PublicKeyOrCertificate::PublicKey { key, .. } = presented else { return Ok(false) };
        let mut plain = key.clone();
        plain.set_comment("");
        let text = plain.to_openssh().map_err(russh::keys::Error::from)?;
        if self.known.as_ref().is_some_and(|k| k.key == text) {
            return Ok(true);
        }
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        self.refusal.set(TrustedHost { host: self.host.clone(), key: text, fingerprint });
        Ok(false)
    }
}

type Ssh = client::Handle<Client>;

pub struct Sftp {
    raw: Arc<RawSftpSession>,
    ssh: Ssh,
    /// Keeps the tunnel open for the lifetime of the inner connection.
    _jump: Option<Ssh>,
    encoding: Option<&'static encoding_rs::Encoding>,
    posix_rename: bool,
    read_chunk: usize,
    write_chunk: usize,
    broken: AtomicBool,
}

fn ssh_error(e: russh::Error) -> Error {
    match e {
        russh::Error::Keys(e) => Error::Auth(msg!("ssh.bad_key", error = e)),
        e => Error::Connection(format!("SSH: {e}").into()),
    }
}

async fn open_ssh(profile: &Profile, secrets: &Credentials, context: &Context, via: Option<&Ssh>) -> Result<Ssh> {
    let host = host_id("ssh", &profile.host, profile.port);
    let known = context.trust.known(&host)?;
    let refusal = Refusal::default();
    let mut config = client::Config::default();
    config.window_size = 2 * WINDOW as u32;
    config.keepalive_interval = Some(Duration::from_secs(20));
    config.keepalive_max = 3;
    config.nodelay = true;
    // Asking first for the remembered key type prevents a false alarm after
    // the server gained an additional key.
    let algorithm =
        known.as_ref().and_then(|k| k.key.split(' ').next()).and_then(|name| name.parse::<Algorithm>().ok());
    if let Some(known) = algorithm {
        let same = |a: &Algorithm| matches!((a, &known), (Algorithm::Rsa { .. }, Algorithm::Rsa { .. })) || *a == known;
        let (first, rest): (Vec<_>, Vec<_>) = config.preferred.key.iter().cloned().partition(same);
        config.preferred.key = Cow::Owned(first.into_iter().chain(rest).collect());
    }
    let handler = Client { host, known: known.clone(), refusal: refusal.clone() };
    let config = Arc::new(config);
    let connected = timed(async {
        match via {
            None => {
                let stream = context.network.of(profile).dial(&profile.host, profile.port).await?;
                client::connect_stream(config, stream, handler).await.map_err(ssh_error)
            }
            Some(jump) => {
                let channel = jump
                    .channel_open_direct_tcpip(profile.host.clone(), profile.port.into(), "127.0.0.1", 0)
                    .await
                    .map_err(ssh_error)?;
                client::connect_stream(config, channel.into_stream(), handler).await.map_err(ssh_error)
            }
        }
    })
    .await;
    let mut ssh = connected.map_err(|e| refusal.explain(known.as_ref(), e))?;
    login(&mut ssh, profile, secrets, context).await?;
    Ok(ssh)
}

async fn login(ssh: &mut Ssh, profile: &Profile, secrets: &Credentials, context: &Context) -> Result<()> {
    let user = profile.user.as_str();
    let refused = || Error::Auth(msg!("ssh.refused", host = profile.host, user));
    let result = match &profile.auth {
        Auth::Anonymous => ssh.authenticate_none(user).await.map_err(ssh_error)?,
        Auth::Password | Auth::Ask => {
            let password = secrets.password.as_ref().ok_or_else(|| Error::Auth(msg!("net.no_password")))?;
            ssh.authenticate_password(user, password.as_str()).await.map_err(ssh_error)?
        }
        Auth::Interactive => {
            return if interactive(ssh, profile, secrets, context).await? { Ok(()) } else { Err(refused()) };
        }
        Auth::Key { path } => {
            let phrase = secrets.password.as_ref().map(|p| p.as_str());
            let key = russh::keys::load_secret_key(path, phrase).map_err(|e| match e {
                russh::keys::Error::KeyIsEncrypted => Error::Auth(msg!("ssh.key_locked")),
                e => Error::Auth(msg!("ssh.key", path, error = e)),
            })?;
            let hash = ssh.best_supported_rsa_hash().await.map_err(ssh_error)?.flatten();
            ssh.authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
                .await
                .map_err(ssh_error)?
        }
        Auth::Agent => return agent(ssh, profile, context).await,
    };
    match result {
        AuthResult::Success => Ok(()),
        // The server either requires a second factor or accepts the password
        // only through the interactive method.
        AuthResult::Failure { remaining_methods, partial_success }
            if remaining_methods.contains(&MethodKind::KeyboardInteractive)
                && (partial_success || matches!(profile.auth, Auth::Password | Auth::Ask)) =>
        {
            if interactive(ssh, profile, secrets, context).await? { Ok(()) } else { Err(refused()) }
        }
        AuthResult::Failure { .. } => Err(refused()),
    }
}

async fn interactive(ssh: &mut Ssh, profile: &Profile, secrets: &Credentials, context: &Context) -> Result<bool> {
    let mut password = secrets.password.clone();
    let mut state =
        ssh.authenticate_keyboard_interactive_start(profile.user.as_str(), None).await.map_err(ssh_error)?;
    loop {
        let (name, instructions, prompts) = match state {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { name, instructions, prompts } => {
                (name, instructions, prompts)
            }
        };
        let is_password = matches!(prompts.as_slice(), [p] if !p.echo && {
            let text = p.prompt.to_lowercase();
            text.contains("password") || text.contains("hasło")
        });
        let answers: Vec<Zeroizing<String>> = if prompts.is_empty() {
            Vec::new()
        } else if let Some(password) = password.take_if(|_| is_password) {
            vec![password]
        } else {
            let questions = prompts.into_iter().map(|p| Question { text: p.prompt, visible: p.echo }).collect();
            let title = format!("{name} {instructions}");
            context
                .operator
                .ask(profile, title.trim(), questions)
                .await
                .ok_or_else(|| Error::Consent(msg!("ssh.code")))?
        };
        let answers = answers.iter().map(|a| a.to_string()).collect();
        state = ssh.authenticate_keyboard_interactive_respond(answers).await.map_err(ssh_error)?;
    }
}

async fn agent(ssh: &mut Ssh, profile: &Profile, context: &Context) -> Result<()> {
    use russh::keys::agent::AgentIdentity;
    use russh::keys::agent::client::AgentClient;
    let missing = |e: russh::keys::Error| Error::Auth(msg!("ssh.no_agent", error = e));
    #[cfg(windows)]
    let mut agent = match AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await {
        Ok(agent) => agent.dynamic(),
        Err(_) => AgentClient::connect_pageant().await.map_err(missing)?.dynamic(),
    };
    #[cfg(not(windows))]
    let mut agent = AgentClient::connect_env().await.map_err(missing)?.dynamic();
    let hash = ssh.best_supported_rsa_hash().await.map_err(ssh_error)?.flatten();
    for identity in agent.request_identities().await.map_err(missing)? {
        let AgentIdentity::PublicKey { key, .. } = identity else { continue };
        let hash = matches!(key.algorithm(), Algorithm::Rsa { .. }).then_some(hash).flatten();
        match ssh.authenticate_publickey_with(profile.user.as_str(), key, hash, &mut agent).await {
            Ok(AuthResult::Success) => return Ok(()),
            Ok(AuthResult::Failure { partial_success: true, .. }) => {
                if interactive(ssh, profile, &Credentials::default(), context).await? {
                    return Ok(());
                }
            }
            Ok(AuthResult::Failure { .. }) => {}
            Err(e) => return Err(Error::Auth(msg!("ssh.agent", error = e))),
        }
    }
    Err(Error::Auth(msg!("ssh.no_agent_key")))
}

impl Sftp {
    pub async fn connect(
        profile: &Profile,
        secrets: &Credentials,
        jump: Option<(&Profile, &Credentials)>,
        context: &Context,
    ) -> Result<Self> {
        let jump = match jump {
            Some((profile, secrets)) => Some(open_ssh(profile, secrets, context, None).await?),
            None => None,
        };
        let ssh = open_ssh(profile, secrets, context, jump.as_ref()).await?;
        timed(async {
            let channel = ssh.channel_open_session().await.map_err(ssh_error)?;
            channel.request_subsystem(true, "sftp").await.map_err(ssh_error)?;
            let config = SftpConfig { request_timeout_secs: 60, ..Default::default() };
            let mut raw = RawSftpSession::new_with_config(channel.into_stream(), config);
            let version = raw.init().await.map_err(|e| Error::Connection(format!("SFTP: {e}").into()))?;
            let (mut read_chunk, mut write_chunk) = (SAFE_CHUNK, SAFE_CHUNK);
            if version.extensions.contains_key(russh_sftp::extensions::LIMITS) {
                let limits = Limits::from(raw.limits().await.map_err(|e| explain(e, ""))?);
                let chunk = |limit: Option<u64>| {
                    limit.and_then(|l| usize::try_from(l).ok()).map_or(SAFE_CHUNK, |l| l.clamp(1024, MAX_CHUNK))
                };
                (read_chunk, write_chunk) = (chunk(limits.read_len), chunk(limits.write_len));
                raw.set_limits(limits);
            }
            let encoding = match &profile.encoding {
                Some(label) => Some(
                    encoding_rs::Encoding::for_label(label.as_bytes())
                        .ok_or_else(|| Error::invalid(msg!("net.unknown_encoding", name = label)))?,
                ),
                None => None,
            };
            Ok(Self {
                raw: Arc::new(raw),
                posix_rename: version.extensions.contains_key(russh_sftp::extensions::POSIX_RENAME),
                ssh,
                _jump: jump,
                encoding,
                read_chunk,
                write_chunk,
                broken: AtomicBool::new(false),
            })
        })
        .await
    }

    fn encode(&self, path: &str) -> Result<Vec<u8>> {
        match self.encoding {
            None => Ok(path.as_bytes().to_vec()),
            Some(encoding) => match encoding.encode(path) {
                (bytes, _, false) => Ok(bytes.into_owned()),
                _ => Err(Error::invalid(msg!("net.unencodable", path, encoding = encoding.name()))),
            },
        }
    }

    /// Decodes a name; the flag tells whether it can be sent back unchanged.
    fn decode(&self, bytes: &[u8]) -> (String, bool) {
        match self.encoding {
            None => match std::str::from_utf8(bytes) {
                Ok(text) => (text.to_owned(), true),
                Err(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
            },
            Some(encoding) => {
                let (text, bad) = encoding.decode_without_bom_handling(bytes);
                (text.into_owned(), !bad)
            }
        }
    }

    fn fail(&self, e: SftpError, path: &str) -> Error {
        let error = explain(e, path);
        if matches!(error, Error::Connection(_)) {
            self.broken.store(true, Ordering::Relaxed);
        }
        error
    }

    async fn open(&self, path: &str, flags: OpenFlags) -> Result<SftpHandle> {
        let handle = self.raw.open(self.encode(path)?, flags, FileAttributes::empty()).await;
        handle.map(|h| h.handle).map_err(|e| self.fail(e, path))
    }

    async fn change(&self, path: &str, attributes: FileAttributes) -> Result<()> {
        self.raw.setstat(self.encode(path)?, attributes).await.map(|_| ()).map_err(|e| self.fail(e, path))
    }

    /// Runs a command and returns its output when it succeeded.
    async fn run(&self, command: String) -> Option<String> {
        const LIMIT: usize = 64 * 1024;
        let mut channel = self.ssh.channel_open_session().await.ok()?;
        channel.exec(true, command).await.ok()?;
        let (mut out, mut status) = (Vec::new(), None);
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } if out.len() + data.len() <= LIMIT => out.extend_from_slice(&data),
                ChannelMsg::Data { .. } | ChannelMsg::Failure => return None,
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                _ => {}
            }
        }
        (status == Some(0)).then(|| String::from_utf8(out).ok()).flatten()
    }
}

fn explain(e: SftpError, path: &str) -> Error {
    match e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => Error::NotFound(path.into()),
            StatusCode::PermissionDenied => Error::Denied(path.into()),
            StatusCode::OpUnsupported => Error::Unsupported(msg!("net.operation", path)),
            StatusCode::NoConnection | StatusCode::ConnectionLost => Error::Connection(msg!("ssh.lost")),
            _ => Error::Denied(format!("{path}: {}", s.error_message).into()),
        },
        SftpError::Limited(e) => Error::invalid(format!("SFTP: {e}")),
        e => Error::Connection(format!("SFTP: {e}").into()),
    }
}

fn entry(name: String, a: &FileAttributes) -> Entry {
    let kind = match a.permissions {
        None if a.is_empty() => EntryKind::Other,
        _ if a.is_dir() => EntryKind::Dir,
        _ if a.is_symlink() => EntryKind::Symlink,
        _ if a.is_regular() || a.permissions.is_none_or(|p| p & 0o170_000 == 0) => EntryKind::File,
        _ => EntryKind::Other,
    };
    Entry {
        name,
        kind,
        size: if kind == EntryKind::File { a.len() } else { 0 },
        modified: a.mtime.and_then(|t| DateTime::from_timestamp(t.into(), 0)),
        mode: a.permissions.map(|p| p & 0o7777),
        version: None,
    }
}

#[async_trait]
impl Backend for Sftp {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            text: false,
            resume_upload: true,
            modes: true,
            set_modified: true,
            checksum: true,
            atomic_upload: false,
            resume_parts: false,
            server_copy: false,
        }
    }

    async fn home(&self) -> Result<String> {
        let name = self.raw.realpath(".").await.map_err(|e| self.fail(e, "."))?;
        Ok(name.files.first().map_or_else(|| "/".into(), |f| self.decode(f.filename.as_bytes()).0))
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let handle = self.raw.opendir(self.encode(path)?).await.map_err(|e| self.fail(e, path))?.handle;
        let mut out = Vec::new();
        let result = loop {
            match self.raw.readdir(handle.clone()).await {
                Ok(batch) => {
                    for file in batch.files {
                        let (name, exact) = self.decode(file.filename.as_bytes());
                        if name == "." || name == ".." {
                            continue;
                        }
                        let mut item = entry(name, &file.attrs);
                        // A name that cannot be reproduced must not be used in
                        // operations, because it could address another file.
                        if !exact || paths::check_name(&item.name).is_err() {
                            item.kind = EntryKind::Other;
                        }
                        out.push(item);
                    }
                }
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break Ok(()),
                Err(e) => break Err(self.fail(e, path)),
            }
        };
        let _ = self.raw.close(handle).await;
        result.map(|()| out)
    }

    async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        match self.raw.lstat(self.encode(path)?).await {
            Ok(a) => Ok(Some(entry(paths::file_name(path).to_owned(), &a.attrs))),
            Err(e) => match self.fail(e, path) {
                Error::NotFound(_) => Ok(None),
                e => Err(e),
            },
        }
    }

    async fn read(&self, path: &str, offset: u64) -> Result<Box<dyn Source>> {
        let handle = self.open(path, OpenFlags::READ).await?;
        let size = self.raw.fstat(handle.clone()).await.map_err(|e| self.fail(e, path))?.attrs.size;
        Ok(Box::new(SftpSource {
            raw: self.raw.clone(),
            handle: Some(handle),
            path: path.into(),
            position: offset,
            size,
            chunk: self.read_chunk,
            pending: FuturesOrdered::new(),
            ready: VecDeque::new(),
        }))
    }

    async fn write(&self, path: &str, offset: u64, _size: u64) -> Result<Box<dyn Sink>> {
        let truncate = if offset == 0 { OpenFlags::TRUNCATE } else { OpenFlags::empty() };
        let handle = self.open(path, OpenFlags::WRITE | OpenFlags::CREATE | truncate).await?;
        Ok(Box::new(SftpSink {
            raw: self.raw.clone(),
            handle: Some(handle),
            path: path.into(),
            position: offset,
            chunk: self.write_chunk,
            pending: FuturesUnordered::new(),
        }))
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        let result = self.raw.mkdir(self.encode(path)?, FileAttributes::empty()).await;
        result.map(|_| ()).map_err(|e| self.fail(e, path))
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        self.raw.remove(self.encode(path)?).await.map(|_| ()).map_err(|e| self.fail(e, path))
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        self.raw.rmdir(self.encode(path)?).await.map(|_| ()).map_err(|e| self.fail(e, path))
    }

    async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        let (a, b) = (self.encode(from)?, self.encode(to)?);
        if replace && self.posix_rename {
            return self.raw.posix_rename(a, b).await.map(|_| ()).map_err(|e| self.fail(e, from));
        }
        if self.stat(to).await?.is_some() {
            if replace {
                return replace_in_steps(self, from, to).await;
            }
            return Err(Error::Conflict(msg!("transfer.exists", path = to)));
        }
        self.raw.rename(a, b).await.map(|_| ()).map_err(|e| self.fail(e, from))
    }

    async fn set_mode(&self, path: &str, mode: u32) -> Result<()> {
        self.change(path, FileAttributes { permissions: Some(mode & 0o7777), ..FileAttributes::empty() }).await
    }

    async fn set_modified(&self, path: &str, time: DateTime<Utc>) -> Result<()> {
        let seconds = u32::try_from(time.timestamp()).map_err(|_| Error::invalid(msg!("ssh.time")))?;
        self.change(path, FileAttributes { atime: Some(seconds), mtime: Some(seconds), ..FileAttributes::empty() })
            .await
    }

    async fn sha256(&self, path: &str) -> Result<Option<String>> {
        // Accounts limited to SFTP refuse commands; that is not an error.
        if self.encoding.is_some() {
            return Ok(None);
        }
        let command = format!("LC_ALL=C sha256sum -- '{}'", path.replace('\'', r"'\''"));
        let out = self.run(command).await.unwrap_or_default();
        let digest = out.trim_start_matches('\\').get(..64).unwrap_or_default();
        Ok(digest.bytes().all(|b| b.is_ascii_hexdigit()).then(|| digest.to_lowercase()).filter(|d| d.len() == 64))
    }

    async fn shell(&self, size: shell::Size) -> Result<(Channel<Msg>, Vec<Bytes>)> {
        timed(async {
            let channel = self.ssh.channel_open_session().await.map_err(|e| match e {
                russh::Error::ChannelOpenFailure(_) => Error::Unsupported(msg!("ssh.no_shell")),
                e => ssh_error(e),
            })?;
            shell::request(channel, size).await
        })
        .await
    }

    async fn exec(&self, command: &str) -> Result<(Channel<Msg>, Vec<ChannelMsg>)> {
        let command = self.encode(command)?;
        timed(async {
            let channel = self.ssh.channel_open_session().await.map_err(|e| match e {
                russh::Error::ChannelOpenFailure(_) => Error::Unsupported(msg!("ssh.no_commands")),
                e => ssh_error(e),
            })?;
            command::request(channel, command).await
        })
        .await
    }

    async fn forward(&self, host: &str, port: u16) -> Result<Channel<Msg>> {
        timed(async {
            let opened = self.ssh.channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0).await;
            opened.map_err(|e| match e {
                russh::Error::ChannelOpenFailure(_) => Error::Step(msg!("tunnel.refused", host, port)),
                e => ssh_error(e),
            })
        })
        .await
    }

    fn is_alive(&self) -> bool {
        !self.broken.load(Ordering::Relaxed) && !self.ssh.is_closed()
    }
}

/// Replaces a file on servers without an atomic operation.
///
/// The previous version is moved aside first and returned if publishing fails.
pub(crate) async fn replace_in_steps(backend: &dyn Backend, from: &str, to: &str) -> Result<()> {
    let aside = format!("{}/.{}.plikret-old", paths::parent(to), uuid::Uuid::new_v4().simple());
    backend.rename(to, &aside, false).await?;
    if let Err(e) = backend.rename(from, to, false).await {
        return Err(match backend.rename(&aside, to, false).await {
            Ok(()) => e,
            Err(_) => Error::Integrity(msg!("ssh.set_aside", path = to, aside, error = e)),
        });
    }
    backend.remove_file(&aside).await
}

type Read = (u64, usize, Result<Data, SftpError>);

struct SftpSource {
    raw: Arc<RawSftpSession>,
    handle: Option<SftpHandle>,
    path: String,
    position: u64,
    size: Option<u64>,
    chunk: usize,
    pending: FuturesOrdered<BoxFuture<'static, Read>>,
    ready: VecDeque<Bytes>,
}

impl SftpSource {
    fn request(&self, offset: u64, length: usize) -> BoxFuture<'static, Read> {
        let (raw, handle) = (self.raw.clone(), self.handle.clone());
        Box::pin(async move {
            let Some(handle) = handle else { return (offset, length, Err(SftpError::UnexpectedPacket)) };
            (offset, length, raw.read(handle, offset, length as u32).await)
        })
    }
}

#[async_trait]
impl Source for SftpSource {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        if let Some(data) = self.ready.pop_front() {
            return Ok(Some(data));
        }
        let ahead = if self.size.is_some() { (WINDOW / self.chunk).max(1) } else { 1 };
        while self.pending.len() < ahead && self.size.is_none_or(|s| self.position < s) {
            let left = self.size.map_or(self.chunk as u64, |s| s - self.position);
            let length = left.min(self.chunk as u64) as usize;
            self.pending.push_back(self.request(self.position, length));
            self.position += length as u64;
        }
        let Some((offset, length, result)) = self.pending.next().await else { return Ok(None) };
        let data = match result {
            Ok(data) => Bytes::from(data.data),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => {
                // The file became shorter; the caller detects the difference.
                self.pending = FuturesOrdered::new();
                self.size = Some(offset);
                self.position = offset;
                return Ok(None);
            }
            Err(e) => return Err(explain(e, &self.path)),
        };
        if data.is_empty() || data.len() > length {
            return Err(Error::Integrity(msg!("ssh.bad_answer", path = self.path)));
        }
        // Servers may return less than requested, which leaves a gap before
        // the next pipelined answer.
        let mut done = data.len();
        while done < length {
            match self.request(offset + done as u64, length - done).await.2 {
                Ok(more) if !more.data.is_empty() && more.data.len() <= length - done => {
                    done += more.data.len();
                    self.ready.push_back(Bytes::from(more.data));
                }
                Ok(_) => return Err(Error::Integrity(msg!("ssh.short_read", path = self.path))),
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => {
                    self.pending = FuturesOrdered::new();
                    self.position = offset + done as u64;
                    self.size = Some(self.position);
                    break;
                }
                Err(e) => return Err(explain(e, &self.path)),
            }
        }
        Ok(Some(data))
    }
}

struct SftpSink {
    raw: Arc<RawSftpSession>,
    handle: Option<SftpHandle>,
    path: String,
    position: u64,
    chunk: usize,
    pending: FuturesUnordered<PendingWrite>,
}

#[async_trait]
impl Sink for SftpSink {
    async fn write(&mut self, data: Bytes) -> Result<()> {
        let Some(handle) = &self.handle else { return Err(Error::Cancelled) };
        for part in data.chunks(self.chunk) {
            while self.pending.len() >= (WINDOW / self.chunk).max(1) {
                if let Some(result) = self.pending.next().await {
                    result.map_err(|e| explain(e, &self.path))?;
                }
            }
            let write = self.raw.write_nowait(handle.as_bytes(), self.position, part);
            self.pending.push(write.map_err(|e| explain(e, &self.path))?);
            self.position += part.len() as u64;
        }
        Ok(())
    }

    async fn finish(mut self: Box<Self>) -> Result<bool> {
        while let Some(result) = self.pending.next().await {
            result.map_err(|e| explain(e, &self.path))?;
        }
        if let Some(handle) = self.handle.take() {
            self.raw.close(handle).await.map_err(|e| explain(e, &self.path))?;
        }
        Ok(false)
    }
}

fn close_later(raw: &Arc<RawSftpSession>, handle: Option<SftpHandle>) {
    if let (Some(handle), Ok(runtime)) = (handle, tokio::runtime::Handle::try_current()) {
        let raw = raw.clone();
        runtime.spawn(async move { raw.close(handle).await });
    }
}

impl Drop for SftpSource {
    fn drop(&mut self) {
        close_later(&self.raw, self.handle.take());
    }
}

impl Drop for SftpSink {
    fn drop(&mut self) {
        close_later(&self.raw, self.handle.take());
    }
}
