//! Local disk exposed through the common interface.
//!
//! Paths use `/` also on Windows, for example `C:/Projekty`. The root `/`
//! lists available drives there.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use bytes::{Bytes, BytesMut};
use chrono::{DateTime, Utc};
use plikret_core::model::{Entry, EntryKind};
use plikret_core::{Error, Result, msg, path as paths};
use sha2::{Digest, Sha256};
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::backend::{Backend, Capabilities, Sink, Source};

const CHUNK: usize = 256 * 1024;

pub struct Local;

/// Converts a native path to the form used by the interface.
pub fn from_native(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").map(str::to_owned).unwrap_or(text);
    if text.len() == 2 && text.ends_with(':') { format!("{text}/") } else { text }
}

pub fn to_native(path: &str) -> PathBuf {
    if !cfg!(windows) {
        return PathBuf::from(path);
    }
    let mut path = path.replace('/', "\\");
    // A drive alone would mean the current directory on it.
    if path.len() == 2 && path.ends_with(':') {
        path.push('\\');
    }
    PathBuf::from(path)
}

fn entry(name: String, meta: &std::fs::Metadata) -> Entry {
    let kind = if meta.is_symlink() {
        EntryKind::Symlink
    } else if meta.is_dir() {
        EntryKind::Dir
    } else if meta.is_file() {
        EntryKind::File
    } else {
        EntryKind::Other
    };
    #[cfg(unix)]
    let mode = Some(std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o7777);
    #[cfg(not(unix))]
    let mode = None;
    Entry {
        name,
        kind,
        size: if kind == EntryKind::File { meta.len() } else { 0 },
        modified: meta.modified().ok().map(DateTime::<Utc>::from),
        mode,
        version: None,
    }
}

fn explain(e: std::io::Error, path: &str) -> Error {
    match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(path.into()),
        std::io::ErrorKind::PermissionDenied => Error::Denied(path.into()),
        std::io::ErrorKind::StorageFull => Error::Denied(msg!("local.full", path)),
        std::io::ErrorKind::AlreadyExists => Error::Conflict(msg!("transfer.exists", path)),
        _ => Error::Io(std::io::Error::new(e.kind(), format!("{path}: {e}"))),
    }
}

/// Checks the final component before it is created on disk.
fn check_new(path: &str) -> Result<()> {
    let name = paths::file_name(path);
    if cfg!(windows) { paths::check_windows_name(name) } else { paths::check_name(name) }
}

