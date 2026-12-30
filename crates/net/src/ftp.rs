//! FTP and FTPS.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, NaiveDateTime, Utc};
use plikret_core::connection::{FtpMode, FtpProxyKind};
use plikret_core::model::{Auth, Entry, EntryKind, Profile, Protocol};
use plikret_core::{Error, Result, msg, path as paths, t};
use suppaftp::list::ListParser;
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream, AsyncRustlsStream, TransferStream};
use suppaftp::types::{FileType, FormatControl};
use suppaftp::{FtpError, Mode, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

use crate::backend::{Backend, Capabilities, Context, Credentials, Sink, Source, TIMEOUT, timed};
use crate::reach::{Answer, Listening};
use crate::sftp::replace_in_steps;
use crate::tls;
use crate::trust::host_id;

const CHUNK: usize = 256 * 1024;
/// A data connection without any progress for this long is considered dead.
const STALL: Duration = Duration::from_secs(60);

/// Longest wait for a session ticket after an upload.
const TICKET_WAIT: Duration = Duration::from_secs(2);

/// Longest wait for a data connection opened by the server.
const ACTIVE_WAIT: Duration = Duration::from_secs(30);

type Control = AsyncRustlsFtpStream;

pub struct Ftp {
    control: Arc<Mutex<Control>>,
    broken: Arc<AtomicBool>,
    sessions: Arc<tls::ControlSessions>,
    mlst: bool,
    mfmt: bool,
    hash: bool,
    /// Encoding of names, when it is not UTF-8.
    charset: Option<&'static encoding_rs::Encoding>,
    /// Present when servers reach this computer in a way set by the user.
    listening: Option<Listening>,
    /// Type of content announced to the server.
    text: AtomicBool,
}

#[derive(Debug)]
struct Charset(&'static encoding_rs::Encoding);

impl suppaftp::Encoding for Charset {
    fn decode(&self, bytes: &[u8]) -> String {
        self.0.decode_without_bom_handling(bytes).0.into_owned()
    }
    fn encode(&self, text: &str) -> std::io::Result<Vec<u8>> {
        match self.0.encode(text) {
            (bytes, _, false) => Ok(bytes.into_owned()),
            _ => Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, t!("net.name_encoding"))),
        }
    }
}

fn explain(e: FtpError, path: &str) -> Error {
    match e {
        FtpError::ConnectionError(e) => Error::Connection(format!("FTP: {e}").into()),
        FtpError::SecureError(e) => Error::Connection(format!("TLS: {e}").into()),
        FtpError::UnexpectedResponse(r) => {
            let text = String::from_utf8_lossy(&r.body).trim().to_owned();
            match r.status.code() {
                550 | 450 => {
                    let lower = text.to_lowercase();
                    if lower.contains("denied") || lower.contains("permission") || lower.contains("not permitted") {
                        Error::Denied(format!("{path}: {text}").into())
                    } else {
                        Error::NotFound(format!("{path}: {text}").into())
                    }
                }
                530 | 430 | 332 => Error::Auth(text.into()),
                421 | 425 | 426 | 434 | 451 => Error::Connection(text.into()),
                452 | 552 => Error::Denied(msg!("net.server_full", text)),
                500 | 501 | 502 | 504 => Error::Unsupported(text.into()),
                _ => Error::Denied(format!("{path}: {text}").into()),
            }
        }
        e => Error::Connection(format!("FTP: {e}").into()),
    }
}

