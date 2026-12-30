//! Encrypted copies of sites with many versions in one directory.
//!
//! The content of every file is stored once, under a name computed from the
//! content and a secret key, so an unchanged file takes no space in later
//! versions. A version is a list of files and becomes visible only when all
//! of its content is already on the disk.
//!
//! ```text
//! plikret-copies.json   parameters of the password and the wrapped key
//! objects/ab/abcd…      content of files
//! versions/…            lists of files
//! ```

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::STANDARD as B64};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use chrono::{DateTime, Utc};
use flate2::Compression;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::location::write_atomic;
use crate::model::{Entry, EntryKind};
use crate::sync::check_password;
use crate::vault::{Key, Sealed, derive, open, random, seal};
use crate::{Error, Result, path as paths};

const HEAD: &str = "plikret-copies.json";
const NAME: &str = "plikret-copies";
const FORMAT: u32 = 1;
const CONTEXT: &[u8] = b"plikret-copies-1";
const MAGIC: &[u8; 8] = b"PLKCOPY1";
/// Plain bytes sealed together.
const CHUNK: usize = 64 * 1024;
const TAG: usize = 16;
/// Extension of damaged content that is no longer used.
const ASIDE: &str = "damaged";
/// Largest list of files read into memory.
const MAX_LIST: u64 = 2 * 1024 * 1024 * 1024;

type Digest = Hmac<Sha256>;

/// Called with the number of processed bytes; an error stops the work.
pub type Tick<'a> = &'a (dyn Fn(u64) -> Result<()> + Sync);

#[derive(Serialize, Deserialize)]
struct Head {
    format: String,
    version: u32,
    salt: String,
    memory_kib: u32,
    iterations: u32,
    lanes: u32,
    /// Random key of the content, sealed with the key from the password.
    key: Sealed,
}

/// Stored content of one file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Object {
    pub id: String,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub path: String,
    #[serde(flatten)]
    pub entry: Entry,
    /// Present for files.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object: Option<Object>,
}

/// Copy of a database made together with the files.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dump {
    pub name: String,
    pub object: Object,
}

/// State of a site at one moment.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Version {
    pub id: String,
    pub created: DateTime<Utc>,
    /// Task that made the copy.
    pub task: String,
    /// Copied directory with the name of its server.
    pub source: String,
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub databases: Vec<Dump>,
    /// Paths that could not be copied. Such a version never replaces a complete one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

impl Version {
    pub fn new(task: &str, source: String) -> Self {
        let created = Utc::now();
        let id = format!("{}-{}", created.format("%Y%m%d-%H%M%S"), &Uuid::new_v4().simple().to_string()[..8]);
        Self { id, created, task: task.into(), source, items: vec![], databases: vec![], missing: vec![] }
    }

    pub fn objects(&self) -> impl Iterator<Item = &Object> {
        self.items.iter().filter_map(|i| i.object.as_ref()).chain(self.databases.iter().map(|d| &d.object))
    }

    pub fn files(&self) -> usize {
        self.items.iter().filter(|i| i.object.is_some()).count()
    }

    pub fn bytes(&self) -> u64 {
        self.objects().map(|o| o.size).sum()
    }

    pub fn is_complete(&self) -> bool {
        self.missing.is_empty()
    }
}

/// Opened directory with copies.
pub struct Archive {
    root: PathBuf,
    content: Key,
    names: Zeroizing<[u8; 32]>,
}

/// Prevents two programs from changing the same directory.
pub struct Lock(#[allow(dead_code)] File);

/// Names in a version that were not restored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Unrestored {
    /// This system cannot store such a name, or another entry has it already.
    pub names: Vec<String>,
    /// The stored content is damaged or missing.
    pub damaged: Vec<String>,
}

impl Unrestored {
    pub fn is_empty(&self) -> bool {
        self.names.is_empty() && self.damaged.is_empty()
    }
}

