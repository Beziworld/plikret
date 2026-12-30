//! Tasks at a chosen time and encrypted copies of sites.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use egui::{Align, Layout, ScrollArea, Ui};
use plikret_core::archive as format;
use plikret_core::flow::{format_time, parse_time};
use plikret_core::model::{Location, Profile};
use plikret_core::sync::MIN_PASSWORD;
use plikret_core::tasks::{Database, LATE, State, Task, What, When};
use plikret_core::text::{parse_size, printable, size};
use plikret_core::{Error, Result, msg, path as paths, t};
use plikret_net::archive::{self, Summary};
use plikret_net::deploy::{self, BACKUP_DAYS};
use plikret_net::{local, tasks};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::Action;
use crate::dialogs::{Confirmed, Dialog};
use crate::engine::{Command, Engine};
use crate::sites::full_name;
use crate::theme::mono;
use crate::widgets::{
    Kind, Tone, badge, button, button_if, caption, card, choice, field, hint, local_time, notice, switch, title,
};

/// How often the time of tasks is checked.
const TICK: Duration = Duration::from_secs(20);
/// How often old copies of deployments are removed.
const CLEANING: Duration = Duration::from_secs(24 * 60 * 60);
const KEEP: usize = 7;
/// Night, when sites are used the least.
const AT: u16 = 3 * 60;

enum Outcome {
    Saved,
    Versions(Box<Opened>),
    /// Result of a check or of restoring, with its tone.
    Told(String, Tone),
    Cleaned(usize, u64),
    /// Cleaning in the background removed nothing.
    Quiet,
    Failed(Error),
}

/// Copies whose password is known.
struct Opened {
    name: String,
    root: PathBuf,
    password: Zeroizing<String>,
    versions: Vec<Summary>,
}

/// Directory with copies that do not belong to a task of this computer.
#[derive(Default)]
struct Other {
    directory: String,
    password: Zeroizing<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Sort {
    Archive,
    Copy,
}

struct Form {
    /// Task being changed; empty for a new one.
    id: Option<Uuid>,
    created: DateTime<Utc>,
    enabled: bool,
    name: String,
    sort: Sort,
    site: Option<Uuid>,
    path: String,
    at: String,
    days: u8,
    directory: String,
    password: Zeroizing<String>,
    keep: String,
    limit: String,
    exclude: String,
    databases: String,
    /// Databases known before the change, which keep their passwords.
    known: Vec<Database>,
    /// New passwords by the description of a database.
    logins: Vec<(String, Zeroizing<String>)>,
    target_site: Option<Uuid>,
    target: String,
    replace: bool,
    mirror: bool,
}

pub struct Tasks {
    list: Vec<(Task, State)>,
    results: Receiver<Outcome>,
    sender: Sender<Outcome>,
    busy: bool,
    cancel: CancellationToken,
    progress: Arc<[AtomicU64; 2]>,
    form: Option<Box<Form>>,
    other: Option<Other>,
    opened: Option<Box<Opened>>,
    told: Option<(String, Tone)>,
    /// Text of the setting while it is edited.
    days: Option<String>,
    checked: Option<Instant>,
    cleaned: Option<Instant>,
}

impl Default for Tasks {
    fn default() -> Self {
        let (sender, results) = channel();
        Self {
            list: Vec::new(),
            results,
            sender,
            busy: false,
            cancel: CancellationToken::new(),
            progress: Arc::default(),
            form: None,
            other: None,
            opened: None,
            told: None,
            days: None,
            checked: None,
            cleaned: None,
        }
    }
}

/// Text of a size limit in the form accepted by the field.
fn limit_text(limit: Option<u64>) -> String {
    match limit {
        None | Some(0) => String::new(),
        Some(n) if n % (1 << 30) == 0 => format!("{}G", n >> 30),
        Some(n) if n % (1 << 20) == 0 => format!("{}M", n >> 20),
        Some(n) => n.to_string(),
    }
}

/// Lines of a field without empty ones.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.lines().map(str::trim).filter(|l| !l.is_empty())
}

