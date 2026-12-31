//! OpenSSH server started for a single test.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use plikret_core::model::{Auth, Profile, Protocol};
use plikret_net::local;
use tempfile::TempDir;

pub fn temp() -> TempDir {
    tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

/// Program from the directory `usr` of Git for Windows.
///
/// Git for Windows contains the server only up to version 2.45. With a newer
/// one, `PLIKRET_TEST_SSH` has to point to another copy.
pub fn git(program: &str) -> PathBuf {
    let place = std::env::var_os("PLIKRET_TEST_SSH").unwrap_or_else(|| r"C:\Program Files\Git\usr".into());
    Path::new(&place).join(program)
}

/// Path in the notation of the SSH server.
pub fn unix(path: &Path) -> String {
    let text = local::from_native(path);
    match text.split_once(":/") {
        Some((drive, rest)) => format!("/{}/{rest}", drive.to_lowercase()),
        None => text,
    }
}

pub struct SshServer {
    pub dir: TempDir,
    pub port: u16,
    pub config: String,
    child: Child,
}

impl Drop for SshServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if std::thread::panicking() {
            eprintln!("sshd: {}", std::fs::read_to_string(self.dir.path().join("log")).unwrap_or_default());
        }
    }
}

pub fn keygen(file: &Path, phrase: &str, kind: &str) {
    let status = Command::new(git("bin/ssh-keygen.exe"))
        .args(["-q", "-t", kind, "-N", phrase, "-f"])
        .arg(unix(file))
        .status()
        .unwrap();
    assert!(status.success());
}

pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

impl SshServer {
    pub fn start() -> Self {
        let dir = temp();
        std::fs::create_dir(dir.path().join("root")).unwrap();
        keygen(&dir.path().join("host"), "", "ed25519");
        keygen(&dir.path().join("user"), "", "ed25519");
        std::fs::copy(dir.path().join("user.pub"), dir.path().join("authorized")).unwrap();
        let port = free_port();
        let base = unix(dir.path());
        let config = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey \"{base}/host\"\nAuthorizedKeysFile \"{base}/authorized\"\n\
             StrictModes no\nPidFile none\nMaxStartups 100\nMaxSessions 100\nSubsystem sftp internal-sftp\nAllowTcpForwarding yes\n\
             SetEnv MSYS=winsymlinks:sys \"PATH={base}/bin:/usr/bin:/bin\"\n"
        );
        std::fs::write(dir.path().join("config"), &config).unwrap();
        let child = Self::spawn(dir.path(), port);
        Self { dir, port, config, child }
    }

    fn spawn(dir: &Path, port: u16) -> Child {
        let log = std::fs::File::create(dir.join("log")).unwrap();
        let mut child = Command::new(git("bin/sshd.exe"))
            .args(["-D", "-e", "-f", &format!("{}/config", unix(dir))])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .expect("sshd.exe is missing, see PLIKRET_TEST_SSH in CONTRIBUTING.md");
        for _ in 0..100 {
            if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return child;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("sshd did not start: {}", std::fs::read_to_string(dir.join("log")).unwrap());
    }

    /// Adds a program that can be started by commands.
    pub fn program(&self, name: &str, script: &str) {
        let bin = self.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(name), format!("#!/bin/sh\n{script}\n")).unwrap();
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Breaks all connections. Processes serving them are separate from the
    /// listening one, so the port changes hands only after all have ended.
    pub fn restart_connections(&mut self) {
        let id = self.child.id();
        let script = format!(
            "Get-CimInstance Win32_Process -Filter \"Name='sshd.exe'\" | Where-Object {{ $_.CommandLine -like '*{}*' -and $_.ProcessId -ne {id} }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force }}",
            self.dir.path().file_name().unwrap().to_string_lossy()
        );
        self.stop();
        let status = Command::new("powershell").args(["-NoProfile", "-Command", &script]).status().unwrap();
        assert!(status.success());
        self.child = Self::spawn(self.dir.path(), self.port);
    }

    /// Starts the server again on the same port with a new host key.
    pub fn restart_with_new_key(&mut self) {
        self.stop();
        for name in ["host", "host.pub"] {
            std::fs::remove_file(self.dir.path().join(name)).unwrap();
        }
        keygen(&self.dir.path().join("host"), "", "ed25519");
        self.child = Self::spawn(self.dir.path(), self.port);
    }

    pub fn profile(&self) -> Profile {
        let mut p = Profile::new("ssh", Protocol::Sftp, "127.0.0.1");
        p.port = self.port;
        p.user = std::env::var("USERNAME").unwrap();
        p.auth = Auth::Key { path: self.dir.path().join("user").to_string_lossy().into_owned() };
        p.remote_root = self.root();
        p
    }

    pub fn root(&self) -> String {
        format!("{}/root", unix(self.dir.path()))
    }
}