/// Time of a version read from its name; `None` for any other file, for
/// example a duplicate created by a cloud program.
pub fn moment(id: &str) -> Option<DateTime<Utc>> {
    let (time, rest) = id.split_at_checked(15)?;
    let rest = rest.strip_prefix('-')?;
    if rest.len() != 8 || !rest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    chrono::NaiveDateTime::parse_from_str(time, "%Y%m%d-%H%M%S").ok().map(|t| t.and_utc())
}

/// Whether something else occupies the place of a restored entry.
fn is_occupied(path: &Path, root: &Path) -> bool {
    path.symlink_metadata().is_ok()
        || path.ancestors().skip(1).take_while(|p| *p != root).any(|p| p.exists() && !p.is_dir())
}

fn damaged() -> Error {
    Error::Integrity(msg!("archive.damaged"))
}

fn part(master: &[u8], purpose: &[u8]) -> [u8; 32] {
    let mut mac = <Digest as Mac>::new_from_slice(master).expect("HMAC accepts keys of any length");
    mac.update(purpose);
    mac.finalize().into_bytes().into()
}

/// Whether the directory already holds copies.
pub fn exists(root: &Path) -> bool {
    root.join(HEAD).is_file()
}

impl Archive {
    /// Opens the copies in a directory, or prepares an empty one for them.
    pub fn open_or_create(root: &Path, password: &str) -> Result<Self> {
        if exists(root) { Self::open(root, password) } else { Self::create(root, password) }
    }

    fn create(root: &Path, password: &str) -> Result<Self> {
        check_password(password)?;
        fs::create_dir_all(root)?;
        if fs::read_dir(root)?.next().is_some() {
            return Err(Error::Conflict(msg!("archive.not_empty", path = root.display())));
        }
        let salt: [u8; 16] = random()?;
        let master = Zeroizing::new(random::<32>()?);
        let (memory_kib, iterations, lanes) = (64 * 1024, 3, 1);
        let wrapping = derive(password, &salt, memory_kib, iterations, lanes)?;
        let head = Head {
            format: NAME.into(),
            version: FORMAT,
            salt: B64.encode(salt),
            memory_kib,
            iterations,
            lanes,
            key: seal(&wrapping, CONTEXT, &*master)?,
        };
        for name in ["objects", "versions"] {
            fs::create_dir_all(root.join(name))?;
        }
        write_atomic(&root.join(HEAD), &serde_json::to_vec_pretty(&head)?)?;
        Ok(Self::with(root, &*master))
    }