impl Form {
    fn new() -> Self {
        Self {
            id: None,
            created: Utc::now(),
            enabled: true,
            name: String::new(),
            sort: Sort::Archive,
            site: None,
            path: String::new(),
            at: format_time(AT),
            days: When::EVERY_DAY,
            directory: String::new(),
            password: Zeroizing::default(),
            keep: KEEP.to_string(),
            limit: String::new(),
            exclude: String::new(),
            databases: String::new(),
            known: Vec::new(),
            logins: Vec::new(),
            target_site: None,
            target: String::new(),
            replace: false,
            mirror: false,
        }
    }

    fn of(task: &Task) -> Self {
        let mut form = Self {
            id: Some(task.id),
            created: task.created,
            enabled: task.enabled,
            name: task.name.clone(),
            at: format_time(task.when.at),
            days: task.when.days,
            ..Self::new()
        };
        let source = match &task.what {
            What::Archive { source, directory, databases, keep, limit, exclude } => {
                form.directory.clone_from(directory);
                form.keep = keep.to_string();
                form.limit = limit_text(*limit);
                form.exclude = exclude.join("\n");
                form.databases = databases.iter().map(Database::address).collect::<Vec<_>>().join("\n");
                form.known.clone_from(databases);
                source
            }
            What::Copy { source, target, replace, mirror } => {
                form.sort = Sort::Copy;
                (form.target_site, form.replace, form.mirror) = (target.profile, *replace, *mirror);
                form.target = shown(target);
                source
            }
        };
        (form.site, form.path) = (source.profile, shown(source));
        form
    }

    fn build(&self) -> Result<Task> {
        let when = When { days: self.days, at: parse_time(&self.at)? };
        let source = place(self.site, &self.path)?;
        let what = match self.sort {
            Sort::Archive => {
                let number = |text: &str| text.trim().parse().map_err(|_| Error::invalid(msg!("app.bad_number", text)));
                let limit = match self.limit.trim() {
                    "" => None,
                    text => Some(parse_size(text).ok_or_else(|| Error::invalid(msg!("app.bad_number", text)))?),
                };
                let databases = lines(&self.databases).map(|line| {
                    let new = Database::parse(line)?;
                    let known = self.known.iter().find(|k| k.address() == new.address());
                    Ok(known.cloned().unwrap_or(new))
                });
                What::Archive {
                    source,
                    directory: self.directory.trim().into(),
                    databases: databases.collect::<Result<_>>()?,
                    keep: number(&self.keep)?,
                    limit: limit.filter(|l| *l > 0),
                    exclude: lines(&self.exclude).map(Into::into).collect(),
                }
            }
            Sort::Copy => What::Copy {
                source,
                target: place(self.target_site, &self.target)?,
                replace: self.replace,
                mirror: self.mirror,
            },
        };
        let mut task = Task::new(&self.name, when, what);
        (task.enabled, task.created) = (self.enabled, self.created);
        task.id = self.id.unwrap_or(task.id);
        Ok(task)
    }

    /// Passwords typed for the databases of the task.
    fn secrets(&self, task: &Task) -> Vec<(String, Zeroizing<String>)> {
        let What::Archive { databases, .. } = &task.what else { return Vec::new() };
        let typed = |d: &Database| self.logins.iter().find(|(a, p)| *a == d.address() && !p.is_empty());
        databases.iter().filter_map(|d| typed(d).map(|(_, p)| (d.secret_id(), p.clone()))).collect()
    }

