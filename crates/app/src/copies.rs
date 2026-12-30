//! Copy of the site manager and its exchange with other computers.
//!
//! Key derivation and the shared directory may be slow, so all work happens
//! outside the interface thread and returns as an [`Outcome`].

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use egui::{ScrollArea, Ui};
use plikret_core::model::Profile;
use plikret_core::sync::{self, Change, ChangeKind, Conflict, MIN_PASSWORD, Merge, Scope, Sync};
use plikret_core::text::printable;
use plikret_core::{Error, Result, msg, t};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::Action;
use crate::engine::Engine;
use crate::theme::mono;
use crate::widgets::{Kind, Tone, button, button_if, choice, field, hint, local_time, notice, switch, title};

/// How often the shared directory is checked.
const INTERVAL: Duration = Duration::from_secs(30);
/// Longest delay of closing the program caused by an unavailable directory.
const LAST_EXCHANGE: Duration = Duration::from_secs(5);

/// Question about an item changed on two computers.
struct Open {
    key: String,
    /// Identifies the versions shown to the user.
    versions: String,
    title: String,
    device: String,
    mine: String,
    theirs: String,
}

/// Preview of a copy that was opened but not loaded.
struct Preview {
    merge: Merge,
    password: Zeroizing<String>,
}

enum Outcome {
    Exchanged {
        changes: usize,
        open: Vec<Open>,
        skipped: Vec<String>,
        /// The answer concerned versions that no longer exist.
        outdated: bool,
    },
    Opened(Box<Preview>),
    Loaded(usize),
    Saved(PathBuf),
    /// Something else changed, for example the selection of data.
    Settled,
    Failed {
        error: Error,
        quiet: bool,
    },
}

pub struct Copies {
    results: Receiver<Outcome>,
    sender: Sender<Outcome>,
    busy: bool,
    checked: Option<Instant>,
    /// Form of the exchange.
    directory: String,
    name: String,
    scope: Scope,
    password: Zeroizing<String>,
    copy_password: Zeroizing<String>,
    exact: bool,
    preview: Option<Box<Preview>>,
    open: Vec<Open>,
    skipped: Vec<String>,
    problem: Option<String>,
    /// Brings the card into view once.
    pub focus: bool,
}

impl Default for Copies {
    fn default() -> Self {
        let (sender, results) = channel();
        Self {
            results,
            sender,
            busy: false,
            checked: None,
            directory: String::new(),
            name: sync::computer(),
            scope: Scope::default(),
            password: Zeroizing::default(),
            copy_password: Zeroizing::default(),
            exact: false,
            preview: None,
            open: Vec::new(),
            skipped: Vec::new(),
            problem: None,
            focus: false,
        }
    }
}

/// What the window has to do after the work.
#[derive(Default)]
pub struct Update {
    /// Profiles or other lists changed.
    pub changed: bool,
    pub messages: Vec<(String, Tone)>,
}

struct Answer {
    key: String,
    versions: String,
    take_theirs: bool,
}

fn exchange(sync: &mut Sync<'_>, answer: Option<Answer>) -> Result<Outcome> {
    let mut merge = sync.prepare()?;
    let mut outdated = false;
    if let Some(Answer { key, versions, take_theirs }) = answer {
        let shown = merge.conflicts.iter().find(|c| c.key == key).map(sync::fingerprint).transpose()?;
        outdated = shown.as_ref().is_some_and(|s| *s != versions);
        // The user decided about what was shown, not about later versions.
        let key = if outdated { String::new() } else { key };
        let device = Sync::config(sync.store)?.map_or(Uuid::nil(), |c| c.device);
        merge.settle(&key, take_theirs, device);
    }
    let open = |c: &Conflict| -> Result<Open> {
        Ok(Open {
            key: c.key.clone(),
            versions: sync::fingerprint(c)?,
            title: merge.title(c),
            device: c.device.clone(),
            mine: sync::summary(&c.key, &c.mine),
            theirs: sync::summary(&c.key, &c.theirs),
        })
    };
    let open = merge.conflicts.iter().map(open).collect::<Result<_>>()?;
    let skipped = merge.skipped.iter().map(|(file, why)| format!("{file}: {why}")).collect();
    let changes = merge.changes.len();
    if !merge.is_idle() || Sync::last(sync.store)?.is_none() {
        sync.apply(merge)?;
    } else {
        sync.note_exchange(&merge)?;
    }
    sync.copy_changes()?;
    Ok(Outcome::Exchanged { changes, open, skipped, outdated })
}