    pub fn open(root: &Path, password: &str) -> Result<Self> {
        let text = fs::read(root.join(HEAD)).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => Error::NotFound(msg!("archive.none", path = root.display())),
            _ => e.into(),
        })?;
        let head: Head = serde_json::from_slice(&text).map_err(|_| damaged())?;
        if head.format != NAME || head.version != FORMAT {
            return Err(Error::invalid(msg!("archive.newer", version = head.version)));
        }
        let salt = B64.decode(&head.salt).map_err(|_| damaged())?;
        let wrapping = derive(password, &salt, head.memory_kib, head.iterations, head.lanes)?;
        let master = open(&wrapping, CONTEXT, &head.key).map_err(|_| Error::Auth(msg!("archive.wrong_password")))?;
        Ok(Self::with(root, &Zeroizing::new(master)))
    }

    fn with(root: &Path, master: &[u8]) -> Self {
        Self {
            root: root.to_owned(),
            content: Key(part(master, b"content")),
            names: Zeroizing::new(part(master, b"names")),
        }
    }

    pub fn lock(&self) -> Result<Lock> {
        let file = File::options().create(true).truncate(false).write(true).open(self.root.join("lock"))?;
        match file.try_lock() {
            Ok(()) => Ok(Lock(file)),
            Err(TryLockError::WouldBlock) => Err(Error::Conflict(msg!("archive.busy"))),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    /// Takes the directory for reading, so nothing is removed meanwhile. A
    /// medium that cannot be written has no other user to wait for.
    fn lock_for_reading(&self) -> Result<Option<Lock>> {
        match self.lock() {
            Ok(lock) => Ok(Some(lock)),
            Err(e @ Error::Conflict(_)) => Err(e),
            Err(_) => Ok(None),
        }
    }

    fn object(&self, id: &str) -> Result<PathBuf> {
        if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(damaged());
        }
        Ok(self.root.join("objects").join(&id[..2]).join(id))
    }

    pub fn has(&self, object: &Object) -> bool {
        self.object(&object.id).is_ok_and(|p| p.is_file())
    }

    /// Starts storing the content of a file.
    pub fn writer(&self) -> Result<Writer<'_>> {
        let path = self.root.join("objects").join(format!("new-{}", Uuid::new_v4().simple()));
        let file = BufWriter::new(File::create_new(&path)?);
        let sealer = Sealer::new(&self.content, file)?;
        let mac = <Digest as Mac>::new_from_slice(&*self.names).expect("HMAC accepts keys of any length");
        let packer = DeflateEncoder::new(sealer, Compression::fast());
        Ok(Writer { archive: self, path, packer: Some(packer), mac, size: 0 })
    }

    /// Copies stored content and checks every byte of it.
    pub fn read(&self, object: &Object, out: &mut dyn Write, tick: Tick<'_>) -> Result<()> {
        let file = File::open(self.object(&object.id)?).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => damaged(),
            _ => e.into(),
        })?;
        let mut unpacker = DeflateDecoder::new(Opener::new(&self.content, BufReader::new(file))?);
        let mut mac = <Digest as Mac>::new_from_slice(&*self.names).expect("HMAC accepts keys of any length");
        let (mut buffer, mut size) = (vec![0; CHUNK], 0_u64);
        loop {
            let n = match unpacker.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::InvalidInput) => {
                    return Err(damaged());
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Err(damaged()),
                Err(e) => return Err(e.into()),
            };
            size += n as u64;
            if size > object.size {
                return Err(damaged());
            }
            mac.update(&buffer[..n]);
            out.write_all(&buffer[..n])?;
            tick(n as u64)?;
        }
        if size != object.size || hex::encode(mac.finalize().into_bytes()) != object.id {
            return Err(damaged());
        }
        Ok(())
    }

    /// Reads stored content. Damaged content is set aside, so the next copy
    /// reads the file from its source again instead of relying on it.
    fn read_or_set_aside(&self, object: &Object, out: &mut dyn Write, tick: Tick<'_>) -> Result<()> {
        let result = self.read(object, out, tick);
        if matches!(result, Err(Error::Integrity(_)))
            && let Ok(path) = self.object(&object.id)
        {
            let _ = fs::rename(&path, path.with_extension(ASIDE));
        }
        result
    }

    /// Makes a version visible. Its content has to be stored already.
    pub fn commit(&self, version: &Version) -> Result<()> {
        let mut data = Vec::new();
        let mut packer = DeflateEncoder::new(Sealer::new(&self.content, &mut data)?, Compression::fast());
        serde_json::to_writer(&mut packer, version)?;
        packer.finish()?.finish()?;
        write_atomic(&self.version_path(&version.id)?, &data)
    }

    fn version_path(&self, id: &str) -> Result<PathBuf> {
        paths::check_windows_name(id)?;
        Ok(self.root.join("versions").join(id))
    }

    /// Names of the versions, newest first.
    pub fn list(&self) -> Result<Vec<String>> {
        let mut names = Vec::new();
        for item in fs::read_dir(self.root.join("versions"))? {
            let name = item?.file_name().to_string_lossy().into_owned();
            if moment(&name).is_some() {
                names.push(name);
            }
        }
        names.sort_by(|a, b| b.cmp(a));
        Ok(names)
    }

    pub fn version(&self, id: &str) -> Result<Version> {
        let file = File::open(self.version_path(id)?).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => Error::NotFound(msg!("archive.no_version", id)),
            _ => e.into(),
        })?;
        let unpacker = DeflateDecoder::new(Opener::new(&self.content, BufReader::new(file))?);
        let version: Version =
            serde_json::from_reader(BufReader::new(unpacker.take(MAX_LIST))).map_err(|_| damaged())?;
        if version.id == id { Ok(version) } else { Err(damaged()) }
    }

    /// Chosen version, or the newest one.
    pub fn find(&self, id: Option<&str>) -> Result<Version> {
        match id {
            Some(id) => self.version(id),
            None => match self.list()?.first() {
                Some(id) => self.version(id),
                None => Err(Error::NotFound(msg!("archive.empty"))),
            },
        }
    }

    /// Removes old versions made by the same task from the same source as
    /// `made`, and content that no version needs.
    ///
    /// The newest version and the newest complete one always stay. Nothing is
    /// removed when any list cannot be read, because its content would be
    /// unknown.
    pub fn prune(&self, _lock: &Lock, made: &Version, keep: usize, limit: Option<u64>) -> Result<usize> {
        let versions = self.list()?.iter().map(|id| self.version(id)).collect::<Result<Vec<_>>>()?;
        let (own, others): (Vec<_>, Vec<_>) =
            versions.iter().partition(|v| v.task == made.task && v.source == made.source);
        let mut used: BTreeSet<String> = others.iter().flat_map(|v| v.objects()).map(|o| o.id.clone()).collect();
        let complete = own.iter().position(|v| v.is_complete());
        let is_kept = |i: usize| i == 0 || Some(i) == complete;
        // Content of the versions that stay anyway takes the space first.
        let order = (0..own.len()).filter(|i| is_kept(*i)).chain((0..own.len()).filter(|i| !is_kept(*i)));
        let (mut bytes, mut full) = (0_u64, false);
        let mut removed = Vec::new();
        for i in order {
            let mut added = 0;
            let mut new = BTreeSet::new();
            for object in own[i].objects().filter(|o| !used.contains(&o.id)) {
                if new.insert(object.id.clone()) {
                    added += fs::metadata(self.object(&object.id)?).map_or(0, |m| m.len());
                }
            }
            // Versions older than one that does not fit are removed too.
            full |= !is_kept(i) && (i >= keep || limit.is_some_and(|l| bytes + added > l));
            if full {
                removed.push(&own[i].id);
                continue;
            }
            bytes += added;
            used.extend(new);
        }
        for id in &removed {
            fs::remove_file(self.version_path(id)?)?;
        }
        self.sweep(&used)?;
        Ok(removed.len())
    }

    fn sweep(&self, used: &BTreeSet<String>) -> Result<()> {
        for item in fs::read_dir(self.root.join("objects"))? {
            let item = item?;
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with("new-") {
                fs::remove_file(item.path())?;
            } else if name.len() == 2 && item.file_type()?.is_dir() {
                for object in fs::read_dir(item.path())? {
                    let object = object?;
                    let name = object.file_name().to_string_lossy().into_owned();
                    let id = name.strip_suffix(&format!(".{ASIDE}")).unwrap_or(&name);
                    if id.len() == 64 && !used.contains(id) {
                        fs::remove_file(object.path())?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Reads the whole content of a version without writing it anywhere and
    /// returns names of the entries with damaged content.
    pub fn check(&self, version: &Version, tick: Tick<'_>) -> Result<Vec<String>> {
        let _lock = self.lock_for_reading()?;
        let mut bad = BTreeSet::new();
        for object in version.objects().collect::<BTreeSet<_>>() {
            match self.read_or_set_aside(object, &mut io::sink(), tick) {
                Err(Error::Integrity(_)) => _ = bad.insert(&object.id),
                other => other?,
            }
        }
        let files = version.items.iter().filter_map(|i| Some((&i.path, i.object.as_ref()?)));
        let all = files.chain(version.databases.iter().map(|d| (&d.name, &d.object)));
        Ok(all.filter(|(_, o)| bad.contains(&o.id)).map(|(name, _)| name.clone()).collect())
    }

    /// Writes a version into a new directory. Files go to `files`, databases
    /// to `databases`. One bad entry does not stop the others.
    pub fn restore(&self, version: &Version, into: &Path, tick: Tick<'_>) -> Result<Unrestored> {
        let _lock = self.lock_for_reading()?;
        fs::create_dir_all(into)?;
        if fs::read_dir(into)?.next().is_some() {
            return Err(Error::Conflict(msg!("archive.not_empty", path = into.display())));
        }
        let files = into.join("files");
        fs::create_dir(&files)?;
        let mut left = Unrestored::default();
        for item in &version.items {
            let allowed =
                |part: &str| if cfg!(windows) { paths::check_windows_name(part) } else { paths::check_name(part) };
            if item.path.split('/').any(|part| allowed(part).is_err()) {
                left.names.push(item.path.clone());
                continue;
            }
            let path = files.join(&item.path);
            match (&item.object, item.entry.kind) {
                (Some(object), _) => {
                    // Two names that differ only in the case of letters.
                    if is_occupied(&path, &files) {
                        left.names.push(item.path.clone());
                        continue;
                    }
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent)?;
                    }
                    if !self.write_to(object, &path, tick)? {
                        left.damaged.push(item.path.clone());
                        continue;
                    }
                    if let Some(time) = item.entry.modified {
                        let _ = File::options().write(true).open(&path).and_then(|f| f.set_modified(time.into()));
                    }
                }
                (None, EntryKind::Dir) if path.is_dir() || !is_occupied(&path, &files) => fs::create_dir_all(&path)?,
                _ => left.names.push(item.path.clone()),
            }
        }
        for dump in &version.databases {
            if paths::check_windows_name(&dump.name).is_err() {
                left.names.push(dump.name.clone());
                continue;
            }
            let directory = into.join("databases");
            fs::create_dir_all(&directory)?;
            // Databases of two accounts may have the same name.
            let numbered = (2..).map(|n| directory.join(format!("{n}-{}", dump.name)));
            let path = std::iter::once(directory.join(&dump.name)).chain(numbered).find(|p| !p.exists());
            if !self.write_to(&dump.object, &path.ok_or_else(damaged)?, tick)? {
                left.damaged.push(dump.name.clone());
            }
        }
        Ok(left)
    }

    /// Creates a file and returns whether its content was right. A file that
    /// could not be restored completely does not stay.
    fn write_to(&self, object: &Object, path: &Path, tick: Tick<'_>) -> Result<bool> {
        let mut out = BufWriter::new(File::create_new(path)?);
        let result = self.read_or_set_aside(object, &mut out, tick).and_then(|()| Ok(out.flush()?));
        if result.is_ok() {
            return Ok(true);
        }
        // Closed without writing the rest.
        drop(out.into_parts());
        fs::remove_file(path)?;
        match result {
            Err(Error::Integrity(_)) => Ok(false),
            other => other.map(|()| false),
        }
    }
}

/// Content of a file on its way to the archive.
pub struct Writer<'a> {
    archive: &'a Archive,
    path: PathBuf,
    packer: Option<DeflateEncoder<Sealer<'a, BufWriter<File>>>>,
    mac: Digest,
    size: u64,
}

impl Writer<'_> {
    pub fn add(&mut self, data: &[u8]) -> Result<()> {
        self.mac.update(data);
        self.size += data.len() as u64;
        Ok(self.packer.as_mut().ok_or_else(damaged)?.write_all(data)?)
    }

    /// Gives the content its name. Content stored before is not repeated.
    pub fn finish(mut self) -> Result<Object> {
        let packer = self.packer.take().ok_or_else(damaged)?;
        let file = packer.finish()?.finish()?.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()?;
        drop(file);
        let object = Object { id: hex::encode(self.mac.clone().finalize().into_bytes()), size: self.size };
        let target = self.archive.object(&object.id)?;
        if !target.is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(&self.path, &target)?;
        }
        Ok(object)
    }
}

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        // The file has to be closed before it is removed. After a success it is gone.
        self.packer = None;
        let _ = fs::remove_file(&self.path);
    }
}