impl Ftp {
    pub async fn connect(profile: &Profile, secrets: &Credentials, context: &Context) -> Result<Self> {
        let host = host_id("ftps", &profile.host, profile.port);
        let known = context.trust.known(&host)?;
        let tls = tls::client(host, known.as_ref(), true)?;
        let connector = || AsyncRustlsConnector::from(tokio_rustls::TlsConnector::from(tls.config.clone()));
        let network = context.network.of(profile);
        let through = network.ftp_proxy.kind != FtpProxyKind::None;
        if through && profile.protocol != Protocol::Ftp {
            return Err(Error::Unsupported(msg!("proxy.encrypted_ftp")));
        }
        let (control_host, control_port) = if through {
            network.ftp_proxy.validate()?;
            (network.ftp_proxy.host.clone(), network.ftp_proxy.port)
        } else {
            (profile.host.clone(), profile.port)
        };
        let stream = network.dial(&control_host, control_port).await?;
        let peer = stream.peer_addr()?;
        let opened = timed(async {
            let fail = |e| explain(e, &profile.host);
            match profile.protocol {
                Protocol::FtpsImplicit => {
                    Control::connect_secure_implicit_with_stream(stream, connector(), &profile.host).await.map_err(fail)
                }
                Protocol::Ftps => {
                    let plain = Control::connect_with_stream(stream).await.map_err(fail)?;
                    plain.into_secure(connector(), &profile.host).await.map_err(fail)
                }
                Protocol::Ftp => Control::connect_with_stream(stream).await.map_err(fail),
                _ => Err(Error::invalid(msg!("net.not_ftp"))),
            }
        })
        .await;
        let mut control = opened.map_err(|e| tls.refusal.explain(known.as_ref(), e))?.passive_stream_builder({
            let network = network.clone();
            move |address: SocketAddr| {
                // Behind a proxy the address is the one of the proxy.
                let host = if network.is_direct() { address.ip().to_string() } else { control_host.clone() };
                let network = network.clone();
                Box::pin(async move {
                    let failed = |e: Error| FtpError::ConnectionError(std::io::Error::other(e.to_string()));
                    network.dial(&host, address.port()).await.map_err(failed)
                })
            }
        });
        // Servers behind address translation often announce a private address,
        // so data connections always go to the address of the control one.
        control.set_passive_nat_workaround(true);
        let active = match profile.ftp_mode {
            FtpMode::Default => network.ftp_active,
            chosen => chosen == FtpMode::Active,
        };
        // A server cannot reach this computer through a proxy.
        let active = active && network.is_direct();
        let listening = if active && !network.reach.is_default() {
            let local = control.get_ref().await.local_addr()?;
            let encrypted = profile.protocol != Protocol::Ftp;
            Some(Listening::new(
                &network.reach,
                local.ip(),
                peer.ip(),
                encrypted.then(|| tls.config.clone()),
                &profile.host,
            )?)
        } else {
            None
        };
        if active {
            control = control.active_mode(ACTIVE_WAIT);
        } else {
            let v6 = if network.is_direct() { peer.is_ipv6() } else { profile.host.contains(':') };
            control.set_mode(if v6 { Mode::ExtendedPassive } else { Mode::Passive });
        }
        let mut charset = None;
        timed(async {
            if let Some(label) = &profile.encoding {
                let encoding = encoding_rs::Encoding::for_label(label.as_bytes())
                    .ok_or_else(|| Error::invalid(msg!("net.unknown_encoding", name = label)))?;
                control.set_encoding(Charset(encoding)).await;
                charset = Some(encoding);
            }
            let (user, password) = match (&profile.auth, &secrets.password) {
                (Auth::Anonymous, _) => ("anonymous", "plikret@"),
                (_, Some(password)) => (profile.user.as_str(), password.as_str()),
                (_, None) => return Err(Error::Auth(msg!("net.no_password"))),
            };
            let logged = if through {
                let own = network.ftp_password.as_ref().map_or("", |p| p.as_str());
                let commands = network.ftp_proxy.login(own, (&profile.host, profile.port), user, password);
                login_through(&mut control, commands).await
            } else {
                control.login(user, password).await
            };
            logged.map_err(|e| match explain(e, &profile.host) {
                Error::Connection(e) => Error::Connection(e),
                e => Error::Auth(e.message()),
            })?;
            let features = control.feat().await.unwrap_or_default();
            let has = |name: &str| features.keys().any(|k| k.eq_ignore_ascii_case(name));
            if has("UTF8") && profile.encoding.is_none() {
                let _ = control.opts("UTF8", Some("ON")).await;
            }
            control.transfer_type(FileType::Binary).await.map_err(|e| explain(e, ""))?;
            Ok(Self {
                mlst: has("MLST"),
                mfmt: has("MFMT"),
                hash: features.iter().any(|(k, v)| {
                    k.eq_ignore_ascii_case("HASH") && v.as_ref().is_some_and(|v| v.to_uppercase().contains("SHA-256"))
                }),
                control: Arc::new(Mutex::new(control)),
                broken: Arc::new(AtomicBool::new(false)),
                sessions: tls.sessions.clone(),
                listening,
                charset,
                text: AtomicBool::new(false),
            })
        })
        .await
    }

