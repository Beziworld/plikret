//! Files changed between two commits, read with the installed Git.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::{Error, Result};

/// Commits offered for a choice.
const RECENT: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub id: String,
    pub title: String,
}

/// Paths relative to the examined directory.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// Full identifier of the later commit.
    pub commit: String,
    pub paths: BTreeSet<String>,
}

fn run(root: &Path, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    // Watchers, pagers and external comparisons named in a repository are not
    // started. Filters such as Git LFS are, because names of changed files
    // depend on them.
    command.args(["-c", "core.fsmonitor=false", "-c", "core.quotePath=false", "--no-pager", "-C"]);
    command.arg(root).args(args).stdin(Stdio::null()).env("GIT_OPTIONAL_LOCKS", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let out = command.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Error::NotFound(msg!("git.missing")),
        _ => Error::Io(e),
    })?;
    if !out.status.success() {
        let text = String::from_utf8_lossy(&out.stderr);
        return Err(Error::invalid(msg!("git.failed", error = text.trim())));
    }
    String::from_utf8(out.stdout).map_err(|_| Error::invalid(msg!("git.names")))
}

fn resolve(root: &Path, name: &str) -> Result<String> {
    let commit = format!("{name}^{{commit}}");
    let id = run(root, &["rev-parse", "--verify", "--quiet", "--end-of-options", &commit])
        .map_err(|e| if matches!(e, Error::NotFound(_)) { e } else { Error::NotFound(msg!("git.no_commit", name)) })?;
    Ok(id.trim().to_owned())
}

/// Latest commits of the current branch, newest first.
pub fn recent(root: &Path) -> Result<Vec<Commit>> {
    let count = format!("-{RECENT}");
    let text = run(root, &["log", &count, "--no-show-signature", "--format=%H%x09%s", "--", "."])?;
    let commit = |l: &str| l.split_once('\t').map(|(id, title)| Commit { id: id.into(), title: title.into() });
    Ok(text.lines().filter_map(commit).collect())
}

/// Files that differ between two commits.
///
/// The files are sent from the directory, so it must have the content of the
/// later commit.
pub fn changes(root: &Path, from: &str, to: &str) -> Result<Changes> {
    let (from, to) = (resolve(root, from)?, resolve(root, to)?);
    let list = |args: &[&str]| -> Result<BTreeSet<String>> {
        const COMMON: [&str; 7] =
            ["diff", "--name-only", "-z", "--no-renames", "--relative", "--no-ext-diff", "--no-textconv"];
        let text = run(root, &[&COMMON, args].concat())?;
        Ok(text.split('\0').filter(|p| !p.is_empty()).map(Into::into).collect())
    };
    let paths = list(&[&from, &to, "--"])?;
    let edited = list(&[&to, "--"])?;
    let mut different = paths.intersection(&edited);
    if let Some(first) = different.next() {
        return Err(Error::Conflict(msg!("git.edited", path = first, count = different.count() + 1)));
    }
    Ok(Changes { commit: to, paths })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(root: &Path, args: &[&str]) {
        let identity = ["-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false"];
        run(root, &[&identity, args].concat()).unwrap();
    }

    #[test]
    fn finds_files_changed_between_commits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("sklep");
        std::fs::create_dir(&root).unwrap();
        let write = |name: &str, text: &str| std::fs::write(root.join(name), text).unwrap();
        git(dir.path(), &["init", "-q"]);
        write("a.php", "1");
        write("usunięty.php", "1");
        std::fs::write(dir.path().join("obok.txt"), "1").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-qm", "first"]);
        write("a.php", "2");
        write("nowy plik.php", "1");
        std::fs::remove_file(root.join("usunięty.php")).unwrap();
        std::fs::write(dir.path().join("obok.txt"), "2").unwrap();
        git(dir.path(), &["add", "-A"]);
        git(dir.path(), &["commit", "-qm", "second"]);

        let found = changes(&root, "HEAD~1", "HEAD").unwrap();
        assert_eq!(
            found.paths.iter().map(String::as_str).collect::<Vec<_>>(),
            ["a.php", "nowy plik.php", "usunięty.php"]
        );
        let commits = recent(&root).unwrap();
        assert_eq!((commits.len(), commits[0].title.as_str(), &commits[0].id), (2, "second", &found.commit));

        assert!(matches!(changes(&root, "HEAD~9", "HEAD"), Err(Error::NotFound(_))));
        assert!(matches!(changes(&root, "--output=x", "HEAD"), Err(Error::NotFound(_))));
        write("a.php", "edited");
        assert!(matches!(changes(&root, "HEAD~1", "HEAD"), Err(Error::Conflict(_))));
    }
}