fn nonce(prefix: &[u8; 16], number: u64, last: bool) -> XNonce {
    let mut nonce = [0; 24];
    nonce[..16].copy_from_slice(prefix);
    // The highest bit marks the end, so a shortened file does not open.
    nonce[16..].copy_from_slice(&(number | (u64::from(last) << 63)).to_be_bytes());
    nonce.into()
}

/// Seals a stream in numbered chunks.
struct Sealer<'a, W: Write> {
    key: &'a Key,
    prefix: [u8; 16],
    number: u64,
    waiting: Vec<u8>,
    out: W,
}

impl<'a, W: Write> Sealer<'a, W> {
    fn new(key: &'a Key, mut out: W) -> Result<Self> {
        let prefix = random()?;
        out.write_all(MAGIC)?;
        out.write_all(&prefix)?;
        Ok(Self { key, prefix, number: 0, waiting: Vec::with_capacity(CHUNK), out })
    }

    fn seal(&mut self, last: bool) -> io::Result<()> {
        let payload = Payload { msg: &self.waiting, aad: CONTEXT };
        let sealed = XChaCha20Poly1305::new((&self.key.0).into())
            .encrypt(&nonce(&self.prefix, self.number, last), payload)
            .map_err(|_| io::Error::other("encryption"))?;
        self.number += 1;
        self.waiting.clear();
        self.out.write_all(&sealed)
    }