#[async_trait]
impl Backend for Local {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            text: false,
            resume_upload: true,
            modes: cfg!(unix),
            set_modified: true,
            server_copy: true,
            checksum: true,
            atomic_upload: false,
            resume_parts: false,
        }
    }

    async fn home(&self) -> Result<String> {
        let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"));
        Ok(home.map_or_else(|| "/".into(), |h| from_native(Path::new(&h))))
    }

    async fn list(&self, path: &str) -> Result<Vec<Entry>> {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || {
            if cfg!(windows) && path == "/" {
                return Ok(drives());
            }
            // Directory metadata comes with the listing, so one blocking task
            // is much faster than separate asynchronous calls.
            let mut out = Vec::new();
            for item in std::fs::read_dir(to_native(&path)).map_err(|e| explain(e, &path))? {
                let item = item.map_err(|e| explain(e, &path))?;
                let name = item.file_name().to_string_lossy().into_owned();
                match item.metadata() {
                    Ok(meta) => out.push(entry(name, &meta)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => out.push(Entry {
                        name,
                        kind: EntryKind::Other,
                        size: 0,
                        modified: None,
                        mode: None,
                        version: None,
                    }),
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| Error::Io(e.into()))?
    }

    async fn stat(&self, path: &str) -> Result<Option<Entry>> {
        match fs::symlink_metadata(to_native(path)).await {
            Ok(meta) => Ok(Some(entry(paths::file_name(path).to_owned(), &meta))),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(None),
            Err(e) => Err(explain(e, path)),
        }
    }

    async fn read(&self, path: &str, offset: u64) -> Result<Box<dyn Source>> {
        let mut file = File::open(to_native(path)).await.map_err(|e| explain(e, path))?;
        file.set_max_buf_size(CHUNK);
        if offset > 0 {
            file.seek(SeekFrom::Start(offset)).await?;
        }
        Ok(Box::new(LocalSource(file)))
    }

    async fn write(&self, path: &str, offset: u64, _size: u64) -> Result<Box<dyn Sink>> {
        check_new(path)?;
        let mut options = File::options();
        options.write(true).create(true).truncate(offset == 0);
        let mut file = options.open(to_native(path)).await.map_err(|e| explain(e, path))?;
        file.set_max_buf_size(CHUNK);
        if offset > 0 {
            file.set_len(offset).await?;
            file.seek(SeekFrom::Start(offset)).await?;
        }
        Ok(Box::new(LocalSink(file)))
    }

    async fn mkdir(&self, path: &str) -> Result<()> {
        check_new(path)?;
        fs::create_dir(to_native(path)).await.map_err(|e| explain(e, path))
    }

    async fn remove_file(&self, path: &str) -> Result<()> {
        fs::remove_file(to_native(path)).await.map_err(|e| explain(e, path))
    }

    async fn remove_dir(&self, path: &str) -> Result<()> {
        fs::remove_dir(to_native(path)).await.map_err(|e| explain(e, path))
    }

    async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        check_new(to)?;
        let same = from.eq_ignore_ascii_case(to);
        if !replace && !same && self.stat(to).await?.is_some() {
            return Err(Error::Conflict(msg!("transfer.exists", path = to)));
        }
        fs::rename(to_native(from), to_native(to)).await.map_err(|e| explain(e, from))
    }

    #[cfg(unix)]
    async fn set_mode(&self, path: &str, mode: u32) -> Result<()> {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).await.map_err(|e| explain(e, path))
    }

    async fn set_modified(&self, path: &str, time: DateTime<Utc>) -> Result<()> {
        let native = to_native(path);
        let file = std::fs::File::options().write(true).open(native).map_err(|e| explain(e, path))?;
        file.set_modified(time.into()).map_err(|e| explain(e, path))
    }

    async fn sha256(&self, path: &str) -> Result<Option<String>> {
        let mut source = self.read(path, 0).await?;
        let mut hash = Sha256::new();
        while let Some(chunk) = source.next().await? {
            hash.update(&chunk);
        }
        Ok(Some(hex::encode(hash.finalize())))
    }

    async fn copy(&self, from: &str, to: &str) -> Result<bool> {
        check_new(to)?;
        fs::copy(to_native(from), to_native(to)).await.map_err(|e| explain(e, from))?;
        Ok(true)
    }
}

fn drives() -> Vec<Entry> {
    (b'A'..=b'Z')
        .map(|c| format!("{}:", char::from(c)))
        .filter(|d| Path::new(&format!("{d}\\")).exists())
        .map(|name| Entry { name, kind: EntryKind::Dir, size: 0, modified: None, mode: None, version: None })
        .collect()
}

struct LocalSource(File);

#[async_trait]
impl Source for LocalSource {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        let mut buffer = BytesMut::with_capacity(CHUNK);
        Ok((self.0.read_buf(&mut buffer).await? > 0).then(|| buffer.freeze()))
    }
}

struct LocalSink(File);

#[async_trait]
impl Sink for LocalSink {
    async fn write(&mut self, data: Bytes) -> Result<()> {
        self.0.write_all(&data).await.map_err(|e| explain(e, "zapis"))
    }

    async fn finish(mut self: Box<Self>) -> Result<bool> {
        self.0.flush().await?;
        self.0.sync_data().await?;
        Ok(false)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn a_drive_means_its_main_directory() {
        assert_eq!(to_native("D:"), PathBuf::from("D:\\"));
        assert_eq!(to_native("D:/"), PathBuf::from("D:\\"));
        assert_eq!(to_native("D:/www"), PathBuf::from("D:\\www"));
    }
}
