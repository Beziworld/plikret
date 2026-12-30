//! Single operations on files and directories, each recorded in the journal.

use chrono::Utc;
use plikret_core::i18n::Message;
use plikret_core::model::{EntryKind, Event, Location, Operation, TransferState};
use plikret_core::rules::{Matcher, Rule};
use plikret_core::{Error, Result, path as paths};
use uuid::Uuid;

use crate::Backend;
use crate::hub::{Access, Hub};

/// Protection rules of all projects that use one server.
pub struct Guard {
    targets: Vec<(String, Matcher, bool)>,
}

impl Guard {
    pub fn new(hub: &Hub, profile: Option<Uuid>) -> Result<Self> {
        let mut targets = Vec::new();
        if let Some(profile) = profile {
            for project in hub.store.projects()? {
                for target in project.targets.into_values().filter(|t| t.profile == profile) {
                    targets.push((target.root, target.rules.compile()?, !target.rules.protect.is_empty()));
                }
            }
        }
        Ok(Self { targets })
    }

    /// Rule that protects a single file.
    pub fn rule(&self, path: &str) -> Option<&Rule> {
        self.targets.iter().find_map(|(root, rules, _)| rules.protected(paths::relative(root, path)?))
    }

    /// Refuses to change protected entries; `tree` also covers everything
    /// that may exist below a directory.
    pub fn check(&self, path: &str, tree: bool) -> Result<()> {
        let forbidden = self.targets.iter().any(|(root, rules, protects)| match paths::relative(root, path) {
            Some("") => tree && *protects,
            Some(inside) if tree => rules.protects_tree(inside, None).is_some(),
            Some(inside) => rules.protected(inside).is_some(),
            // The operation concerns a directory above the project.
            None => tree && *protects && paths::relative(path, root).is_some(),
        });
        if forbidden { Err(Error::Protected(path.into())) } else { Ok(()) }
    }
}

fn guard(hub: &Hub, place: &Location, tree: bool) -> Result<()> {
    Guard::new(hub, place.profile)?.check(&place.path, tree)
}

fn journal(hub: &Hub, place: &Location, operation: Operation, detail: Message, result: &Result<()>) -> Result<()> {
    let (outcome, detail) = match result {
        Ok(()) => (TransferState::Done, detail),
        Err(e) => (TransferState::Failed, e.message()),
    };
    hub.store.log(&[Event {
        time: Utc::now(),
        job: None,
        profile: place.profile,
        operation,
        path: place.path.clone(),
        size: 0,
        outcome,
        detail,
    }])
}

pub async fn make_dir(hub: &Hub, parent: &Location, name: &str) -> Result<()> {
    paths::check_name(name)?;
    let place = Location { profile: parent.profile, path: paths::join(&parent.path, name)? };
    guard(hub, &place, false)?;
    let result = async { hub.open(place.profile, Access::Write).await?.mkdir(&place.path).await }.await;
    journal(hub, &place, Operation::MakeDir, Message::default(), &result)?;
    result
}

/// Changes a name within the same directory; an existing entry is an error.
pub async fn rename(hub: &Hub, parent: &Location, from: &str, to: &str) -> Result<()> {
    paths::check_name(from)?;
    paths::check_name(to)?;
    let place = Location { profile: parent.profile, path: paths::join(&parent.path, from)? };
    let target = Location { profile: parent.profile, path: paths::join(&parent.path, to)? };
    let result = async {
        let backend = hub.open(place.profile, Access::Write).await?;
        let entry = backend.stat(&place.path).await?.ok_or_else(|| Error::NotFound(place.path.clone().into()))?;
        guard(hub, &place, entry.kind == EntryKind::Dir)?;
        guard(hub, &target, false)?;
        backend.rename(&place.path, &target.path, false).await
    }
    .await;
    journal(hub, &place, Operation::Rename, to.into(), &result)?;
    result
}

pub async fn set_mode(hub: &Hub, place: &Location, mode: u32) -> Result<()> {
    guard(hub, place, false)?;
    let result =
        async { hub.open(place.profile, Access::Write).await?.set_mode(&place.path, mode & 0o7777).await }.await;
    journal(hub, place, Operation::SetMode, format!("{mode:04o}").into(), &result)?;
    result
}

/// Removes links and empty directories left after deleting files.
///
/// A directory that received new files in the meantime stays.
pub async fn clear(hub: &Hub, root: &Location, names: &[String]) -> Result<()> {
    let backend = hub.open(root.profile, Access::Write).await?;
    for name in names {
        paths::check_name(name)?;
        let place = Location { profile: root.profile, path: paths::join(&root.path, name)? };
        let result = clear_entry(hub, &backend, &place).await;
        if !matches!(result, Ok(false)) {
            let result = result.map(|_| ());
            journal(hub, &place, Operation::Delete, Message::default(), &result)?;
            result?;
        }
    }
    Ok(())
}

/// Returns whether anything was removed.
async fn clear_entry(hub: &Hub, backend: &dyn Backend, place: &Location) -> Result<bool> {
    let Some(entry) = backend.stat(&place.path).await? else { return Ok(false) };
    let guard = Guard::new(hub, place.profile)?;
    let mut waiting = vec![(place.path.clone(), entry.kind)];
    let (mut dirs, mut links) = (Vec::new(), Vec::new());
    // Everything is checked before the first removal.
    while let Some((path, kind)) = waiting.pop() {
        guard.check(&path, false)?;
        match kind {
            EntryKind::Dir => {
                for e in backend.list(&path).await? {
                    waiting.push((paths::join(&path, &e.name)?, e.kind));
                }
                dirs.push(path);
            }
            EntryKind::Symlink => links.push(path),
            _ => return Err(Error::Conflict(path.into())),
        }
    }
    for path in &links {
        backend.remove_file(path).await?;
    }
    // Parents were recorded before their content.
    for path in dirs.iter().rev() {
        backend.remove_dir(path).await?;
    }
    Ok(true)
}