    /// Announces the type of the following content.
    async fn announce(&self, control: &mut Control, text: bool) -> Result<()> {
        if self.text.load(Ordering::Relaxed) == text {
            return Ok(());
        }
        let kind = if text { FileType::Ascii(FormatControl::Default) } else { FileType::Binary };
        self.command("TYPE", control.transfer_type(kind)).await?;
        self.text.store(text, Ordering::Relaxed);
        Ok(())
    }

    async fn download(&self, path: &str, offset: u64, text: bool) -> Result<Box<dyn Source>> {
        let mut control = self.control.clone().lock_owned().await;
        let position = usize::try_from(offset).map_err(|_| Error::invalid(msg!("net.too_large")))?;
        self.announce(&mut control, text).await?;
        let stream = if let Some(listening) = &self.listening {
            Channel::Own(self.command(path, listening.open(&mut control, &format!("RETR {path}"), offset)).await?)
        } else {
            self.command(path, control.resume_transfer(position)).await?;
            Channel::Library(self.command(path, control.retr_as_stream(path)).await?)
        };
        Ok(Box::new(FtpSource {
            stream: Some(stream),
            control,
            broken: self.broken.clone(),
            path: path.into(),
            endings: (text && !cfg!(windows)).then(Endings::default),
        }))
    }

    async fn upload(&self, path: &str, offset: u64, text: bool) -> Result<Box<dyn Sink>> {
        let mut control = self.control.clone().lock_owned().await;
        self.announce(&mut control, text).await?;
        let stream = if offset > 0 {
            // Appending is only equivalent to continuing at the exact end.
            let size = self.command(path, control.size(path)).await?;
            if size as u64 != offset {
                return Err(Error::Conflict(msg!("net.part_length", path)));
            }
            self.send("APPE", path, &mut control).await?
        } else {
            self.send("STOR", path, &mut control).await?
        };
        Ok(Box::new(FtpSink {
            stream,
            control,
            broken: self.broken.clone(),
            sessions: self.sessions.clone(),
            path: path.into(),
            endings: (text && !cfg!(windows)).then(Endings::default),
        }))
    }

    async fn send(&self, verb: &str, path: &str, control: &mut Control) -> Result<Channel> {
        Ok(match &self.listening {
            Some(l) => Channel::Own(self.command(path, l.open(control, &format!("{verb} {path}"), 0)).await?),
            None if verb == "APPE" => Channel::Library(self.command(path, control.append_with_stream(path)).await?),
            None => Channel::Library(self.command(path, control.put_with_stream(path)).await?),
        })
    }

    async fn lock(&self) -> MutexGuard<'_, Control> {
        self.control.lock().await
    }

    /// Finishes a command and marks the connection unusable after a failure of
    /// the transport.
    async fn command<T>(&self, path: &str, work: impl Future<Output = Result<T, FtpError>>) -> Result<T> {
        match tokio::time::timeout(TIMEOUT, work).await {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(e)) => {
                // A refusal is an orderly answer and keeps the session usable.
                let refused = matches!(&e, FtpError::UnexpectedResponse(r) if r.status != Status::NotAvailable);
                if !refused {
                    self.broken.store(true, Ordering::Relaxed);
                }
                Err(explain(e, path))
            }
            Err(_) => {
                self.broken.store(true, Ordering::Relaxed);
                Err(Error::Connection(msg!("net.timeout")))
            }
        }
    }
}

