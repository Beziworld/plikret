//! Updates of the program from the releases of its repository.
//!
//! A release consists of a package and a description signed with an Ed25519
//! key that is kept outside the repository. Nothing from the network is used
//! before the signature was verified, so neither the hosting service nor
//! anybody on the way can supply another program. An older version is never
//! accepted.
//!
//! The package waits in `.update` next to the program. It is verified again
//! right before the installation, and the files are taken from the same bytes
//! that were verified. Previous files are kept until the new version has
//! proved that it starts.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use chrono::{DateTime, Utc};
use plikret_core::i18n::{self, Language};
use plikret_core::location::write_atomic;
use plikret_core::{Error, Result, msg, system};
use reqwest::{StatusCode, Url, redirect};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

use crate::http::describe;
use crate::proxy::Network;

/// Page with all releases, shown to the user.
pub const PAGE: &str = "https://github.com/Beziworld/plikret/releases";
const LATEST: &str = "https://github.com/Beziworld/plikret/releases/latest/download";
/// Public keys, one per line. A second key allows replacing the first one.
const KEYS: &str = include_str!("../update-keys.txt");
/// Separates these signatures from any other use of the same key.
const CONTEXT: &[u8] = b"plikret-update-v1\n";

pub const DESCRIPTION: &str = "update.json";
pub const SIGNATURE: &str = "update.json.sig";
/// Program whose start decides whether an installation succeeded.
pub const PROGRAM: &str = if cfg!(windows) { "plikret-app.exe" } else { "plikret-app" };
/// Argument that checks whether the program can start and then ends it.
pub const SELF_TEST: &str = "--self-test";
/// Platform for which this program was built.
pub const PLATFORM: &str = if cfg!(all(windows, target_arch = "x86_64")) {
    "windows-x86_64"
} else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
    "linux-x86_64"
} else {
    "unsupported"
};

const MAX_DESCRIPTION: usize = 256 * 1024;
const MAX_PACKAGE: u64 = 512 * 1024 * 1024;
const MAX_FILES: usize = 64;
const TEST_TIME: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Package {
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    pub version: Version,
    pub published: DateTime<Utc>,
    /// Descriptions of changes by language code.
    #[serde(default)]
    pub notes: BTreeMap<String, String>,
    pub packages: BTreeMap<String, Package>,
}

impl Release {
    pub fn notes(&self) -> &str {
        let text = |l: Language| self.notes.get(l.code());
        text(i18n::current()).or_else(|| text(Language::En)).map_or("", String::as_str)
    }

    fn package(&self) -> Result<&Package> {
        self.packages.get(PLATFORM).ok_or_else(|| Error::Unsupported(msg!("update.no_package", version = self.version)))
    }
}

/// Bytes covered by the signature of a description.
pub fn signed(description: &[u8]) -> Vec<u8> {
    [CONTEXT, description].concat()
}

/// Place from which releases are taken and the keys that may sign them.
#[derive(Clone)]
pub struct Channel {
    pub address: String,
    pub keys: Vec<Vec<u8>>,
    pub network: Network,
}

fn keys(text: &str) -> Vec<Vec<u8>> {
    text.lines().filter_map(|l| hex::decode(l.trim()).ok()).filter(|k| k.len() == 32).collect()
}

impl Channel {
    pub fn official() -> Self {
        #[cfg(feature = "local-updates")]
        if let (Ok(address), Ok(key)) = (std::env::var("PLIKRET_UPDATE_URL"), std::env::var("PLIKRET_UPDATE_KEY")) {
            return Self { address, keys: keys(&key), network: Network::default() };
        }
        Self { address: LATEST.into(), keys: keys(KEYS), network: Network::default() }
    }

    fn verify(&self, description: &[u8], signature: &[u8]) -> Result<Release> {
        let bad = || Error::Integrity(msg!("update.bad_signature"));
        let signature = std::str::from_utf8(signature).ok().and_then(|s| hex::decode(s.trim()).ok()).ok_or_else(bad)?;
        let message = signed(description);
        if !self.keys.iter().any(|k| UnparsedPublicKey::new(&ED25519, k).verify(&message, &signature).is_ok()) {
            return Err(bad());
        }
        Ok(serde_json::from_slice(description)?)
    }

