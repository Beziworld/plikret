//! FTP and FTPS.

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, NaiveDateTime, Utc};
use plikret_core::model::{Auth, Entry, EntryKind, Profile, Protocol};
use plikret_core::{Error, Result, msg, path as paths, t};
use suppaftp::list::ListParser;
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream, AsyncRustlsStream, TransferStream};
use suppaftp::types::FileType;
use suppaftp::{FtpError, Mode, Status};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Mutex, MutexGuard, OwnedMutexGuard};

use crate::backend::{Backend, Capabilities, Context, Credentials, Sink, Source, TIMEOUT, tcp, timed};
use crate::sftp::replace_in_steps;
use crate::tls;
use crate::trust::host_id;

const CHUNK: usize = 256 * 1024;
/// A data connection without any progress for this long is considered dead.
const STALL: Duration = Duration::from_secs(60);

/// Longest wait for a session ticket after an upload.
const TICKET_WAIT: Duration = Duration::from_secs(2);

type Control = AsyncRustlsFtpStream;

pub struct Ftp {
    control: Arc<Mutex<Control>>,
    broken: Arc<AtomicBool>,
    sessions: Arc<tls::ControlSessions>,
    mlst: bool,
    mfmt: bool,
    hash: bool,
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
        let stream = tcp(&profile.host, profile.port).await?;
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
        let mut control = opened.map_err(|e| tls.refusal.explain(known.as_ref(), e))?.passive_stream_builder(
            |address: SocketAddr| {
                Box::pin(async move {
                    let connect = tokio::net::TcpStream::connect(address);
                    let stream = tokio::time::timeout(Duration::from_secs(20), connect)
                        .await
                        .map_err(|e| FtpError::ConnectionError(e.into()))?
                        .map_err(FtpError::ConnectionError)?;
                    stream.set_nodelay(true).map_err(FtpError::ConnectionError)?;
                    Ok(stream)
                })
            },
        );
        // Servers behind address translation often announce a private address,
        // so data connections always go to the address of the control one.
        control.set_passive_nat_workaround(true);
        control.set_mode(if peer.is_ipv6() { Mode::ExtendedPassive } else { Mode::Passive });
        timed(async {
            if let Some(label) = &profile.encoding {
                let encoding = encoding_rs::Encoding::for_label(label.as_bytes())
                    .ok_or_else(|| Error::invalid(msg!("net.unknown_encoding", name = label)))?;
                control.set_encoding(Charset(encoding)).await;
            }
            let (user, password) = match (&profile.auth, &secrets.password) {
                (Auth::Anonymous, _) => ("anonymous", "plikret@"),
                (_, Some(password)) => (profile.user.as_str(), password.as_str()),
                (_, None) => return Err(Error::Auth(msg!("net.no_password"))),
            };
            control.login(user, password).await.map_err(|e| match explain(e, &profile.host) {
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
            })
        })
        .await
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
            server_copy: false,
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
        let lines = if self.mlst {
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
        let mut control = self.control.clone().lock_owned().await;
        let position = usize::try_from(offset).map_err(|_| Error::invalid(msg!("net.too_large")))?;
        self.command(path, control.resume_transfer(position)).await?;
        let stream = self.command(path, control.retr_as_stream(path)).await?;
        Ok(Box::new(FtpSource {
            stream: Some(stream),
            _control: control,
            broken: self.broken.clone(),
            path: path.into(),
        }))
    }

    async fn write(&self, path: &str, offset: u64, _size: u64) -> Result<Box<dyn Sink>> {
        let mut control = self.control.clone().lock_owned().await;
        let stream = if offset > 0 {
            // Appending is only equivalent to continuing at the exact end.
            let size = self.command(path, control.size(path)).await?;
            if size as u64 != offset {
                return Err(Error::Conflict(msg!("net.part_length", path)));
            }
            self.command(path, control.append_with_stream(path)).await?
        } else {
            self.command(path, control.put_with_stream(path)).await?
        };
        Ok(Box::new(FtpSink {
            stream,
            _control: control,
            broken: self.broken.clone(),
            sessions: self.sessions.clone(),
            path: path.into(),
        }))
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

    fn is_alive(&self) -> bool {
        !self.broken.load(Ordering::Relaxed) && !self.sessions.exhausted()
    }
}

/// The control connection stays locked until the transfer ends, because the
/// protocol allows only one operation at a time.
struct FtpSource {
    stream: Option<TransferStream<AsyncRustlsStream>>,
    _control: OwnedMutexGuard<Control>,
    broken: Arc<AtomicBool>,
    path: String,
}

#[async_trait]
impl Source for FtpSource {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        let Some(stream) = &mut self.stream else { return Ok(None) };
        let mut buffer = BytesMut::with_capacity(CHUNK);
        let read = tokio::time::timeout(STALL, stream.read_buf(&mut buffer))
            .await
            .map_err(std::io::Error::from)
            .and_then(|r| r)
            .map_err(|e| Error::Connection(format!("FTP: {e}").into()))?;
        if read > 0 {
            return Ok(Some(buffer.freeze()));
        }
        // Only the final reply tells a complete file from a broken connection.
        if let Some(stream) = self.stream.take() {
            timed(async { stream.finish().await.map_err(|e| explain(e, &self.path)) }).await?;
        }
        Ok(None)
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
    stream: TransferStream<AsyncRustlsStream>,
    _control: OwnedMutexGuard<Control>,
    broken: Arc<AtomicBool>,
    sessions: Arc<tls::ControlSessions>,
    path: String,
}

#[async_trait]
impl Sink for FtpSink {
    async fn write(&mut self, data: Bytes) -> Result<()> {
        let result = tokio::time::timeout(STALL, self.stream.write_all(&data))
            .await
            .map_err(std::io::Error::from)
            .and_then(|r| r)
            .map_err(|e| Error::Connection(format!("FTP: {e}").into()));
        result.inspect_err(|_| self.broken.store(true, Ordering::Relaxed))
    }

    async fn finish(self: Box<Self>) -> Result<bool> {
        let Self { mut stream, _control, broken, sessions, path } = *self;
        // An upload never reads content, so new session tickets have to be
        // collected explicitly before the data connection is closed.
        if sessions.exhausted() {
            let mut nothing = [0; 1];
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
        let result = tokio::time::timeout(STALL, stream.finish())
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