/// Logs in to a server through an FTP proxy.
async fn login_through(control: &mut Control, commands: Vec<String>) -> Result<(), FtpError> {
    const FINE: [Status; 6] = [
        Status::CommandOk,
        Status::CommandNotImplemented,
        Status::Ready,
        Status::LoggedIn,
        Status::RequestedFileActionOk,
        Status::NeedPassword,
    ];
    let mut last = None;
    for command in commands {
        // Some logins need no password, and sending one would be an error.
        if last == Some(Status::LoggedIn) && command.to_uppercase().starts_with("PASS ") {
            continue;
        }
        let reply = control.custom_command(command, &FINE).await?;
        last = Some(reply.status);
    }
    match last {
        Some(Status::NeedPassword) => Err(FtpError::UnexpectedResponse(suppaftp::types::Response::new(
            Status::NotLoggedIn,
            t!("net.no_password").into_bytes(),
        ))),
        _ => Ok(()),
    }
}

/// Converts line endings between this computer and the network, where every
/// line of a text ends with CR LF.
#[derive(Default)]
struct Endings {
    /// The previous chunk ended with a carriage return.
    after_return: bool,
}

impl Endings {
    fn outgoing(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + data.len() / 16);
        for &b in data {
            if b == b'\n' && !self.after_return {
                out.push(b'\r');
            }
            out.push(b);
            self.after_return = b == b'\r';
        }
        out
    }

    /// Leaves out carriage returns that stand before a line feed.
    fn incoming(&mut self, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + 1);
        for &b in data {
            if std::mem::replace(&mut self.after_return, b == b'\r') && b != b'\n' {
                out.push(b'\r');
            }
            if b != b'\r' {
                out.push(b);
            }
        }
        out
    }
}

/// Parses a line of a machine-readable listing.
fn parse_facts(line: &str) -> Option<(String, Entry)> {
    let (facts, name) = line.trim_start().split_once(' ')?;
    let (mut kind, mut size, mut modified, mut mode, mut raw) = (EntryKind::Other, 0, None, None, String::new());
    for fact in facts.split(';').filter(|f| !f.is_empty()) {
        let (key, value) = fact.split_once('=')?;
        match key.to_ascii_lowercase().as_str() {
            "type" => {
                raw = value.to_ascii_lowercase();
                kind = match raw.as_str() {
                    "file" => EntryKind::File,
                    "dir" | "cdir" | "pdir" => EntryKind::Dir,
                    r if r.contains("slink") || r.contains("symlink") => EntryKind::Symlink,
                    _ => EntryKind::Other,
                };
            }
            "size" => size = value.parse().ok()?,
            "modify" => {
                modified = value
                    .get(..14)
                    .and_then(|v| NaiveDateTime::parse_from_str(v, "%Y%m%d%H%M%S").ok())
                    .map(|t| t.and_utc());
            }
            "unix.mode" => mode = u32::from_str_radix(value, 8).ok().map(|m| m & 0o7777),
            _ => {}
        }
    }
    if kind != EntryKind::File {
        size = 0;
    }
    Some((raw, Entry { name: name.to_owned(), kind, size, modified, mode, version: None }))
}

/// Parses a line of the human-readable listing of Unix or Windows servers.
fn parse_list(line: &str) -> Option<Entry> {
    let file = ListParser::parse_posix(line).or_else(|_| ListParser::parse_dos(line)).ok()?;
    let kind = if file.is_symlink() {
        EntryKind::Symlink
    } else if file.is_directory() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    let mode = line.get(1..10).filter(|p| p.bytes().all(|b| b"rwxsStT-".contains(&b))).map(|p| {
        p.bytes().fold((0u32, 0), |(mode, i), b| {
            let special = 0o4000 >> (i / 3);
            let bit = 0o400 >> i;
            let value = match b {
                b'-' => 0,
                b's' | b't' => bit | special,
                b'S' | b'T' => special,
                _ => bit,
            };
            (mode | value, i + 1)
        })
    });
    Some(Entry {
        name: file.name().to_owned(),
        kind,
        size: if kind == EntryKind::File { file.size() as u64 } else { 0 },
        modified: Some(DateTime::<Utc>::from(file.modified())),
        mode: mode.map(|m| m.0),
        version: None,
    })
}