    fn client(&self) -> Result<reqwest::Client> {
        let failed = |e: rustls::Error| Error::Connection(format!("TLS: {e}").into());
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let verifier = rustls_platform_verifier::Verifier::new(provider.clone()).map_err(failed)?;
        let tls = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .map_err(failed)?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verifier))
            .with_no_client_auth();
        // Releases are served from another host of the same service.
        let follow = redirect::Policy::custom(|attempt| {
            let host = attempt.url().host_str().unwrap_or_default();
            let known = host == "github.com" || host.ends_with(".githubusercontent.com");
            if attempt.url().scheme() == "https" && known && attempt.previous().len() < 5 {
                attempt.follow()
            } else {
                attempt.stop()
            }
        });
        let client = reqwest::Client::builder()
            .use_preconfigured_tls(tls)
            .redirect(follow)
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(60))
            .user_agent("Plikret");
        self.network.apply(client)?.build().map_err(|e| describe(&e))
    }

    async fn get(&self, name: &str) -> Result<reqwest::Response> {
        let address = format!("{}/{name}", self.address);
        let url = Url::parse(&address).map_err(|e| Error::invalid(e.to_string()))?;
        if url.scheme() != "https" && !cfg!(any(test, feature = "local-updates")) {
            return Err(Error::Denied(address.into()));
        }
        let response = self.client()?.get(url).send().await.map_err(|e| describe(&e))?;
        match response.status() {
            StatusCode::OK => Ok(response),
            StatusCode::NOT_FOUND => Err(Error::NotFound(msg!("update.no_release"))),
            other => Err(crate::http::status(other, name)),
        }
    }

    async fn document(&self, name: &str) -> Result<Vec<u8>> {
        let mut response = self.get(name).await?;
        let mut out = Vec::new();
        while let Some(part) = response.chunk().await.map_err(|e| describe(&e))? {
            if out.len() + part.len() > MAX_DESCRIPTION {
                return Err(Error::Integrity(msg!("net.large_answer")));
            }
            out.extend_from_slice(&part);
        }
        Ok(out)
    }
}

/// Updates of one installation.
#[derive(Clone)]
pub struct Updater {
    install: PathBuf,
    current: Version,
    channel: Channel,
}

/// Description of a release together with the bytes that were signed.
struct Offer {
    release: Release,
    description: Vec<u8>,
    signature: Vec<u8>,
}

impl Updater {
    pub fn new(install: PathBuf, current: Version, channel: Channel) -> Self {
        Self { install, current, channel }
    }

