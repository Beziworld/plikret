//! Location of application data.
//!
//! Everything lives in `data` next to the executable unless `plikret.toml`,
//! stored in the same place, points elsewhere. There is deliberately no
//! fallback to the user profile: a directory that cannot be written is an
//! error the user has to resolve.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

const POINTER: &str = "plikret.toml";
const DATABASE: &str = "plikret.db";

#[derive(Default, Serialize, Deserialize)]
struct Pointer {
    data_dir: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct DataDir {
    root: PathBuf,
}

impl DataDir {
    /// Resolves the directory for the running executable.
    ///
    /// `PLIKRET_DATA` takes precedence, which allows isolated test runs.
    pub fn resolve() -> Result<Self> {
        if let Some(dir) = std::env::var_os("PLIKRET_DATA") {
            return Self::open(PathBuf::from(dir));
        }
        Self::resolve_for(&install_dir()?)
    }

    pub fn resolve_for(install_dir: &Path) -> Result<Self> {
        let pointer = read_pointer(install_dir)?;
        Self::open(match pointer.data_dir {
            Some(dir) if dir.is_absolute() => dir,
            Some(dir) => install_dir.join(dir),
            None => install_dir.join("data"),
        })
    }

    pub fn open(root: PathBuf) -> Result<Self> {
        let unusable = |e: std::io::Error| Error::Denied(msg!("data.not_writable", path = root.display(), error = e));
        // An existing directory keeps the permissions chosen by its owner.
        if !root.exists() {
            fs::create_dir_all(&root).map_err(unusable)?;
            if let Err(e) = crate::protect::restrict_to_owner(&root) {
                tracing::warn!("Restricting access to the data directory failed: {e}");
            }
        }
        for sub in ["logs", "backups", "drafts", "work", "reports"] {
            fs::create_dir_all(root.join(sub)).map_err(unusable)?;
        }
        let probe = root.join(".write-test");
        fs::write(&probe, b"").and_then(|()| fs::remove_file(&probe)).map_err(unusable)?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn database(&self) -> PathBuf {
        self.root.join(DATABASE)
    }
    pub fn vault(&self) -> PathBuf {
        self.root.join("vault.json")
    }
    pub fn logs(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn backups(&self) -> PathBuf {
        self.root.join("backups")
    }
    pub fn drafts(&self) -> PathBuf {
        self.root.join("drafts")
    }
    pub fn work(&self) -> PathBuf {
        self.root.join("work")
    }
    pub fn reports(&self) -> PathBuf {
        self.root.join("reports")
    }

    /// Copies all data to `target`, verifies the copy and switches the pointer.
    ///
    /// The previous directory stays complete, so an interruption at any point
    /// leaves a working installation. The caller must close the database first.
    pub fn relocate(&self, install_dir: &Path, target: &Path) -> Result<Self> {
        if !target.is_absolute() {
            return Err(Error::invalid(msg!("data.absolute")));
        }
        if target.starts_with(&self.root) {
            return Err(Error::invalid(msg!("data.nested")));
        }
        if target.join(DATABASE).exists() {
            return Err(Error::Conflict(msg!("data.occupied", path = target.display())));
        }
        let moved = Self::open(target.to_path_buf())?;
        copy_tree(&self.root, target)?;
        write_pointer(install_dir, &Pointer { data_dir: Some(target.to_path_buf()) })?;
        Ok(moved)
    }
}

pub fn install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent().map(Path::to_path_buf).ok_or_else(|| Error::invalid(msg!("data.unknown_program")))
}

fn read_pointer(install_dir: &Path) -> Result<Pointer> {
    match fs::read_to_string(install_dir.join(POINTER)) {
        Ok(text) => {
            toml::from_str(&text).map_err(|e| Error::invalid(msg!("data.bad_pointer", file = POINTER, error = e)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Pointer::default()),
        Err(e) => Err(e.into()),
    }
}

fn write_pointer(install_dir: &Path, pointer: &Pointer) -> Result<()> {
    let text = toml::to_string(pointer).map_err(|e| Error::invalid(e.to_string()))?;
    write_atomic(&install_dir.join(POINTER), text.as_bytes())
}

/// Waits until no other program holds the lock file and takes it.
///
/// The lock ends when the returned file is closed, also after a crash.
pub(crate) fn exclusive(path: &Path) -> Result<fs::File> {
    let file = fs::File::options().create(true).truncate(false).write(true).open(path)?;
    file.lock()?;
    Ok(file)
}

/// Replaces a file so that readers see either the old or the new content.
pub fn write_atomic(path: &Path, content: &[u8]) -> Result<()> {
    use std::io::Write;
    let part = path.with_extension(format!("{}.part", uuid::Uuid::new_v4().simple()));
    let result = (|| {
        let mut file = fs::File::create(&part)?;
        file.write_all(content)?;
        file.sync_all()?;
        fs::rename(&part, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&part);
    }
    Ok(result?)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            fs::create_dir_all(&target)?;
            copy_tree(&entry.path(), &target)?;
        } else {
            let copied = fs::copy(entry.path(), &target)?;
            if copied != entry.metadata()?.len() {
                return Err(Error::Integrity(msg!("data.incomplete_copy", path = target.display())));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_next_to_the_executable_and_follows_the_pointer() {
        let install = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let data = DataDir::resolve_for(install.path()).unwrap();
        assert_eq!(data.root(), install.path().join("data"));

        fs::write(data.vault(), "sejf").unwrap();
        let target = other.path().join("dane");
        data.relocate(install.path(), &target).unwrap();
        let moved = DataDir::resolve_for(install.path()).unwrap();
        assert_eq!(moved.root(), target);
        assert_eq!(fs::read_to_string(moved.vault()).unwrap(), "sejf");
        assert!(data.vault().exists(), "the previous copy must survive");
    }

    #[test]
    #[cfg(windows)]
    fn new_directory_is_closed_to_other_accounts() {
        let install = tempfile::tempdir().unwrap();
        let data = DataDir::resolve_for(install.path()).unwrap();
        fs::write(data.vault(), "x").unwrap();
        for path in [data.root().to_path_buf(), data.vault()] {
            let out = std::process::Command::new("icacls").arg(&path).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            // Two well-known accounts and the current user, nobody else.
            assert_eq!(text.matches("(F)").count(), 3, "{text}");
            assert_eq!(text.matches(":(").count(), 3, "{text}");
        }
    }

    #[test]
    fn refuses_unusable_and_nested_locations() {
        let install = tempfile::tempdir().unwrap();
        let file = install.path().join("plik");
        fs::write(&file, "").unwrap();
        assert!(matches!(DataDir::open(file.join("data")), Err(Error::Denied(_))));
        let data = DataDir::resolve_for(install.path()).unwrap();
        assert!(data.relocate(install.path(), &data.root().join("x")).is_err());
    }
}