impl Copies {
    /// Runs work in the background; `quiet` failures appear only in the card.
    fn start(
        &mut self,
        engine: &Engine,
        quiet: bool,
        work: impl FnOnce(&mut Sync<'_>) -> Result<Outcome> + Send + 'static,
    ) {
        self.busy = true;
        let (data, store, vault) = (engine.data.clone(), engine.store.clone(), engine.hub.vault.clone());
        let (sender, ctx) = (self.sender.clone(), engine.context());
        std::thread::spawn(move || {
            let mut vault = vault.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let result = work(&mut Sync { data: &data, store: &store, vault: &mut vault });
            drop(vault);
            let _ = sender.send(result.unwrap_or_else(|error| Outcome::Failed { error, quiet }));
            ctx.request_repaint();
        });
    }

    /// Receives results and exchanges changes when the time comes. `calm`
    /// means that no form with unsaved changes is open.
    pub fn update(&mut self, engine: &Engine, calm: bool) -> Update {
        let mut update = Update::default();
        while let Ok(outcome) = self.results.try_recv() {
            self.busy = false;
            match outcome {
                Outcome::Exchanged { changes, open, skipped, outdated } => {
                    if outdated {
                        update.messages.push((t!("copies.version_changed"), Tone::Warn));
                    }
                    if changes > 0 {
                        update.changed = true;
                        update.messages.push((t!("copies.received", count = changes), Tone::Ok));
                    }
                    if open.len() > self.open.len() {
                        update.messages.push((t!("copies.needs_choice"), Tone::Warn));
                    }
                    (self.open, self.skipped, self.problem) = (open, skipped, None);
                }
                Outcome::Opened(preview) => self.preview = Some(preview),
                Outcome::Loaded(count) => {
                    (self.preview, self.copy_password) = Default::default();
                    update.changed = true;
                    update.messages.push((t!("sync.loaded", count), Tone::Ok));
                }
                Outcome::Saved(file) => {
                    self.copy_password = Zeroizing::default();
                    update.messages.push((t!("copies.saved", file = file.display()), Tone::Ok));
                }
                Outcome::Settled => (self.password, self.copy_password) = Default::default(),
                Outcome::Failed { error, quiet } => {
                    let text = error.message().to_string();
                    if !quiet {
                        update.messages.push((text.clone(), Tone::Danger));
                    }
                    self.problem = Some(text);
                }
            }
        }
        if calm && !self.busy && self.checked.is_none_or(|c| c.elapsed() >= INTERVAL) {
            self.checked = Some(Instant::now());
            let enabled = matches!(Sync::config(&engine.store), Ok(Some(_)));
            let automatic = Sync::copies_config(&engine.store).is_ok_and(|c| c.enabled);
            if (enabled || automatic) && !engine.vault().is_locked() {
                self.start(engine, true, move |sync| {
                    if enabled {
                        return exchange(sync, None);
                    }
                    sync.copy_changes().map(|_| Outcome::Settled)
                });
            }
        }
        update
    }

    /// Sends the last changes before the program ends.
    pub fn finish(&mut self, engine: &Engine) {
        let enabled = matches!(Sync::config(&engine.store), Ok(Some(_)));
        let automatic = Sync::copies_config(&engine.store).is_ok_and(|c| c.enabled);
        if !enabled && !automatic {
            return;
        }
        if self.busy {
            let _ = self.results.recv_timeout(LAST_EXCHANGE);
        }
        if engine.hub.vault.try_lock().is_ok_and(|v| !v.is_locked()) {
            self.start(engine, true, move |sync| {
                if enabled { exchange(sync, None) } else { sync.copy_changes().map(|_| Outcome::Settled) }
            });
            let _ = self.results.recv_timeout(LAST_EXCHANGE);
        }
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) {
        if std::mem::take(&mut self.focus) {
            ui.scroll_to_cursor(Some(egui::Align::TOP));
        }
        title(ui, &t!("copies.title"));
        hint(ui, &t!("copies.hint"));
        // The background work holds the vault, so the card waits for it.
        let locked = engine.hub.vault.try_lock().map(|v| v.is_locked());
        if locked.is_ok_and(|l| l) {
            notice(ui, &t!("error.vault_locked"), Tone::Warn);
            return;
        }
        if self.busy {
            hint(ui, &t!("copies.working"));
        }
        if let Some(problem) = &self.problem {
            notice(ui, problem, Tone::Danger);
        }
        if self.preview.is_some() {
            self.show_preview(ui, engine);
            return;
        }
        match Sync::config(&engine.store) {
            Ok(Some(config)) => self.show_state(ui, engine, profiles, config),
            Ok(None) => self.show_form(ui, engine, profiles),
            Err(e) => actions.push(Action::check(Err::<(), _>(e))),
        }
        ui.separator();
        self.show_copies(ui, engine, actions);
    }

    fn show_form(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile]) {
        ui.horizontal(|ui| {
            if button(ui, &t!("copies.choose_directory"), Kind::Secondary).clicked()
                && let Some(path) = rfd::FileDialog::new().pick_folder()
            {
                self.directory = path.display().to_string();
            }
            ui.label(mono(&self.directory));
        });
        ui.columns(2, |c| {
            field(&mut c[0], &t!("sync.password"), &mut self.password, true);
            field(&mut c[1], &t!("copies.computer_name"), &mut self.name, false);
        });
        hint(ui, &t!("copies.password_hint", count = MIN_PASSWORD));
        scope(ui, &mut self.scope, profiles);
        let ready = !self.busy && !self.directory.is_empty() && is_long(&self.password);
        if button_if(ui, ready, &t!("copies.turn_on"), Kind::Primary).clicked() {
            let (directory, password) = (PathBuf::from(&self.directory), std::mem::take(&mut self.password));
            let (name, scope) = (self.name.trim().to_owned(), self.scope.clone());
            self.start(engine, false, move |sync| {
                sync.enable(&directory, &name, scope, &password)?;
                exchange(sync, None)
            });
        }
    }