#[async_trait]
impl Backend for Ftp {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            resume_upload: true,
            modes: true,
            set_modified: self.mfmt,
            checksum: self.hash,
            atomic_upload: false,
            resume_parts: false,
            server_copy: false,
            text: true,
        }
    }

    async fn home(&self) -> Result<String> {
        let mut control = self.lock().await;
        let home = self.command("/", control.pwd()).await?;
        paths::normalize(&home)
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let mut control = self.lock().await;
        // Changing the directory avoids ambiguous arguments of LIST.
        self.command(path, control.cwd(path)).await?;
        let lines = if let Some(listening) = &self.listening {
            let verb = if self.mlst { "MLSD" } else { "LIST" };
            let work = async {
                let mut stream = listening.open(&mut control, verb, 0).await?;
                let mut raw = Vec::new();
                stream.read_to_end(&mut raw).await.map_err(FtpError::ConnectionError)?;
                drop(stream);
                control.read_response_in(&COMPLETE).await?;
                Ok(raw)
            };
            let raw = self.command(path, work).await?;
            let decode = |line: &[u8]| {
                self.charset.map_or_else(
                    || String::from_utf8_lossy(line).into(),
                    |c| suppaftp::Encoding::decode(&Charset(c), line),
                )
            };
            let raw_lines = raw.split(|b| *b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
            raw_lines.filter(|l| !l.is_empty()).map(decode).collect::<Vec<String>>()
        } else if self.mlst {
            self.command(path, control.mlsd(None)).await?
        } else {
            self.command(path, control.list(None)).await?
        };
        let mut out = Vec::with_capacity(lines.len());
        for line in lines {
            let item = if self.mlst {
                match parse_facts(&line) {
                    Some((raw, _)) if raw == "cdir" || raw == "pdir" => continue,
                    parsed => parsed.map(|p| p.1),
                }
            } else if line.starts_with("total ") {
                continue;
            } else {
                parse_list(&line)
            };
            let mut item = item.ok_or_else(|| Error::Integrity(msg!("net.bad_list", line)))?;
            if item.name == "." || item.name == ".." {
                continue;
            }
            if paths::check_name(&item.name).is_err() || item.name.contains('\u{fffd}') {
                item.kind = EntryKind::Other;
            }
            out.push(item);
        }
        Ok(out)
    }

    async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        let name = paths::file_name(path).to_owned();
        if self.mlst {
            let mut control = self.lock().await;
            return match self.command(path, control.mlst(Some(path))).await {
                Ok(line) => {
                    let (_, entry) = parse_facts(&line).ok_or_else(|| Error::Integrity(msg!("net.bad_entry", line)))?;
                    Ok(Some(Entry { name, ..entry }))
                }
                Err(Error::NotFound(_)) => Ok(None),
                Err(e) => Err(e),
            };
        }
        if name.is_empty() {
            return Ok(Some(Entry { name, kind: EntryKind::Dir, size: 0, modified: None, mode: None, version: None }));
        }
        match self.list(paths::parent(path)).await {
            Ok(list) => Ok(list.into_iter().find(|e| e.name == name)),
            Err(Error::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn read(&self, path: &str, offset: u64) -> Result<Box<dyn Source>> {
        self.download(path, offset, false).await
    }

    async fn write(&self, path: &str, offset: u64, _size: u64) -> Result<Box<dyn Sink>> {
        self.upload(path, offset, false).await
    }

    async fn read_text(&self, path: &str) -> Result<Box<dyn Source>> {
        self.download(path, 0, true).await
    }

    async fn write_text(&self, path: &str, _size: u64) -> Result<Box<dyn Sink>> {
        self.upload(path, 0, true).await
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        let mut control = self.lock().await;
        self.command(path, control.mkdir(path)).await
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        let mut control = self.lock().await;
        self.command(path, control.rm(path)).await
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        let mut control = self.lock().await;
        self.command(path, control.rmdir(path)).await
    }

    async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        // The protocol does not define what happens to an existing target.
        let exists = self.stat(to).await?.is_some();
        if exists && !replace {
            return Err(Error::Conflict(msg!("transfer.exists", path = to)));
        }
        let result = {
            let mut control = self.lock().await;
            self.command(from, control.rename(from, to)).await
        };
        match result {
            Err(Error::Denied(_) | Error::NotFound(_) | Error::Unsupported(_)) if exists => {
                replace_in_steps(self, from, to).await
            }
            other => other,
        }
    }

    async fn set_mode(&self, path: &str, mode: u32) -> Result<()> {
        let mut control = self.lock().await;
        self.command(path, control.site(format!("CHMOD {:o} {path}", mode & 0o7777))).await.map(|_| ())
    }

    async fn set_modified(&self, path: &str, time: DateTime<Utc>) -> Result<()> {
        if !self.mfmt {
            return Err(Error::Unsupported(msg!("feature.modified")));
        }
        let mut control = self.lock().await;
        let command = format!("MFMT {} {path}", time.format("%Y%m%d%H%M%S"));
        self.command(path, control.custom_command(command, &[Status::File])).await.map(|_| ())
    }

    async fn sha256(&self, path: &str) -> Result<Option<String>> {
        if !self.hash {
            return Ok(None);
        }
        let mut control = self.lock().await;
        if self.command(path, control.opts("HASH", Some("SHA-256"))).await.is_err() {
            return Ok(None);
        }
        // Hashing a large file may exceed the limit of ordinary commands.
        let reply = tokio::time::timeout(
            Duration::from_secs(600),
            control.custom_command(format!("HASH {path}"), &[Status::File]),
        )
        .await
        .map_err(|_| Error::Connection(msg!("net.no_checksum")))
        .inspect_err(|_| self.broken.store(true, Ordering::Relaxed))?;
        let text = reply.ok().and_then(|r| r.as_string().ok()).unwrap_or_default();
        Ok(text
            .split_whitespace()
            .find(|w| w.len() == 64 && w.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_lowercase))
    }

    async fn keep_alive(&self) -> Result<()> {
        let mut control = self.lock().await;
        self.command("NOOP", control.noop()).await
    }

    fn is_alive(&self) -> bool {
        !self.broken.load(Ordering::Relaxed) && !self.sessions.exhausted()
    }
}

/// Replies that confirm a finished transfer.
const COMPLETE: [Status; 2] = [Status::ClosingDataConnection, Status::RequestedFileActionOk];

/// Data connection opened by the library or by the server on a chosen port.
enum Channel {
    Library(TransferStream<AsyncRustlsStream>),
    Own(Answer),
}

impl Channel {
    async fn read(&mut self, buffer: &mut BytesMut) -> std::io::Result<usize> {
        match self {
            Self::Library(s) => s.read_buf(buffer).await,
            Self::Own(s) => s.read_buf(buffer).await,
        }
    }

    async fn write(&mut self, data: &[u8]) -> std::io::Result<()> {
        match self {
            Self::Library(s) => s.write_all(data).await,
            Self::Own(s) => s.write_all(data).await,
        }
    }

    /// Closes the connection and waits for the final reply.
    async fn finish(self, control: &mut Control) -> Result<(), FtpError> {
        match self {
            Self::Library(s) => s.finish().await,
            Self::Own(mut s) => {
                let closed = s.shutdown().await;
                drop(s);
                control.read_response_in(&COMPLETE).await?;
                // The server may close its side first after a download.
                closed
                    .or_else(|e| if e.kind() == std::io::ErrorKind::NotConnected { Ok(()) } else { Err(e) })
                    .map_err(FtpError::ConnectionError)
            }
        }
    }
}

/// The control connection stays locked until the transfer ends, because the
/// protocol allows only one operation at a time.
struct FtpSource {
    stream: Option<Channel>,
    control: OwnedMutexGuard<Control>,
    broken: Arc<AtomicBool>,
    path: String,
    /// Present when line endings of the network differ from the local ones.
    endings: Option<Endings>,
}

#[async_trait]
impl Source for FtpSource {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        let Some(stream) = &mut self.stream else { return Ok(None) };
        let mut buffer = BytesMut::with_capacity(CHUNK);
        let read = tokio::time::timeout(STALL, stream.read(&mut buffer))
            .await
            .map_err(std::io::Error::from)
            .and_then(|r| r)
            .map_err(|e| Error::Connection(format!("FTP: {e}").into()))?;
        if read > 0 {
            return Ok(Some(match &mut self.endings {
                Some(endings) => endings.incoming(&buffer).into(),
                None => buffer.freeze(),
            }));
        }
        // Only the final reply tells a complete file from a broken connection.
        if let Some(stream) = self.stream.take() {
            timed(async { stream.finish(&mut self.control).await.map_err(|e| explain(e, &self.path)) }).await?;
        }
        // A carriage return at the very end does not belong to a line ending.
        Ok(self.endings.take().filter(|e| e.after_return).map(|_| Bytes::from_static(b"\r")))
    }
}