    /// Draws the form; returns whether to save it and whether to close it.
    fn show(&mut self, ui: &mut Ui, profiles: &[Profile], busy: bool) -> (bool, bool) {
        title(ui, &if self.id.is_some() { t!("tasks.change") } else { t!("tasks.new") });
        ui.columns(2, |c| {
            field(&mut c[0], &t!("tasks.name"), &mut self.name, false);
            if self.id.is_none() {
                let sorts = [(Sort::Archive, t!("tasks.archive")), (Sort::Copy, t!("tasks.plain"))];
                choice(&mut c[1], &t!("tasks.kind"), &mut self.sort, &sorts);
            }
        });
        directory(ui, &t!("tasks.source"), &mut self.site, &mut self.path, profiles);
        match self.sort {
            Sort::Archive => self.archive(ui),
            Sort::Copy => {
                directory(ui, &t!("tasks.target"), &mut self.target_site, &mut self.target, profiles);
                switch(ui, &mut self.replace, &t!("tasks.replace"));
                switch(ui, &mut self.mirror, &t!("tasks.mirror"));
                hint(ui, &t!("tasks.copy_hint"));
            }
        }
        ui.columns(2, |c| {
            field(&mut c[0], &t!("tasks.at"), &mut self.at, false);
            caption(&mut c[1], &t!("tasks.days"));
            c[1].horizontal(|ui| {
                for day in 0..7 {
                    if ui.selectable_label(self.days >> day & 1 == 1, When::day_name(day)).clicked() {
                        self.days ^= 1 << day;
                    }
                }
            });
        });
        hint(ui, &t!("tasks.time_hint"));
        switch(ui, &mut self.enabled, &t!("tasks.enabled"));
        ui.horizontal(|ui| {
            let save = button_if(ui, !busy, &t!("app.save"), Kind::Primary).clicked();
            (save, button_if(ui, !busy, &t!("app.cancel"), Kind::Ghost).clicked())
        })
        .inner
    }

    fn archive(&mut self, ui: &mut Ui) {
        pick(ui, &t!("tasks.directory"), &mut self.directory);
        if self.id.is_none() {
            field(ui, &t!("tasks.archive_password"), &mut self.password, true);
            hint(ui, &t!("tasks.password_hint", count = MIN_PASSWORD));
        }
        ui.columns(2, |c| {
            field(&mut c[0], &t!("tasks.keep"), &mut self.keep, false);
            field(&mut c[1], &t!("tasks.limit"), &mut self.limit, false);
        });
        crate::steps::lines(ui, &t!("tasks.exclude"), &mut self.exclude);
        if self.site.is_none() {
            return;
        }
        crate::steps::lines(ui, &t!("tasks.databases"), &mut self.databases);
        hint(ui, &t!("tasks.databases_hint"));
        for d in lines(&self.databases).filter_map(|l| Database::parse(l).ok()) {
            let address = d.address();
            let index = self.logins.iter().position(|(a, _)| *a == address).unwrap_or_else(|| {
                self.logins.push((address.clone(), Zeroizing::default()));
                self.logins.len() - 1
            });
            let saved = self.known.iter().any(|k| k.address() == address);
            let name = printable(&d.name);
            let label = if saved { t!("tasks.database_saved", name) } else { t!("cli.database_password", name) };
            field(ui, &label, &mut self.logins[index].1, true);
        }
    }
}

/// Directory of this computer that can be typed or chosen.
fn pick(ui: &mut Ui, label: &str, value: &mut String) {
    field(ui, label, value, false);
    if button(ui, &t!("tasks.choose"), Kind::Secondary).clicked()
        && let Some(path) = rfd::FileDialog::new().pick_folder()
    {
        *value = path.display().to_string();
    }
}

/// Directory on a server or on this computer.
fn directory(ui: &mut Ui, label: &str, site: &mut Option<Uuid>, path: &mut String, profiles: &[Profile]) {
    let mut items = vec![(None, t!("tasks.this_computer"))];
    items.extend(profiles.iter().map(|p| (Some(p.id), printable(&full_name(p)))));
    let before = *site;
    ui.columns(2, |c| {
        choice(&mut c[0], label, site, &items);
        if site.is_some() {
            field(&mut c[1], &t!("app.remote_root"), path, false);
        } else {
            pick(&mut c[1], &t!("tasks.local_directory"), path);
        }
    });
    if *site != before {
        // A path of one computer means nothing on another one.
        let root = profiles.iter().find(|p| Some(p.id) == *site).map(|p| p.remote_root.clone());
        *path = root.unwrap_or_default();
    }
}

fn place(profile: Option<Uuid>, text: &str) -> Result<Location> {
    let text = text.trim();
    let path = if profile.is_some() {
        paths::normalize(text)?
    } else if Path::new(text).is_absolute() {
        local::from_native(Path::new(text))
    } else {
        return Err(Error::invalid(msg!("tasks.no_directory")));
    };
    Ok(Location { profile, path })
}

/// Path as the user writes it.
fn shown(place: &Location) -> String {
    if place.profile.is_some() { place.path.clone() } else { local::to_native(&place.path).display().to_string() }
}

