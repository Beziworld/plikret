//! Encrypted copies of directories and databases of a server.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use plikret_core::archive::{Archive, Dump, Item, Object, Unrestored, Version, moment};
use plikret_core::i18n::Message;
use plikret_core::model::{Entry, EntryKind, Location};
use plikret_core::rules::{Rule, RuleSet};
use plikret_core::tasks::{Database, Engine, Task, What};
use plikret_core::vault::Vault;
use plikret_core::{Error, Result, msg, path as paths};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::command::{Piece, quote, refusal};
use crate::hub::{Access, Hub, lock};
use crate::{Backend, Source, scan};

/// Files read at the same time.
const PARALLEL: usize = 8;
/// Chunks waiting for the disk, for every file.
const WAITING: usize = 4;
/// A file changed shortly before the previous copy may have changed again in
/// the same unit of time, which its date would not show.
const FRESH: i64 = 120;
/// Longest silence of a server that prepares a dump.
const PATIENCE: Duration = Duration::from_secs(600);
const ERRORS: usize = 16 * 1024;

/// Bytes done and bytes expected.
pub type Progress<'a> = &'a (dyn Fn(u64, u64) + Sync);

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub version: String,
    pub files: usize,
    /// Files whose content had to be read.
    pub read: usize,
    pub bytes: u64,
    pub removed: usize,
    pub missing: Vec<(String, Message)>,
    /// Reason why old versions were not removed; the new one is complete.
    pub unpruned: Option<Message>,
}

/// Runs work with the disk outside the threads of the network.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|e| Error::Io(std::io::Error::other(e)))?
}

/// Password of the copies kept in the vault.
pub fn password(vault: &Vault, task: &Task) -> Result<Zeroizing<String>> {
    if vault.is_locked() {
        return Err(Error::VaultLocked);
    }
    vault.get(&task.secret_id())?.ok_or_else(|| Error::NotFound(msg!("tasks.password", name = task.name)))
}

/// Reason to stop the whole copy, or a problem of a single file.
enum Problem {
    Fatal(Error),
    Single(Message),
}

impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        Self::Fatal(e)
    }
}

/// Problems with reading one file do not stop the others.
fn reading(e: Error) -> Problem {
    match e {
        Error::Connection(_) | Error::Auth(_) | Error::Cancelled | Error::VaultLocked => Problem::Fatal(e),
        e => Problem::Single(e.message()),
    }
}

struct Work<'a> {
    hub: &'a Hub,
    archive: Arc<Archive>,
    source: &'a Location,
    cancel: &'a CancellationToken,
    done: AtomicU64,
    total: u64,
    progress: Progress<'a>,
}

/// Content that arrives from a server.
#[async_trait::async_trait]
trait Stream: Send {
    async fn next(&mut self) -> Result<Option<Bytes>>;
}

struct File(Box<dyn Source>);

#[async_trait::async_trait]
impl Stream for File {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        self.0.next().await
    }
}

impl Work<'_> {
    fn add(&self, bytes: u64) {
        let done = self.done.fetch_add(bytes, Ordering::Relaxed) + bytes;
        (self.progress)(done.min(self.total), self.total);
    }

    /// Stores everything a stream gives. An unfinished content that reaches
    /// the disk has a name of its own and disappears with the next cleaning.
    async fn store(&self, stream: &mut dyn Stream) -> Result<Object, Problem> {
        let (sender, mut receiver) = mpsc::channel::<Bytes>(WAITING);
        let archive = self.archive.clone();
        let write = blocking(move || {
            let mut writer = archive.writer()?;
            while let Some(data) = receiver.blocking_recv() {
                writer.add(&data)?;
            }
            writer.finish()
        });
        let limiter = self.source.profile.map(|id| self.hub.store.profile(id)).transpose()?;
        let limiter = limiter.map(|p| self.hub.limiter(&p));
        let read = async {
            // The sender is dropped at the end, which finishes the writer.
            let sender = sender;
            loop {
                let next = tokio::select! {
                    next = stream.next() => next.map_err(reading)?,
                    () = self.cancel.cancelled() => return Err(Problem::Fatal(Error::Cancelled)),
                };
                let Some(data) = next else { return Ok(()) };
                let length = data.len();
                self.hub.limit.take(length).await;
                if let Some(limiter) = &limiter {
                    limiter.take(length).await;
                }
                if sender.send(data).await.is_err() {
                    // The writer failed and reports the cause.
                    return Ok(());
                }
                self.add(length as u64);
            }
        };
        let (read, written) = tokio::join!(read, write);
        read?;
        Ok(written?)
    }

    async fn file(&self, relative: &str, entry: &mut Entry) -> Result<Object, Problem> {
        let path = paths::join(&self.source.path, relative)?;
        let mut again = true;
        loop {
            match self.attempt(&path, entry).await {
                // The server may have closed an unused connection.
                Err(Problem::Fatal(Error::Connection(_))) if again => again = false,
                other => return other,
            }
        }
    }

    async fn attempt(&self, path: &str, entry: &mut Entry) -> Result<Object, Problem> {
        let server = self.hub.open(self.source.profile, Access::Read).await?;
        let stream = server.read(path, 0).await.map_err(reading)?;
        let object = self.store(&mut File(stream)).await?;
        if object.size != entry.size {
            // A file that is still written to is kept as it was read. A file
            // of the same size as before arrived incomplete.
            let now = server.stat(path).await.map_err(reading)?;
            if now.is_none_or(|e| e.size == entry.size) {
                return Err(Problem::Single(msg!("transfer.length", path)));
            }
            entry.size = object.size;
            // Without a date the next copy reads the file again.
            (entry.modified, entry.version) = (None, None);
        }
        Ok(object)
    }
}