    fn finish(mut self) -> io::Result<W> {
        self.seal(true)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

impl<W: Write> Write for Sealer<'_, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        // A full chunk waits, because it may turn out to be the last one.
        if self.waiting.len() == CHUNK {
            self.seal(false)?;
        }
        let n = data.len().min(CHUNK - self.waiting.len());
        self.waiting.extend_from_slice(&data[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Opens a stream sealed in chunks.
struct Opener<'a, R: Read> {
    key: &'a Key,
    prefix: [u8; 16],
    number: u64,
    chunk: Vec<u8>,
    at: usize,
    ended: bool,
    input: R,
}

impl<'a, R: Read> Opener<'a, R> {
    fn new(key: &'a Key, mut input: R) -> Result<Self> {
        let (mut magic, mut prefix) = ([0; 8], [0; 16]);
        input.read_exact(&mut magic).and_then(|()| input.read_exact(&mut prefix)).map_err(|_| damaged())?;
        if &magic != MAGIC {
            return Err(damaged());
        }
        Ok(Self { key, prefix, number: 0, chunk: Vec::new(), at: 0, ended: false, input })
    }

    fn next(&mut self) -> io::Result<()> {
        let mut sealed = Vec::with_capacity(CHUNK + TAG);
        (&mut self.input).take((CHUNK + TAG) as u64).read_to_end(&mut sealed)?;
        let cipher = XChaCha20Poly1305::new((&self.key.0).into());
        let open = |last| {
            let payload = Payload { msg: &sealed, aad: CONTEXT };
            cipher.decrypt(&nonce(&self.prefix, self.number, last), payload)
        };
        self.chunk = match open(false) {
            Ok(chunk) => chunk,
            Err(_) => {
                self.ended = true;
                open(true).map_err(|_| io::ErrorKind::InvalidData)?
            }
        };
        (self.at, self.number) = (0, self.number + 1);
        Ok(())
    }
}

impl<R: Read> Read for Opener<'_, R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.at == self.chunk.len() {
            if self.ended {
                return Ok(0);
            }
            self.next()?;
        }
        let n = out.len().min(self.chunk.len() - self.at);
        out[..n].copy_from_slice(&self.chunk[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PASSWORD: &str = "długie hasło kopii";

    fn quiet(_: u64) -> Result<()> {
        Ok(())
    }

    fn store(archive: &Archive, data: &[u8]) -> Object {
        let mut w = archive.writer().unwrap();
        data.chunks(10_000).for_each(|c| w.add(c).unwrap());
        w.finish().unwrap()
    }

    fn version(archive: &Archive, day: u32, files: &[(&str, &[u8])]) -> Version {
        let mut v = Version::new("zadanie", "serwer: /www".into());
        v.id = format!("202601{day:02}-000000-aaaaaaaa");
        for (path, data) in files {
            let entry = Entry {
                name: paths::file_name(path).into(),
                kind: EntryKind::File,
                size: data.len() as u64,
                modified: None,
                mode: None,
                version: None,
            };
            v.items.push(Item { path: (*path).into(), entry, object: Some(store(archive, data)) });
        }
        archive.commit(&v).unwrap();
        v
    }

    fn noise(n: usize) -> Vec<u8> {
        let mut x = 1_u32;
        let mut next = || {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (x >> 24) as u8
        };
        (0..n).map(|_| next()).collect()
    }

    #[test]
    fn content_of_every_length_comes_back_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open_or_create(dir.path(), PASSWORD).unwrap();
        for n in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK] {
            let data = noise(n);
            let object = store(&archive, &data);
            let mut out = Vec::new();
            archive.read(&object, &mut out, &quiet).unwrap();
            assert!(out == data, "{n}");
        }
        // The names and the content are not visible on the disk.
        let v = version(&archive, 1, &[("tajny-katalog/a.txt", b"tajna tresc")]);
        let raw = fs::read(archive.version_path(&v.id).unwrap()).unwrap();
        assert!(!raw.windows(5).any(|w| w == b"tajny"));
        drop(archive);
        assert!(matches!(Archive::open(dir.path(), "inne długie hasło"), Err(Error::Auth(_))));
        assert_eq!(Archive::open(dir.path(), PASSWORD).unwrap().find(None).unwrap(), v);
    }

    #[test]
    fn a_damaged_or_shortened_file_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open_or_create(dir.path(), PASSWORD).unwrap();
        let object = store(&archive, &noise(2 * CHUNK));
        let path = archive.object(&object.id).unwrap();
        let good = fs::read(&path).unwrap();
        let mut changed = good.clone();
        changed[5000] ^= 1;
        for bad in [&changed[..], &good[..good.len() - 1], &good[..24 + CHUNK + TAG], &[]] {
            fs::write(&path, bad).unwrap();
            assert!(matches!(archive.read(&object, &mut io::sink(), &quiet), Err(Error::Integrity(_))));
        }
    }