    fn show_state(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], config: sync::Config) {
        ui.label(mono(&config.directory.display().to_string()));
        let last = Sync::last(&engine.store).ok().flatten().map_or_else(|| t!("sync.never"), local_time);
        hint(ui, &t!("copies.state", computer = config.name, last));
        for file in &self.skipped {
            notice(ui, file, Tone::Warn);
        }
        let mut answer = None;
        for item in &self.open {
            notice(ui, &t!("copies.conflict", item = printable(&item.title)), Tone::Warn);
            hint(ui, &t!("copies.mine", what = printable(&item.mine)));
            let device = if item.device.is_empty() { t!("copies.other_computer") } else { printable(&item.device) };
            hint(ui, &t!("copies.theirs", computer = device, what = printable(&item.theirs)));
            ui.horizontal(|ui| {
                if button_if(ui, !self.busy, &t!("copies.keep_mine"), Kind::Secondary).clicked() {
                    answer = Some((item, false));
                }
                if button_if(ui, !self.busy, &t!("copies.take_theirs"), Kind::Secondary).clicked() {
                    answer = Some((item, true));
                }
            });
        }
        let answer = answer.map(|(item, take_theirs)| Answer {
            key: item.key.clone(),
            versions: item.versions.clone(),
            take_theirs,
        });
        if answer.is_some() {
            self.start(engine, false, move |sync| exchange(sync, answer));
        }
        let mut chosen = config.scope;
        if scope(ui, &mut chosen, profiles) && !self.busy {
            self.start(engine, false, move |sync| {
                sync.set_scope(chosen)?;
                exchange(sync, None)
            });
        }
        ui.horizontal(|ui| {
            if button_if(ui, !self.busy, &t!("copies.exchange_now"), Kind::Primary).clicked() {
                self.start(engine, false, |sync| exchange(sync, None));
            }
            if button_if(ui, !self.busy, &t!("copies.turn_off"), Kind::Ghost).clicked() {
                (self.open, self.skipped) = Default::default();
                self.start(engine, false, |sync| sync.disable().map(|()| Outcome::Settled));
            }
        });
    }

    fn show_copies(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        title(ui, &t!("copies.file_title"));
        field(ui, &t!("sync.password"), &mut self.copy_password, true);
        let ready = !self.busy && is_long(&self.copy_password);
        switch(ui, &mut self.exact, &t!("copies.exact"));
        ui.horizontal(|ui| {
            if button_if(ui, ready, &t!("copies.save"), Kind::Secondary).clicked()
                && let Some(file) = rfd::FileDialog::new()
                    .add_filter("Plikret", &["plikret"])
                    .set_file_name("plikret-servers.plikret")
                    .save_file()
            {
                let (password, scope) = (self.copy_password.clone(), self.scope.clone());
                self.start(engine, false, move |sync| {
                    sync.export(&file, &scope, &password)?;
                    Ok(Outcome::Saved(file))
                });
            }
            if button_if(ui, ready, &t!("copies.load"), Kind::Secondary).clicked()
                && let Some(file) = rfd::FileDialog::new().add_filter("Plikret", &["plikret"]).pick_file()
            {
                self.open_file(engine, file, self.exact);
            }
        });
        let mut copies = Sync::copies_config(&engine.store).unwrap_or_default();
        let known = engine.hub.vault.try_lock().is_ok_and(|v| v.contains(sync::PASSWORD));
        let mut changed = switch(ui, &mut copies.enabled, &t!("copies.automatic")).changed();
        if !known {
            hint(ui, &t!("copies.automatic_hint"));
        }
        let counts = [5_usize, 10, 20, 50, 100].map(|n| (n, n.to_string()));
        changed |= choice(ui, &t!("copies.kept"), &mut copies.kept, &counts);
        if changed && !self.busy {
            if copies.enabled && !known && !is_long(&self.copy_password) {
                actions.push(Action::Toast(t!("sync.short_password", count = MIN_PASSWORD), Tone::Warn));
            } else {
                let password = self.copy_password.clone();
                self.start(engine, false, move |sync| {
                    sync.set_copies(copies, Some(&password))?;
                    sync.copy_changes()?;
                    Ok(Outcome::Settled)
                });
            }
        }
        let list = Sync::copies(&engine.data).unwrap_or_default();
        for file in list.into_iter().take(5) {
            ui.horizontal(|ui| {
                ui.label(mono(&name_of(&file)));
                if button_if(ui, ready || known && !self.busy, &t!("copies.restore"), Kind::Ghost).clicked() {
                    self.open_file(engine, file, true);
                }
            });
        }
    }

    /// Opens a copy with the typed password or, without one, the saved one.
    fn open_file(&mut self, engine: &Engine, file: PathBuf, exact: bool) {
        let typed = self.copy_password.clone();
        self.start(engine, false, move |sync| {
            let password = if typed.is_empty() {
                sync.vault.get(sync::PASSWORD)?.ok_or_else(|| Error::invalid(msg!("sync.off")))?
            } else {
                typed
            };
            let merge = sync.open_copy(&file, &password, exact)?;
            Ok(Outcome::Opened(Box::new(Preview { merge, password })))
        });
    }

    fn show_preview(&mut self, ui: &mut Ui, engine: &Engine) {
        let Some(preview) = &self.preview else { return };
        title(ui, &t!("copies.preview"));
        if preview.merge.changes.is_empty() {
            hint(ui, &t!("copies.no_changes"));
        }
        ScrollArea::vertical().id_salt("copy").max_height(260.0).show(ui, |ui| {
            for change in &preview.merge.changes {
                ui.label(line(change));
            }
        });
        for conflict in &preview.merge.conflicts {
            notice(ui, &t!("copies.host_kept", item = printable(&preview.merge.title(conflict))), Tone::Warn);
        }
        hint(ui, &t!("copies.preview_hint"));
        let ready = !self.busy && !preview.merge.changes.is_empty();
        let (load, cancel) = ui
            .horizontal(|ui| {
                let load = button_if(ui, ready, &t!("copies.load_now"), Kind::Primary).clicked();
                (load, button(ui, &t!("app.cancel"), Kind::Ghost).clicked())
            })
            .inner;
        if (load || cancel)
            && let Some(preview) = self.preview.take()
            && load
        {
            self.start(engine, false, move |sync| {
                let count = preview.merge.changes.len();
                sync.load_copy(preview.merge, &preview.password)?;
                Ok(Outcome::Loaded(count))
            });
        }
    }
}