/// Makes a new version. Files unchanged since the previous one are not read.
pub async fn run(hub: &Hub, task: &Task, cancel: &CancellationToken, progress: Progress<'_>) -> Result<Report> {
    let What::Archive { source, directory, databases, keep, limit, exclude } = &task.what else {
        return Err(Error::invalid(msg!("tasks.bad_archive")));
    };
    let secret = password(&lock(&hub.vault), task)?;
    let root = PathBuf::from(directory);
    let (archive, held) = blocking(move || {
        let archive = Archive::open_or_create(&root, &secret)?;
        let held = archive.lock()?;
        Ok((Arc::new(archive), held))
    })
    .await?;

    let label = place(hub, source)?;
    let mut version = Version::new(&task.name, label.clone());
    let mut report = Report { version: version.id.clone(), ..Report::default() };
    let known = {
        let archive = archive.clone();
        blocking(move || previous(&archive, &label)).await?
    };

    let rules = exclude.iter().map(|p| Rule::new(p, Message::default())).collect();
    let rules = RuleSet { exclude: rules, ..RuleSet::default() }.compile()?;
    let found = {
        let server = hub.open(source.profile, Access::Read).await?;
        scan::inventory(&server, &source.path, Some(&rules), cancel, &|_| {}).await?
    };
    report.missing.extend(found.unreadable);

    let mut waiting = Vec::new();
    for (path, entry) in found.entries {
        if entry.kind != EntryKind::File {
            version.items.push(Item { path, entry, object: None });
            continue;
        }
        let same = known.get(&path).filter(|(was, object)| unchanged(was, &entry) && archive.has(object));
        match same {
            Some((_, object)) => version.items.push(Item { path, entry, object: Some(object.clone()) }),
            None => waiting.push((path, entry)),
        }
    }
    report.read = waiting.len();
    let total = waiting.iter().map(|(_, e)| e.size).sum();
    let work = Work { hub, archive: archive.clone(), source, cancel, done: AtomicU64::new(0), total, progress };
    {
        let work = &work;
        let mut reading = futures::stream::iter(waiting.into_iter().map(|(path, mut entry)| async move {
            let result = work.file(&path, &mut entry).await;
            (path, entry, result)
        }))
        .buffer_unordered(PARALLEL);
        while let Some((path, entry, result)) = reading.next().await {
            match result {
                Ok(object) => version.items.push(Item { path, entry, object: Some(object) }),
                Err(Problem::Single(why)) => report.missing.push((path, why)),
                Err(Problem::Fatal(e)) => return Err(e),
            }
        }
    }
    for database in databases {
        let name = file_name(database);
        match dump(&work, database).await {
            Ok(object) => version.databases.push(Dump { name, object }),
            Err(Problem::Single(why)) => report.missing.push((database.address(), why)),
            Err(Problem::Fatal(e)) => return Err(e),
        }
    }
    version.items.sort_by(|a, b| a.path.cmp(&b.path));
    version.missing = report.missing.iter().map(|(path, _)| path.clone()).collect();
    (report.files, report.bytes) = (version.files(), version.bytes());
    if version.items.is_empty() && version.databases.is_empty() {
        // An empty version would slowly replace the good ones.
        return Err(Error::NotFound(msg!("tasks.nothing", path = source.path)));
    }
    let (keep, limit) = (*keep, *limit);
    let pruned = blocking(move || {
        archive.commit(&version)?;
        Ok(archive.prune(&held, &version, keep, limit))
    });
    match pruned.await? {
        Ok(removed) => report.removed = removed,
        Err(e) => report.unpruned = Some(e.message()),
    }
    Ok(report)
}