    #[test]
    fn old_versions_go_away_with_their_own_content_only() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open_or_create(dir.path(), PASSWORD).unwrap();
        let first = version(&archive, 1, &[("a", b"wspolna"), ("b", b"stara")]);
        let second = version(&archive, 2, &[("a", b"wspolna"), ("b", b"nowa")]);
        let mut broken = version(&archive, 3, &[("a", b"wspolna")]);
        broken.missing.push("b".into());
        archive.commit(&broken).unwrap();
        let lock = archive.lock().unwrap();
        assert!(matches!(archive.lock(), Err(Error::Conflict(_))));

        // An incomplete version does not push out the last complete one.
        assert_eq!(archive.prune(&lock, &broken, 1, None).unwrap(), 1);
        assert_eq!(archive.list().unwrap(), [broken.id.clone(), second.id.clone()]);
        assert!(archive.check(&second, &quiet).is_err(), "nobody reads while copies are being changed");
        drop(lock);
        assert!(archive.check(&second, &quiet).unwrap().is_empty());
        let lock = archive.lock().unwrap();
        assert!(!archive.has(first.items[1].object.as_ref().unwrap()));

        // The limit of space cannot remove everything.
        let last = version(&archive, 4, &[("c", &noise(5000))]);
        assert_eq!(archive.prune(&lock, &last, 10, Some(10)).unwrap(), 2);
        assert_eq!(archive.list().unwrap().len(), 1);
        // A duplicate made by a cloud program is not a version.
        fs::write(archive.root.join("versions").join(format!("{} (1)", last.id)), b"?").unwrap();
        assert_eq!(archive.prune(&lock, &last, 1, None).unwrap(), 0);
        fs::write(archive.version_path("20260101-000000-bbbbbbbb").unwrap(), b"?").unwrap();
        assert!(archive.prune(&lock, &last, 1, None).is_err());
    }

    #[test]
    fn tasks_that_share_a_directory_keep_their_own_versions() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open_or_create(dir.path(), PASSWORD).unwrap();
        let mut other = version(&archive, 1, &[("a", b"inna strona")]);
        other.source = "inny: /www".into();
        archive.commit(&other).unwrap();
        let mut made = other.clone();
        for day in 2..5 {
            made = version(&archive, day, &[("a", format!("{day}").as_bytes())]);
        }
        let lock = archive.lock().unwrap();
        assert_eq!(archive.prune(&lock, &made, 1, Some(1)).unwrap(), 2);
        drop(lock);
        assert_eq!(archive.list().unwrap(), [made.id.clone(), other.id.clone()]);
        assert!(archive.check(&other, &quiet).unwrap().is_empty());
    }

    #[test]
    fn incomplete_versions_do_not_fill_the_disk() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open_or_create(dir.path(), PASSWORD).unwrap();
        let first = version(&archive, 1, &[("a", b"1")]);
        let mut made = first.clone();
        for day in 2..8 {
            made = version(&archive, day, &[("a", format!("{day}").as_bytes())]);
            made.missing.push("b".into());
            archive.commit(&made).unwrap();
        }
        let lock = archive.lock().unwrap();
        archive.prune(&lock, &made, 3, None).unwrap();
        let list = archive.list().unwrap();
        assert_eq!((list.len(), list.last()), (4, Some(&first.id)), "the complete version stays");
    }

    #[test]
    fn damaged_content_is_reported_and_stored_again() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open_or_create(&dir.path().join("kopie"), PASSWORD).unwrap();
        let v = version(&archive, 1, &[("a", b"pierwszy"), ("b", b"drugi")]);
        let object = v.items[0].object.clone().unwrap();
        fs::write(archive.object(&object.id).unwrap(), b"zepsute").unwrap();
        let into = dir.path().join("odtworzone");
        let left = archive.restore(&v, &into, &quiet).unwrap();
        assert_eq!((left.damaged, left.names.len()), (vec!["a".to_owned()], 0));
        assert!(!into.join("files/a").exists());
        assert_eq!(fs::read(into.join("files/b")).unwrap(), b"drugi");
        assert!(!archive.has(&object), "the next copy has to read the file again");
        assert_eq!(store(&archive, b"pierwszy"), object);
        assert!(archive.check(&v, &quiet).unwrap().is_empty());
    }

    #[test]
    fn a_version_is_restored_only_into_an_empty_directory() {
        let dir = tempfile::tempdir().unwrap();
        let archive = Archive::open_or_create(&dir.path().join("kopie"), PASSWORD).unwrap();
        let mut v = version(&archive, 1, &[("www/a.txt", b"tresc"), ("../zly", b"x"), ("con", b"y")]);
        for text in ["SELECT 1;", "SELECT 2;"] {
            v.databases.push(Dump { name: "sklep.sql".into(), object: store(&archive, text.as_bytes()) });
        }
        // A file that takes the place of a directory needed later.
        let extra = version(&archive, 2, &[("dane", b"plik"), ("dane/b.txt", b"x")]);
        v.items.extend(extra.items);
        let into = dir.path().join("odtworzone");
        let skipped = archive.restore(&v, &into, &quiet).unwrap().names;
        let expected: &[_] = if cfg!(windows) { &["../zly", "con", "dane/b.txt"] } else { &["../zly", "dane/b.txt"] };
        assert_eq!(skipped, expected);
        assert_eq!(fs::read(into.join("files/www/a.txt")).unwrap(), b"tresc");
        assert_eq!(fs::read(into.join("databases/sklep.sql")).unwrap(), b"SELECT 1;");
        assert_eq!(fs::read(into.join("databases/2-sklep.sql")).unwrap(), b"SELECT 2;");
        assert!(matches!(archive.restore(&v, &into, &quiet), Err(Error::Conflict(_))));
        assert!(!dir.path().join("zly").exists());
    }
}