/// Place with the name of its server.
fn describe(place: &Location, profiles: &[Profile]) -> String {
    let Some(id) = place.profile else { return shown(place) };
    let name = profiles.iter().find(|p| p.id == id).map_or_else(|| t!("tasks.no_site"), full_name);
    format!("{}: {}", printable(&name), printable(&place.path))
}

impl Tasks {
    pub fn reload(&mut self, engine: &Engine) -> Result<()> {
        let store = &engine.store;
        self.list = store
            .tasks()?
            .into_iter()
            .map(|t| Ok((store.task_state(t.id)?, t)))
            .map(|r: Result<_>| r.map(|(state, task)| (task, state)))
            .collect::<Result<_>>()?;
        Ok(())
    }

    /// Whether a check, restoring or saving is in progress.
    pub fn is_working(&self) -> bool {
        self.busy
    }

    pub fn stop(&self) {
        self.cancel.cancel();
    }

    /// Runs blocking work outside the interface thread.
    fn start(&mut self, engine: &Engine, work: impl FnOnce() -> Result<Outcome> + Send + 'static) {
        self.busy = true;
        let (sender, ctx) = (self.sender.clone(), engine.context());
        std::thread::spawn(move || {
            let _ = sender.send(work().unwrap_or_else(Outcome::Failed));
            ctx.request_repaint();
        });
    }

    /// Runs work with copies and shows its progress.
    fn run(&mut self, engine: &Engine, work: impl Future<Output = Result<Outcome>> + Send + 'static) {
        (self.busy, self.told) = (true, None);
        self.progress.iter().for_each(|n| n.store(0, Ordering::Relaxed));
        let (sender, ctx) = (self.sender.clone(), engine.context());
        engine.spawn(async move {
            // A separate task keeps the view usable after a panic.
            let result = tokio::spawn(work).await;
            let result = result.unwrap_or_else(|e| Err(Error::Io(std::io::Error::other(e))));
            let _ = sender.send(result.unwrap_or_else(Outcome::Failed));
            ctx.request_repaint();
        });
    }