/// Content known from the newest version of the same directory.
fn previous(archive: &Archive, source: &str) -> Result<HashMap<String, (Entry, Object)>> {
    for id in archive.list()? {
        // Content of an unreadable version is simply read from the source again.
        let Ok(version) = archive.version(&id) else { continue };
        if version.source != source {
            continue;
        }
        let fresh = version.created.timestamp() - FRESH;
        let settled = |e: &Entry| e.version.is_some() || e.modified.is_some_and(|m| m.timestamp() < fresh);
        let items = version.items.into_iter().filter(|i| settled(&i.entry));
        return Ok(items.filter_map(|i| Some((i.path, (i.entry, i.object?)))).collect());
    }
    Ok(HashMap::new())
}

fn unchanged(was: &Entry, now: &Entry) -> bool {
    (now.version.is_some() || now.modified.is_some()) && was.signature().same_state(&now.signature())
}

fn place(hub: &Hub, source: &Location) -> Result<String> {
    Ok(match source.profile {
        Some(id) => {
            let p = hub.store.profile(id)?;
            format!("{}:{}{}", p.host, p.port, source.path)
        }
        None => source.path.clone(),
    })
}

fn file_name(d: &Database) -> String {
    let engine = if d.engine == Engine::Mysql { "mysql" } else { "postgres" };
    let host: String = d.host.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-')).collect();
    let port = d.port.map(|p| format!("-{p}")).unwrap_or_default();
    let host = if host.is_empty() { String::new() } else { format!("-{host}") };
    format!("{}-{engine}{host}{port}.sql", d.name)
}

/// Command that prints a whole database. With `secret` its first line on the
/// standard input is the password; otherwise the settings of the account apply.
fn dump_command(d: &Database, secret: bool) -> String {
    let mut options = Vec::new();
    let mut add = |name: &str, value: &str| {
        if !value.is_empty() {
            options.push(quote(&format!("--{name}={value}")));
        }
    };
    let port = d.port.map(|p| p.to_string()).unwrap_or_default();
    add("host", &d.host);
    add("port", &port);
    let (variable, start) = match d.engine {
        Engine::Mysql => {
            add("user", &d.user);
            options.push(quote(&d.name));
            // Newer MariaDB servers have the program only under its new name.
            let choice = "t=mysqldump; command -v $t >/dev/null 2>&1 || t=mariadb-dump; ";
            let fixed = "--single-transaction --quick --routines --triggers --no-tablespaces --hex-blob";
            ("MYSQL_PWD", format!("{choice}exec $t {fixed} {}", options.join(" ")))
        }
        Engine::Postgres => {
            add("username", &d.user);
            add("dbname", &d.name);
            ("PGPASSWORD", format!("exec pg_dump --no-password --no-owner --no-privileges {}", options.join(" ")))
        }
    };
    let read = if secret { format!("IFS= read -r {variable}; export {variable}; ") } else { String::new() };
    format!("sh -c {}", quote(&format!("{read}{start}")))
}

struct Output {
    running: crate::command::Running,
    errors: Vec<u8>,
}

#[async_trait::async_trait]
impl Stream for Output {
    async fn next(&mut self) -> Result<Option<Bytes>> {
        loop {
            let piece = tokio::time::timeout(PATIENCE, self.running.next())
                .await
                .map_err(|_| Error::Step(msg!("command.silent", minutes = PATIENCE.as_secs() / 60)))?;
            match piece {
                Some(Piece::Out(data)) => return Ok(Some(data)),
                Some(Piece::Err(data)) => {
                    let room = ERRORS.saturating_sub(self.errors.len()).min(data.len());
                    self.errors.extend_from_slice(&data[..room]);
                }
                None if self.running.code() == Some(0) => return Ok(None),
                None => {
                    let text = String::from_utf8_lossy(&self.errors);
                    return Err(Error::Step(refusal(self.running.code(), &text)));
                }
            }
        }
    }
}

async fn dump(work: &Work<'_>, database: &Database) -> Result<Object, Problem> {
    let profile: Uuid = work.source.profile.ok_or_else(|| Error::invalid(msg!("tasks.database_needs_server")))?;
    let secret = lock(&work.hub.vault).get(&database.secret_id())?;
    if secret.as_ref().is_some_and(|s| s.contains(['\n', '\r', '\0'])) {
        return Err(Problem::Single(msg!("tasks.bad_password")));
    }
    let input = secret.as_ref().map(|s| Zeroizing::new(format!("{}\n", s.as_str())));
    let command = dump_command(database, input.is_some());
    let input = input.as_ref().map(|i| i.as_str());
    let started = work.hub.start(profile, Access::Read, &command, input).await.map_err(reading)?;
    let (running, _lease) = started;
    let object = work.store(&mut Output { running, errors: Vec::new() }).await?;
    if object.size == 0 {
        return Err(Problem::Single(msg!("tasks.empty_dump")));
    }
    Ok(object)
}