    /// Updater of the running program.
    pub fn of_this_program() -> Result<Self> {
        let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| Error::invalid(e.to_string()))?;
        Ok(Self::new(plikret_core::location::install_dir()?, current, Channel::official()))
    }

    /// Downloads releases through the proxy of the program.
    pub fn through(mut self, network: Network) -> Self {
        self.channel.network = network;
        self
    }

    pub fn current(&self) -> &Version {
        &self.current
    }

    fn work(&self) -> PathBuf {
        self.install.join(".update")
    }
    fn package_file(&self) -> PathBuf {
        self.work().join("package.zip")
    }
    fn failed_file(&self) -> PathBuf {
        self.work().join("failed.txt")
    }

    /// Prevents two copies of the program from changing the same files.
    fn lock(&self) -> Result<File> {
        let denied =
            |e: std::io::Error| Error::Denied(msg!("update.not_writable", path = self.install.display(), error = e));
        fs::create_dir_all(self.work()).map_err(denied)?;
        let file =
            File::options().create(true).truncate(false).write(true).open(self.work().join("lock")).map_err(denied)?;
        file.try_lock().map_err(|_| Error::Conflict(msg!("update.busy")))?;
        Ok(file)
    }

    /// Version that did not start here, so it must not be installed on its own.
    pub fn failed(&self) -> Option<Version> {
        Version::parse(fs::read_to_string(self.failed_file()).ok()?.trim()).ok()
    }

    async fn offer(&self) -> Result<Offer> {
        let description = self.channel.document(DESCRIPTION).await?;
        let signature = self.channel.document(SIGNATURE).await?;
        let release = self.channel.verify(&description, &signature)?;
        Ok(Offer { release, description, signature })
    }

    /// Looks for a version newer than this one.
    pub async fn check(&self) -> Result<Option<Release>> {
        let release = self.offer().await?.release;
        Ok((release.version > self.current).then_some(release))
    }

    /// Downloads the newest version so that [`Self::install`] can use it.
    /// `progress` receives the number of bytes and their total.
    pub async fn download(&self, cancel: &CancellationToken, progress: impl Fn(u64, u64)) -> Result<Option<Release>> {
        let Offer { release, description, signature } = self.offer().await?;
        if release.version <= self.current {
            return Ok(None);
        }
        let _lock = self.lock()?;
        if self.ready().is_some_and(|r| r.version == release.version) {
            return Ok(Some(release));
        }
        let package = release.package()?;
        let safe = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        if !package.file.chars().all(safe) || package.size > MAX_PACKAGE {
            return Err(Error::Integrity(msg!("update.bad_package")));
        }
        let part = self.work().join("package.part");
        let load = async {
            let mut response = self.channel.get(&package.file).await?;
            let mut file = tokio::fs::File::create(&part).await?;
            let (mut hash, mut done) = (Sha256::new(), 0);
            progress(0, package.size);
            loop {
                let next = tokio::select! {
                    next = response.chunk() => next.map_err(|e| describe(&e))?,
                    () = cancel.cancelled() => return Err(Error::Cancelled),
                };
                let Some(bytes) = next else { break };
                done += bytes.len() as u64;
                if done > package.size {
                    return Err(Error::Integrity(msg!("update.bad_package")));
                }
                hash.update(&bytes);
                file.write_all(&bytes).await?;
                progress(done, package.size);
            }
            file.sync_all().await?;
            if done != package.size || !hex::encode(hash.finalize()).eq_ignore_ascii_case(&package.sha256) {
                return Err(Error::Integrity(msg!("update.bad_package")));
            }
            Ok(())
        };
        if let Err(e) = load.await {
            let _ = fs::remove_file(&part);
            return Err(e);
        }
        // Without a description the package is ignored, so it is written last.
        let _ = fs::remove_file(self.work().join(DESCRIPTION));
        fs::rename(&part, self.package_file())?;
        write_atomic(&self.work().join(SIGNATURE), &signature)?;
        write_atomic(&self.work().join(DESCRIPTION), &description)?;
        Ok(Some(release))
    }

    /// Downloaded version that is newer than this one.
    pub fn ready(&self) -> Option<Release> {
        let description = fs::read(self.work().join(DESCRIPTION)).ok()?;
        let signature = fs::read(self.work().join(SIGNATURE)).ok()?;
        let release = self.channel.verify(&description, &signature).ok()?;
        let size = fs::metadata(self.package_file()).ok()?.len();
        (release.version > self.current && size == release.package().ok()?.size).then_some(release)
    }

    /// Replaces the program with the downloaded version. The running copy keeps
    /// working and has to be started again.
    pub fn install(&self) -> Result<Release> {
        let _lock = self.lock()?;
        let release = self.ready().ok_or_else(|| Error::NotFound(msg!("update.not_ready")))?;
        let package = release.package()?;
        let bytes = fs::read(self.package_file())?;
        if !hex::encode(Sha256::digest(&bytes)).eq_ignore_ascii_case(&package.sha256) {
            self.forget();
            return Err(Error::Integrity(msg!("update.bad_package")));
        }
        let new = self.work().join("new");
        let _ = fs::remove_dir_all(&new);
        fs::create_dir_all(&new)?;
        let names = unpack(&bytes, &new)?;
        // Files of the previous update may still be used by another process.
        let old = self.work().join(format!("old-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&old)?;

        let mut swapped = Swap { install: &self.install, old: &old, saved: Vec::new(), added: Vec::new() };
        let result = names.iter().try_for_each(|n| swapped.replace(&new, n)).and_then(|()| self.test());
        let _ = fs::remove_dir_all(&new);
        if let Err(e) = result {
            swapped.undo();
            // The same version would fail again.
            let _ = write_atomic(&self.failed_file(), release.version.to_string().as_bytes());
            self.forget();
            return Err(e);
        }
        self.forget();
        let _ = fs::remove_file(self.failed_file());
        if let Err(e) = system::note_version(&self.install, &release.version.to_string()) {
            tracing::warn!("Updating the list of programs failed: {e}");
        }
        Ok(release)
    }

    /// Removes files left by earlier updates that nobody uses any more.
    pub fn clean(&self) {
        if !self.work().exists() {
            return;
        }
        let Ok(_lock) = self.lock() else { return };
        for entry in fs::read_dir(self.work()).into_iter().flatten().flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("old-") || name == "new" {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        if self.ready().is_none() {
            self.forget();
        }
    }

    fn forget(&self) {
        for name in [DESCRIPTION, SIGNATURE, "package.zip", "package.part"] {
            let _ = fs::remove_file(self.work().join(name));
        }
    }

    /// Checks whether the new program starts at all on this computer.
    fn test(&self) -> Result<()> {
        let failed = || Error::Integrity(msg!("update.does_not_start"));
        let mut command = Command::new(self.install.join(PROGRAM));
        command.arg(SELF_TEST).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = command.spawn().map_err(|_| failed())?;
        let start = Instant::now();
        loop {
            match child.try_wait()? {
                Some(status) if status.success() => return Ok(()),
                Some(_) => return Err(failed()),
                None if start.elapsed() > TEST_TIME => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(failed());
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    }
}

/// Exchanged files, which can be put back.
struct Swap<'a> {
    install: &'a Path,
    old: &'a Path,
    saved: Vec<String>,
    added: Vec<String>,
}

impl Swap<'_> {
    /// A running program cannot be overwritten, but it can be renamed.
    fn replace(&mut self, new: &Path, name: &str) -> Result<()> {
        let place = self.install.join(name);
        if place.exists() {
            fs::rename(&place, self.old.join(name))?;
            self.saved.push(name.to_owned());
        }
        fs::rename(new.join(name), &place)?;
        self.added.push(name.to_owned());
        Ok(())
    }

    fn undo(&self) {
        for name in &self.added {
            let _ = fs::remove_file(self.install.join(name));
        }
        for name in &self.saved {
            if let Err(e) = fs::rename(self.old.join(name), self.install.join(name)) {
                tracing::error!("Restoring {name} failed: {e}");
            }
        }
    }
}

/// Names that a package may contain. Settings and data never belong to it.
fn is_allowed(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !name.is_empty()
        && name.len() <= 80
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !lower.starts_with("unins")
        && !matches!(lower.as_str(), "plikret.toml" | "data")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

fn unpack(bytes: &[u8], target: &Path) -> Result<Vec<String>> {
    let bad = || Error::Integrity(msg!("update.bad_package"));
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| bad())?;
    if archive.len() > MAX_FILES {
        return Err(bad());
    }
    let (mut names, mut seen, mut left) = (Vec::new(), HashSet::new(), MAX_PACKAGE);
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|_| bad())?;
        let name = entry.name().map_err(|_| bad())?.into_owned();
        if !entry.is_file() || !is_allowed(&name) || !seen.insert(name.to_ascii_lowercase()) {
            return Err(bad());
        }
        let mut file = File::create(target.join(&name))?;
        // The declared size is not trusted.
        let copied = std::io::copy(&mut (&mut entry).take(left + 1), &mut file).map_err(|_| bad())?;
        left = left.checked_sub(copied).ok_or_else(bad)?;
        file.flush()?;
        file.sync_all()?;
        #[cfg(unix)]
        if name == PROGRAM || name == "plikret" {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(target.join(&name), fs::Permissions::from_mode(0o755))?;
        }
        names.push(name);
    }
    if !names.iter().any(|n| n == PROGRAM) {
        return Err(bad());
    }
    // The program is exchanged last, after everything it may need.
    names.sort_by_key(|n| n == PROGRAM);
    Ok(names)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::net::TcpListener;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    use aws_lc_rs::rand::SystemRandom;
    use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
    use zip::write::SimpleFileOptions;

    use super::*;

    /// System programs that ignore the argument and succeed or fail.
    const WORKS: &str = if cfg!(windows) { r"C:\Windows\System32\cmd.exe" } else { "/bin/true" };
    const FAILS: &str = if cfg!(windows) { r"C:\Windows\System32\where.exe" } else { "/bin/false" };

    type Files = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    /// Release server on this computer.
    fn serve(files: Files) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => request.extend_from_slice(&buffer[..n]),
                    }
                }
                let line = String::from_utf8_lossy(&request).lines().next().unwrap_or_default().to_owned();
                let name = line.split(' ').nth(1).unwrap_or_default().trim_start_matches('/').to_owned();
                let body = files.lock().unwrap().get(&name).cloned();
                let status = if body.is_some() { "200 OK" } else { "404 Not Found" };
                let body = body.unwrap_or_default();
                let head = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&body));
            }
        });
        address
    }

    fn archive(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut out = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in entries {
            out.start_file(*name, SimpleFileOptions::default()).unwrap();
            out.write_all(content).unwrap();
        }
        out.finish().unwrap().into_inner()
    }

    struct World {
        dir: tempfile::TempDir,
        files: Files,
        key: Ed25519KeyPair,
        updater: Updater,
    }

    impl World {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join(PROGRAM), "old program").unwrap();
            fs::write(dir.path().join("LICENSE.txt"), "old licence").unwrap();
            fs::write(dir.path().join("plikret.toml"), "settings").unwrap();
            let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
            let key = Ed25519KeyPair::from_pkcs8(document.as_ref()).unwrap();
            let files = Files::default();
            let channel = Channel {
                address: serve(files.clone()),
                keys: vec![key.public_key().as_ref().to_vec()],
                network: Network::default(),
            };
            let updater = Updater::new(dir.path().to_path_buf(), Version::new(1, 0, 0), channel);
            Self { dir, files, key, updater }
        }

        fn publish(&self, version: &str, package: &[u8]) {
            let described = Package {
                file: "p.zip".into(),
                size: package.len() as u64,
                sha256: hex::encode(Sha256::digest(package)),
            };
            let release = Release {
                version: version.parse().unwrap(),
                published: Utc::now(),
                notes: BTreeMap::new(),
                packages: [(PLATFORM.to_owned(), described)].into(),
            };
            let description = serde_json::to_vec(&release).unwrap();
            let signature = hex::encode(self.key.sign(&signed(&description)));
            let mut files = self.files.lock().unwrap();
            files.insert(DESCRIPTION.into(), description);
            files.insert(SIGNATURE.into(), signature.into_bytes());
            files.insert("p.zip".into(), package.to_vec());
        }

        async fn download(&self) -> Result<Option<Release>> {
            self.updater.download(&CancellationToken::new(), |_, _| {}).await
        }

        fn read(&self, name: &str) -> String {
            String::from_utf8_lossy(&fs::read(self.dir.path().join(name)).unwrap()).into_owned()
        }
    }

    fn program(path: &str) -> (&'static str, Vec<u8>) {
        (PROGRAM, fs::read(path).unwrap())
    }

    #[tokio::test]
    async fn a_signed_newer_version_replaces_the_program() {
        let w = World::new();
        w.publish(
            "1.1.0",
            &archive(&[program(WORKS), ("LICENSE.txt", b"new licence".to_vec()), ("new.txt", b"new".to_vec())]),
        );
        assert_eq!(w.updater.check().await.unwrap().unwrap().version, Version::new(1, 1, 0));
        assert!(w.updater.ready().is_none(), "checking must not download anything");

        let seen = AtomicU64::new(0);
        let progress = |done, total| {
            assert!(done <= total);
            seen.store(done, Ordering::Relaxed);
        };
        w.updater.download(&CancellationToken::new(), progress).await.unwrap().unwrap();
        assert_eq!(seen.load(Ordering::Relaxed), fs::metadata(w.updater.package_file()).unwrap().len());
        assert_eq!(w.read("LICENSE.txt"), "old licence", "downloading must not change the program");

        assert_eq!(w.updater.install().unwrap().version, Version::new(1, 1, 0));
        assert_eq!(fs::read(w.dir.path().join(PROGRAM)).unwrap(), fs::read(WORKS).unwrap());
        assert_eq!((w.read("LICENSE.txt"), w.read("new.txt")), ("new licence".into(), "new".into()));
        assert_eq!(w.read("plikret.toml"), "settings");
        assert!(w.updater.ready().is_none());
        w.updater.clean();
        let left: Vec<_> = fs::read_dir(w.updater.work()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["lock"]);
    }

    #[tokio::test]
    async fn a_version_that_does_not_start_is_withdrawn() {
        let w = World::new();
        w.publish("1.1.0", &archive(&[program(FAILS), ("LICENSE.txt", b"new".to_vec()), ("new.txt", b"new".to_vec())]));
        w.download().await.unwrap().unwrap();
        assert!(matches!(w.updater.install(), Err(Error::Integrity(_))));
        assert_eq!((w.read(PROGRAM), w.read("LICENSE.txt")), ("old program".into(), "old licence".into()));
        assert!(!w.dir.path().join("new.txt").exists());
        assert_eq!(w.updater.failed(), Some(Version::new(1, 1, 0)));
        assert!(w.updater.ready().is_none(), "the same package must not be tried again on its own");
    }

    #[tokio::test]
    async fn older_and_equal_versions_are_ignored() {
        let w = World::new();
        for version in ["1.0.0", "0.9.9", "1.0.0-beta.1"] {
            w.publish(version, &archive(&[program(WORKS)]));
            assert!(w.updater.check().await.unwrap().is_none(), "{version}");
            assert!(w.download().await.unwrap().is_none(), "{version}");
        }
        assert!(matches!(w.updater.install(), Err(Error::NotFound(_))));
    }

    #[tokio::test]
    async fn nothing_is_accepted_without_a_valid_signature() {
        let w = World::new();
        w.publish("1.1.0", &archive(&[program(WORKS)]));
        // A changed description, and one signed for another purpose.
        let good = w.files.lock().unwrap()[DESCRIPTION].clone();
        let changed = String::from_utf8(good.clone()).unwrap().replace("1.1.0", "9.9.9").into_bytes();
        w.files.lock().unwrap().insert(DESCRIPTION.into(), changed);
        assert!(matches!(w.updater.check().await, Err(Error::Integrity(_))));
        w.files.lock().unwrap().insert(DESCRIPTION.into(), good.clone());
        w.files.lock().unwrap().insert(SIGNATURE.into(), hex::encode(w.key.sign(&good)).into_bytes());
        assert!(matches!(w.download().await, Err(Error::Integrity(_))));
        assert!(w.updater.ready().is_none());
    }

    #[tokio::test]
    async fn changed_packages_are_rejected_before_and_after_the_download() {
        let w = World::new();
        let package = archive(&[program(WORKS)]);
        w.publish("1.1.0", &package);
        let mut damaged = package.clone();
        damaged[100] ^= 1;
        for bad in [damaged.clone(), package[..package.len() - 1].to_vec(), [package.clone(), vec![0]].concat()] {
            w.files.lock().unwrap().insert("p.zip".into(), bad);
            assert!(matches!(w.download().await, Err(Error::Integrity(_))));
            assert!(w.updater.ready().is_none());
        }
        w.files.lock().unwrap().insert("p.zip".into(), package);
        w.download().await.unwrap().unwrap();
        fs::write(w.updater.package_file(), damaged).unwrap();
        assert!(matches!(w.updater.install(), Err(Error::Integrity(_))));
        assert_eq!(w.read(PROGRAM), "old program");
    }

    #[tokio::test]
    async fn packages_cannot_write_outside_the_program() {
        let w = World::new();
        for name in ["../evil.txt", "sub/file.txt", "plikret.toml", "unins000.exe", ".update", "C:evil", "a\\b"] {
            w.publish("1.1.0", &archive(&[program(WORKS), (name, b"x".to_vec())]));
            w.download().await.unwrap().unwrap();
            assert!(matches!(w.updater.install(), Err(Error::Integrity(_))), "{name}");
            assert_eq!((w.read(PROGRAM), w.read("plikret.toml")), ("old program".into(), "settings".into()));
            w.updater.forget();
        }
        assert!(!w.dir.path().parent().unwrap().join("evil.txt").exists());
        w.publish("1.1.0", &archive(&[("other.txt", b"x".to_vec())]));
        w.download().await.unwrap().unwrap();
        assert!(w.updater.install().is_err(), "a package without the program is useless");
    }

    #[tokio::test]
    async fn an_interrupted_download_leaves_nothing_to_install() {
        let w = World::new();
        w.publish("1.1.0", &archive(&[program(WORKS)]));
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(matches!(w.updater.download(&cancel, |_, _| {}).await, Err(Error::Cancelled)));
        assert!(w.updater.ready().is_none());
        w.files.lock().unwrap().clear();
        assert!(matches!(w.updater.check().await, Err(Error::NotFound(_))));
    }

    #[tokio::test]
    async fn two_copies_never_update_at_once() {
        let w = World::new();
        w.publish("1.1.0", &archive(&[program(WORKS)]));
        w.download().await.unwrap().unwrap();
        let _other = w.updater.lock().unwrap();
        assert!(matches!(w.updater.install(), Err(Error::Conflict(_))));
        assert_eq!(w.read(PROGRAM), "old program");
    }

    #[test]
    fn the_program_has_a_key_and_a_secure_source() {
        let official = Channel::official();
        assert!(official.address.starts_with("https://"));
        assert!(!official.keys.is_empty());
    }
}