    /// Receives results and starts tasks whose time has come.
    pub fn update(&mut self, engine: &Engine) -> Vec<Action> {
        let mut actions = Vec::new();
        while let Ok(outcome) = self.results.try_recv() {
            self.busy = false;
            match outcome {
                Outcome::Saved => {
                    self.form = None;
                    actions.extend([Action::Toast(t!("tasks.saved"), Tone::Ok), Action::Reload]);
                }
                Outcome::Versions(opened) => (self.opened, self.other) = (Some(opened), None),
                Outcome::Told(text, tone) => self.told = Some((text, tone)),
                Outcome::Cleaned(count, bytes) => {
                    actions.push(Action::Toast(t!("cli.cleaned", count, size = size(bytes)), Tone::Ok));
                }
                Outcome::Quiet => {}
                Outcome::Failed(Error::Cancelled) => {
                    self.told = Some((Error::Cancelled.message().to_string(), Tone::Warn));
                }
                Outcome::Failed(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
            }
        }
        if self.checked.is_none_or(|c| c.elapsed() >= TICK) {
            self.checked = Some(Instant::now());
            match self.start_due(engine) {
                Ok(more) => actions.extend(more),
                Err(e) => actions.push(Action::Toast(e.message().to_string(), Tone::Danger)),
            }
        }
        if !self.busy && self.cleaned.is_none_or(|c| c.elapsed() >= CLEANING) {
            self.cleaned = Some(Instant::now());
            if engine.store.setting::<u32>(BACKUP_DAYS).is_ok_and(|days| days.unwrap_or(0) > 0) {
                self.clean(engine, true);
            }
        }
        actions
    }

    fn start_due(&mut self, engine: &Engine) -> Result<Vec<Action>> {
        let (mut actions, now) = (Vec::new(), Local::now());
        // Other programs with the same data may have run a task meanwhile.
        self.reload(engine)?;
        for (task, state) in &mut self.list {
            let Some(due) = task.due(state, now) else { continue };
            if engine.is_running(task.id) {
                continue;
            }
            let ready = tasks::is_ready(&engine.hub, task)?;
            let first = state.reported != Some(due);
            let late = now.to_utc() - due > LATE;
            let text = match (ready, late) {
                (false, _) => Some(t!("tasks.locked", name = task.name)),
                (true, true) => Some(t!("tasks.late", name = task.name, when = local_time(due))),
                (true, false) => None,
            };
            if let Some(text) = text.filter(|_| first) {
                state.reported = Some(due);
                engine.store.set_task_state(task.id, state)?;
                crate::ending::notify(&text);
                actions.push(Action::Toast(text, Tone::Warn));
            }
            if ready {
                actions.push(Action::Send(Command::Task { id: task.id, name: task.name.clone(), asked: false }));
            }
        }
        Ok(actions)
    }

    /// Tells about a finished task.
    pub fn finished(engine: &Engine, id: Uuid, name: &str, result: &Result<tasks::Done>) -> Vec<Action> {
        let retried = engine.store.task_state(id).is_ok_and(|s| s.retry.is_some());
        let (text, tone) = match result {
            Err(Error::Cancelled) => (Error::Cancelled.message(), Tone::Warn),
            Err(e) => (e.message(), Tone::Danger),
            Ok(done) if done.failed => (done.text.clone(), Tone::Danger),
            Ok(done) if done.waiting.is_some() => (done.text.clone(), Tone::Warn),
            Ok(done) => (done.text.clone(), Tone::Ok),
        };
        let text = format!("{name}: {text}");
        // The next attempt may still succeed, so only the last failure is reported.
        if tone != Tone::Ok && !retried && !matches!(result, Err(Error::Cancelled)) {
            crate::ending::notify(&text);
        }
        vec![Action::Toast(text, tone), Action::Reload]
    }

    fn clean(&mut self, engine: &Engine, quiet: bool) {
        let (store, backups) = (engine.store.clone(), engine.data.backups());
        self.start(engine, move || {
            let (count, bytes) = deploy::clean_by_settings(&store, &backups)?;
            Ok(if quiet && count == 0 { Outcome::Quiet } else { Outcome::Cleaned(count, bytes) })
        });
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            if button_if(ui, !self.busy, &t!("tasks.new"), Kind::Primary).clicked() {
                (self.form, self.opened, self.other) = (Some(Box::new(Form::new())), None, None);
            }
            if button_if(ui, !self.busy, &t!("tasks.open_other"), Kind::Secondary).clicked() {
                (self.form, self.opened, self.other) = (None, None, Some(Other::default()));
            }
        });
        let locked = engine.hub.vault.try_lock().is_ok_and(|v| v.is_locked());
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            if locked {
                notice(ui, &t!("error.vault_locked"), Tone::Warn);
            }
            if self.form.is_some() {
                card(ui, |ui| self.edit(ui, engine, profiles, actions));
                return;
            }
            if self.other.is_some() {
                card(ui, |ui| self.show_other(ui, engine));
            }
            if self.opened.is_some() {
                card(ui, |ui| self.show_versions(ui, engine));
            }
            if self.list.is_empty() {
                card(ui, |ui| {
                    title(ui, &t!("tasks.title"));
                    hint(ui, &t!("tasks.hint"));
                });
            }
            for (task, state) in self.list.clone() {
                card(ui, |ui| self.task(ui, &task, &state, engine, profiles, actions));
            }
            card(ui, |ui| self.cleaning(ui, engine, actions));
        });
    }

    fn edit(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) {
        let Some(form) = &mut self.form else { return };
        let (save, close) = form.show(ui, profiles, self.busy);
        if close {
            self.form = None;
        } else if save {
            match form.build().and_then(|task| engine.store.check_task(&task).map(|()| task)) {
                Ok(task) => {
                    let (secrets, typed) = (form.secrets(&task), form.password.clone());
                    let before: Vec<_> = form.known.iter().map(Database::secret_id).collect();
                    let (store, vault) = (engine.store.clone(), engine.hub.vault.clone());
                    self.start(engine, move || save_task(&store, &vault, &task, &before, secrets, typed));
                }
                Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
            }
        }
    }

    fn task(
        &mut self,
        ui: &mut Ui,
        task: &Task,
        state: &State,
        engine: &Engine,
        profiles: &[Profile],
        actions: &mut Vec<Action>,
    ) {
        let running = engine.is_running(task.id);
        ui.horizontal(|ui| {
            title(ui, &printable(&task.name));
            if running {
                badge(ui, &t!("tasks.now"), Tone::Info);
            } else if !task.enabled {
                badge(ui, &t!("tasks.off"), Tone::Warn);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if button_if(ui, !running, &t!("app.delete"), Kind::Ghost).clicked() {
                    let text = t!("cli.task_question", name = printable(&task.name));
                    actions.push(Action::ask(Dialog::confirm(text, None, Confirmed::DeleteTask(task.id))));
                }
                if button_if(ui, !running && !self.busy, &t!("tasks.change"), Kind::Ghost).clicked() {
                    (self.form, self.opened) = (Some(Box::new(Form::of(task))), None);
                }
                if matches!(task.what, What::Archive { .. })
                    && button_if(ui, !self.busy, &t!("tasks.versions"), Kind::Ghost).clicked()
                {
                    self.open(engine, task.clone());
                }
                if running {
                    if button(ui, &t!("tasks.stop"), Kind::Secondary).clicked() {
                        engine.cancel(task.id);
                    }
                } else if button(ui, &t!("tasks.run"), Kind::Secondary).clicked() {
                    let command = Command::Task { id: task.id, name: task.name.clone(), asked: true };
                    actions.push(Action::Send(command));
                }
            });
        });
        let (from, to) = match &task.what {
            What::Archive { source, directory, .. } => (source, printable(directory)),
            What::Copy { source, target, .. } => (source, describe(target, profiles)),
        };
        hint(ui, &t!("tasks.route", from = describe(from, profiles), to));
        let now = Local::now();
        let next = task.due(state, now).or_else(|| task.when.next(now)).filter(|_| task.enabled);
        let next = next.map_or_else(|| t!("tasks.off"), local_time);
        hint(ui, &t!("tasks.next", when = task.when.label(), next));
        if let (Some(text), false) = (&state.text, running) {
            let when = state.finished.or(state.started).map(local_time).unwrap_or_default();
            let text = printable(&format!("{when}: {text}"));
            if state.failed { notice(ui, &text, Tone::Danger) } else { hint(ui, &text) }
        }
    }

    fn cleaning(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        title(ui, &t!("tasks.clean_title"));
        let saved = || engine.store.setting::<u32>(BACKUP_DAYS).ok().flatten().unwrap_or(0).to_string();
        let text = self.days.get_or_insert_with(saved);
        if field(ui, &t!("tasks.clean_days"), text, false).lost_focus() {
            match text.trim().parse::<u32>() {
                Ok(days) => actions.push(Action::check(engine.store.set_setting(BACKUP_DAYS, &days))),
                Err(_) => {
                    let problem = msg!("app.bad_number", text).to_string();
                    actions.push(Action::ask(Dialog::problem(problem)));
                }
            }
            self.days = None;
        }
        hint(ui, &t!("tasks.clean_hint"));
        if button_if(ui, !self.busy, &t!("tasks.clean_now"), Kind::Secondary).clicked() {
            self.clean(engine, false);
        }
    }

    fn open(&mut self, engine: &Engine, task: Task) {
        let What::Archive { directory, .. } = &task.what else { return };
        let (root, vault) = (PathBuf::from(directory), engine.hub.vault.clone());
        (self.opened, self.other) = (None, None);
        self.run(engine, async move {
            let password = {
                let vault = vault.lock().unwrap_or_else(PoisonError::into_inner);
                archive::password(&vault, &task)?
            };
            versions(task.name, root, password).await
        });
    }

    fn show_other(&mut self, ui: &mut Ui, engine: &Engine) {
        let Some(other) = &mut self.other else { return };
        title(ui, &t!("tasks.open_other"));
        hint(ui, &t!("tasks.other_hint"));
        pick(ui, &t!("tasks.directory"), &mut other.directory);
        field(ui, &t!("tasks.archive_password"), &mut other.password, true);
        let ready = !self.busy && !other.directory.trim().is_empty() && !other.password.is_empty();
        let (open, close) = ui
            .horizontal(|ui| {
                let open = button_if(ui, ready, &t!("tasks.open"), Kind::Primary).clicked();
                (open, button_if(ui, !self.busy, &t!("app.cancel"), Kind::Ghost).clicked())
            })
            .inner;
        if open {
            let (root, password) = (PathBuf::from(other.directory.trim()), other.password.clone());
            self.run(engine, versions(root.display().to_string(), root, password));
        } else if close {
            self.other = None;
        }
    }

    fn show_versions(&mut self, ui: &mut Ui, engine: &Engine) {
        let Some(opened) = &self.opened else { return };
        title(ui, &t!("tasks.versions_of", name = printable(&opened.name)));
        ui.label(mono(&opened.root.display().to_string()));
        if opened.versions.is_empty() {
            hint(ui, &t!("archive.empty"));
        }
        let mut chosen = None;
        ScrollArea::vertical().id_salt("versions").max_height(260.0).show(ui, |ui| {
            for v in &opened.versions {
                ui.horizontal(|ui| {
                    ui.label(local_time(v.created));
                    if v.unreadable {
                        badge(ui, &t!("tasks.unreadable_version"), Tone::Danger);
                        return;
                    }
                    hint(ui, &t!("tasks.version", files = v.files, size = size(v.bytes)));
                    if !v.missing.is_empty() {
                        badge(ui, &t!("tasks.gaps", count = v.missing.len()), Tone::Warn)
                            .on_hover_text(printable(&v.missing.join("\n")));
                    }
                    if button_if(ui, !self.busy, &t!("tasks.check"), Kind::Ghost).clicked() {
                        chosen = Some((v.id.clone(), None));
                    }
                    if button_if(ui, !self.busy, &t!("tasks.restore"), Kind::Ghost).clicked()
                        && let Some(into) = rfd::FileDialog::new().set_title(t!("tasks.restore_into")).pick_folder()
                    {
                        chosen = Some((v.id.clone(), Some(into)));
                    }
                });
            }
        });
        hint(ui, &t!("tasks.restore_hint"));
        if let Some((text, tone)) = &self.told {
            notice(ui, text, *tone);
        }
        let mut close = false;
        if self.busy {
            let [done, total] = [0, 1].map(|i: usize| self.progress[i].load(Ordering::Relaxed));
            ui.horizontal(|ui| {
                hint(ui, &format!("{} / {}", size(done), size(total)));
                if button(ui, &t!("tasks.stop"), Kind::Ghost).clicked() {
                    self.cancel.cancel();
                }
            });
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        } else {
            close = button(ui, &t!("app.close"), Kind::Ghost).clicked();
        }
        if let Some((id, into)) = chosen {
            let (root, password) = (opened.root.clone(), opened.password.clone());
            self.cancel = CancellationToken::new();
            let (cancel, counts) = (self.cancel.clone(), self.progress.clone());
            let progress = Arc::new(move |done, total| {
                counts[0].store(done, Ordering::Relaxed);
                counts[1].store(total, Ordering::Relaxed);
            });
            self.run(engine, async move {
                let Some(into) = into else {
                    let (v, damaged) = archive::check(&root, password, Some(id), &cancel, progress).await?;
                    return Ok(if !damaged.is_empty() {
                        let text = t!("cli.copy_damaged", names = damaged.join(", "));
                        Outcome::Told(printable(&text), Tone::Danger)
                    } else if v.missing.is_empty() {
                        let text = t!("cli.copy_right", id = v.id, files = v.files, size = size(v.bytes));
                        Outcome::Told(text, Tone::Ok)
                    } else {
                        let text = t!("cli.copy_partial", id = v.id, missing = v.missing.join(", "));
                        Outcome::Told(printable(&text), Tone::Warn)
                    });
                };
                let (v, left) = archive::restore(&root, password, Some(id), into.clone(), &cancel, progress).await?;
                let text = t!("cli.copy_restored", id = v.id, path = into.display());
                let mut parts = vec![text];
                if !left.names.is_empty() {
                    parts.push(t!("cli.copy_skipped", names = left.names.join(", ")));
                }
                if !left.damaged.is_empty() {
                    parts.push(t!("cli.copy_damaged", names = left.damaged.join(", ")));
                }
                let tone = match (left.damaged.is_empty(), left.names.is_empty()) {
                    (false, _) => Tone::Danger,
                    (true, false) => Tone::Warn,
                    (true, true) => Tone::Ok,
                };
                Ok(Outcome::Told(printable(&parts.join(" ")), tone))
            });
        } else if close {
            (self.opened, self.told) = (None, None);
        }
    }

    /// Fills the view for a picture.
    #[cfg(feature = "screenshots")]
    pub fn save_example(&self, store: &plikret_core::store::Store, site: Option<Uuid>) {
        let source = Location { profile: site, path: "/www".into() };
        let what = What::Archive {
            source,
            directory: "D:\\Kopie\\sklep".into(),
            databases: vec![],
            keep: 7,
            limit: None,
            exclude: vec![],
        };
        let task = Task::new("sklep", When { days: When::EVERY_DAY, at: 180 }, what);
        let state = plikret_core::tasks::State {
            started: Some(chrono::Utc::now()),
            finished: Some(chrono::Utc::now()),
            text: Some(msg!("tasks.files_copied", count = 12)),
            ..Default::default()
        };
        let _ = store.save_task(&task).and_then(|()| store.set_task_state(task.id, &state));
    }

    pub fn show_example(&mut self, site: Option<Uuid>) {
        let mut form = Form::new();
        (form.site, form.path) = (site, "/www".into());
        form.name = "sklep".into();
        form.databases = "mysql://sklep@localhost/sklep".into();
        form.directory = "D:\\Kopie\\sklep".into();
        self.form = Some(Box::new(form));
    }
}