fn is_long(password: &str) -> bool {
    sync::check_password(password).is_ok()
}

fn name_of(file: &Path) -> String {
    file.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn line(change: &Change) -> String {
    let title = printable(&change.title);
    match change.kind {
        ChangeKind::Added => t!("copies.added", title),
        ChangeKind::Changed => t!("copies.changed", title),
        ChangeKind::Removed => t!("copies.removed", title),
    }
}

/// Selection of data; an empty list of folders means all of them.
fn scope(ui: &mut Ui, scope: &mut Scope, profiles: &[Profile]) -> bool {
    let mut changed = switch(ui, &mut scope.settings, &t!("copies.with_settings")).changed();
    changed |= switch(ui, &mut scope.keys, &t!("copies.with_keys")).changed();
    let mut folders: Vec<_> = profiles.iter().map(|p| p.folder.clone()).filter(|f| !f.is_empty()).collect();
    folders.extend(scope.folders.iter().cloned());
    folders.sort_unstable();
    folders.dedup();
    if !folders.is_empty() {
        hint(ui, &t!("copies.folders_hint"));
        ui.horizontal_wrapped(|ui| {
            for folder in folders {
                let mut on = scope.folders.contains(&folder);
                if ui.checkbox(&mut on, printable(&folder)).changed() {
                    changed = true;
                    scope.folders.retain(|f| *f != folder);
                    if on {
                        scope.folders.push(folder);
                    }
                }
            }
        });
    }
    changed
}