impl Drop for FtpSource {
    fn drop(&mut self) {
        // An abandoned transfer leaves replies whose order depends on the
        // server, so the connection is not used again.
        if self.stream.is_some() {
            self.broken.store(true, Ordering::Relaxed);
        }
    }
}

struct FtpSink {
    stream: Channel,
    control: OwnedMutexGuard<Control>,
    broken: Arc<AtomicBool>,
    sessions: Arc<tls::ControlSessions>,
    path: String,
    endings: Option<Endings>,
}

#[async_trait]
impl Sink for FtpSink {
    async fn write(&mut self, data: Bytes) -> Result<()> {
        let data = match &mut self.endings {
            Some(endings) => endings.outgoing(&data).into(),
            None => data,
        };
        let result = tokio::time::timeout(STALL, self.stream.write(&data))
            .await
            .map_err(std::io::Error::from)
            .and_then(|r| r)
            .map_err(|e| Error::Connection(format!("FTP: {e}").into()));
        result.inspect_err(|_| self.broken.store(true, Ordering::Relaxed))
    }

    async fn finish(self: Box<Self>) -> Result<bool> {
        let Self { mut stream, mut control, broken, sessions, path, endings: _ } = *self;
        // An upload never reads content, so new session tickets have to be
        // collected explicitly before the data connection is closed.
        if sessions.exhausted() {
            let mut nothing = BytesMut::with_capacity(1);
            let _ = tokio::time::timeout(TICKET_WAIT, async {
                loop {
                    let read = tokio::time::timeout(Duration::from_millis(10), stream.read(&mut nothing)).await;
                    if !sessions.exhausted() || read.is_ok() {
                        break;
                    }
                }
            })
            .await;
        }
        let result = tokio::time::timeout(STALL, stream.finish(&mut control))
            .await
            .map_err(|_| Error::Connection(msg!("net.no_confirmation")))
            .and_then(|r| r.map_err(|e| explain(e, &path)));
        if result.is_err() {
            broken.store(true, Ordering::Relaxed);
        }
        result.map(|()| false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_endings_survive_splitting_into_chunks() {
        let (mut up, mut down) = (Endings::default(), Endings::default());
        let sent: Vec<u8> = [&b"a\nb\r"[..], b"\nc\r", b"d\n"].iter().flat_map(|c| up.outgoing(c)).collect();
        assert_eq!(sent, b"a\r\nb\r\nc\rd\r\n");
        let got: Vec<u8> = sent.chunks(3).flat_map(|c| down.incoming(c)).collect();
        assert_eq!(got, b"a\nb\nc\rd\n");
        assert!(!down.after_return);
    }

    #[test]
    fn facts_keep_spaces_and_modes() {
        let (_, e) = parse_facts("type=file;size=12;modify=20260102030405.123;UNIX.mode=0644; a; b=c .txt").unwrap();
        assert_eq!((e.name.as_str(), e.size, e.mode), ("a; b=c .txt", 12, Some(0o644)));
        assert_eq!(e.modified.unwrap().to_rfc3339(), "2026-01-02T03:04:05+00:00");
        assert!(parse_facts("type=file;size=x; a").is_none());
    }

    #[test]
    fn unix_and_windows_listings_are_understood() {
        let e = parse_list("-rwsr-x--T 1 u g 1024 Nov  5 2024 mój plik.txt").unwrap();
        assert_eq!((e.name.as_str(), e.size, e.mode), ("mój plik.txt", 1024, Some(0o5750)));
        assert_eq!(parse_list("drwxr-xr-x 2 u g 4096 Nov  5 2024 dir").unwrap().kind, EntryKind::Dir);
        let e = parse_list("04-08-24  03:09PM  8192 plik.txt").unwrap();
        assert_eq!((e.name.as_str(), e.size), ("plik.txt", 8192));
    }
}