async fn versions(name: String, root: PathBuf, password: Zeroizing<String>) -> Result<Outcome> {
    let versions = archive::versions(&root, password.clone()).await?;
    Ok(Outcome::Versions(Box::new(Opened { name, root, password, versions })))
}

/// Saves a task together with its passwords. The directory of copies is
/// opened first, so a wrong password shows now and not during the first run.
fn save_task(
    store: &plikret_core::store::Store,
    vault: &std::sync::Mutex<plikret_core::vault::Vault>,
    task: &Task,
    before: &[String],
    mut secrets: Vec<(String, Zeroizing<String>)>,
    typed: Zeroizing<String>,
) -> Result<Outcome> {
    let vault = || vault.lock().unwrap_or_else(PoisonError::into_inner);
    if let What::Archive { directory, .. } = &task.what {
        let password = if typed.is_empty() { archive::password(&vault(), task)? } else { typed };
        format::Archive::open_or_create(Path::new(directory), &password)?;
        secrets.push((task.secret_id(), password));
    }
    let after = task.secrets();
    let gone: Vec<_> = before.iter().filter(|id| !after.contains(id)).cloned().collect();
    if !secrets.is_empty() || !gone.is_empty() {
        vault().change(&secrets, &gone)?;
    }
    store.save_task(task)?;
    Ok(Outcome::Saved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_survives_the_form() {
        let database = Database::parse("mysql://shop@db.example:3307/shop").unwrap();
        let archive = What::Archive {
            source: Location { profile: Some(Uuid::new_v4()), path: "/www".into() },
            directory: "D:\\copies".into(),
            databases: vec![database],
            keep: 5,
            limit: Some(20 << 30),
            exclude: vec!["cache/**".into(), "*.log".into()],
        };
        let copy = What::Copy {
            source: Location { profile: Some(Uuid::new_v4()), path: "/www".into() },
            target: Location { profile: Some(Uuid::new_v4()), path: "/copy".into() },
            replace: true,
            mirror: false,
        };
        for what in [archive, copy] {
            let mut task = Task::new("night", When { days: 0b1_0001, at: 95 }, what);
            task.enabled = false;
            assert_eq!(Form::of(&task).build().unwrap(), task);
        }
    }

    #[test]
    fn a_relative_directory_and_a_wrong_number_are_refused() {
        let mut form = Form::new();
        (form.name, form.directory, form.path) = ("a".into(), "copies".into(), "www".into());
        assert!(form.build().is_err());
        (form.site, form.keep) = (Some(Uuid::new_v4()), "x".into());
        assert!(form.build().is_err());
        form.keep = "3".into();
        assert!(form.build().is_ok());
    }
}