/// Description of a stored version without the list of files.
#[derive(Clone, Debug, serde::Serialize)]
pub struct Summary {
    pub id: String,
    pub created: chrono::DateTime<chrono::Utc>,
    pub task: String,
    pub source: String,
    pub files: usize,
    pub bytes: u64,
    pub databases: Vec<String>,
    pub missing: Vec<String>,
    /// The list of files cannot be read, so nothing else is known.
    pub unreadable: bool,
}

impl Summary {
    fn unreadable(id: &str) -> Self {
        Self {
            id: id.into(),
            created: moment(id).unwrap_or_default(),
            task: String::new(),
            source: String::new(),
            files: 0,
            bytes: 0,
            databases: vec![],
            missing: vec![],
            unreadable: true,
        }
    }
}

impl From<&Version> for Summary {
    fn from(v: &Version) -> Self {
        Self {
            id: v.id.clone(),
            created: v.created,
            task: v.task.clone(),
            source: v.source.clone(),
            files: v.files(),
            bytes: v.bytes(),
            databases: v.databases.iter().map(|d| d.name.clone()).collect(),
            missing: v.missing.clone(),
            unreadable: false,
        }
    }
}

async fn opened<T: Send + 'static>(
    root: &Path,
    password: Zeroizing<String>,
    work: impl FnOnce(&Archive) -> Result<T> + Send + 'static,
) -> Result<T> {
    let root = root.to_owned();
    blocking(move || work(&Archive::open(&root, &password)?)).await
}

/// Versions in a directory, newest first.
pub async fn versions(root: &Path, password: Zeroizing<String>) -> Result<Vec<Summary>> {
    opened(root, password, |a| {
        let read = |id: &String| match a.version(id) {
            Ok(version) => Ok(Summary::from(&version)),
            Err(Error::Integrity(_)) => Ok(Summary::unreadable(id)),
            Err(e) => Err(e),
        };
        a.list()?.iter().map(read).collect()
    })
    .await
}

/// Reads the whole content of a version the way restoring would, but writes
/// nothing. Returns also names of the entries with damaged content.
pub async fn check(
    root: &Path,
    password: Zeroizing<String>,
    id: Option<String>,
    cancel: &CancellationToken,
    progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
) -> Result<(Summary, Vec<String>)> {
    let cancel = cancel.clone();
    opened(root, password, move |archive| {
        let version = archive.find(id.as_deref())?;
        let total = version.objects().collect::<BTreeSet<_>>().iter().map(|o| o.size).sum();
        let bad = archive.check(&version, &counter(&cancel, total, &*progress))?;
        Ok((Summary::from(&version), bad))
    })
    .await
}

/// Writes a version into a new directory of this computer. Returns also the
/// entries that were not restored.
pub async fn restore(
    root: &Path,
    password: Zeroizing<String>,
    id: Option<String>,
    into: PathBuf,
    cancel: &CancellationToken,
    progress: Arc<dyn Fn(u64, u64) + Send + Sync>,
) -> Result<(Summary, Unrestored)> {
    let cancel = cancel.clone();
    opened(root, password, move |archive| {
        let version = archive.find(id.as_deref())?;
        let left = archive.restore(&version, &into, &counter(&cancel, version.bytes(), &*progress))?;
        Ok((Summary::from(&version), left))
    })
    .await
}

fn counter<'a>(
    cancel: &'a CancellationToken,
    total: u64,
    progress: &'a (dyn Fn(u64, u64) + Send + Sync),
) -> impl Fn(u64) -> Result<()> + Sync + 'a {
    let done = AtomicU64::new(0);
    move |bytes| {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        progress(done.fetch_add(bytes, Ordering::Relaxed) + bytes, total);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dump_never_shows_the_password() {
        let d = Database::parse("mysql://o'neil@db.example:3307/shop").unwrap();
        let command = dump_command(&d, true);
        assert!(command.starts_with("sh -c 'IFS= read -r MYSQL_PWD; export MYSQL_PWD; "), "{command}");
        assert!(command.contains("mysqldump") && command.contains("--port=3307") && command.contains("shop"));
        assert_eq!(file_name(&d), "shop-mysql-db.example-3307.sql");
        let p = dump_command(&Database::parse("postgres:///app").unwrap(), false);
        assert!(!p.contains("read") && p.contains("--dbname=app") && !p.contains("--host"), "{p}");
    }
}
