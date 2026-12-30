//! Checking for new versions and installing them.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use egui::{Hyperlink, ProgressBar, Ui};
use plikret_core::system::{UPDATES, Updates as Mode};
use plikret_core::text::printable;
use plikret_core::{Result, t};
use plikret_net::proxy::Network;
use plikret_net::update::{PAGE, Release, Updater};
use tokio_util::sync::CancellationToken;

use crate::Action;
use crate::commands::Do;
use crate::engine::Engine;
use crate::widgets::{Kind, Tone, button, button_if, choice, hint, notice, title};

const CHECKED: &str = "updates-checked";
/// The program first does what the user opened it for.
const DELAY: Duration = Duration::from_secs(20);
const INTERVAL: chrono::Duration = chrono::Duration::hours(6);
/// Longer descriptions are read on the page of the release.
const NOTES: usize = 1200;

#[derive(Clone)]
pub enum State {
    Idle,
    Checking,
    Current,
    Found(Release),
    Loading(Release, f32),
    /// Downloaded and verified, waits for the installation.
    Ready(Release),
    Installing,
    /// The files were exchanged, so the program has to start again.
    Installed,
    Failed(String),
}

pub struct Updates {
    updater: Updater,
    state: Arc<Mutex<State>>,
    pub mode: Mode,
    started: Instant,
    checked: Option<DateTime<Utc>>,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Updates {
    pub fn load(engine: &Engine) -> Result<Self> {
        let updater = Updater::of_this_program()?;
        updater.clean();
        let state = updater.ready().map_or(State::Idle, State::Ready);
        Ok(Self {
            updater,
            state: Arc::new(Mutex::new(state)),
            mode: engine.store.setting(UPDATES)?.unwrap_or_default(),
            started: Instant::now(),
            checked: engine.store.setting(CHECKED)?,
        })
    }

    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    fn is_busy(&self) -> bool {
        matches!(*lock(&self.state), State::Checking | State::Loading(..) | State::Installing | State::Installed)
    }

    /// Version waiting for a decision of the user or for a quiet moment.
    pub fn waiting(&self) -> Option<Release> {
        match &*lock(&self.state) {
            State::Found(r) | State::Ready(r) => Some(r.clone()),
            _ => None,
        }
    }

    /// Whether a downloaded version may be installed without asking.
    pub fn is_automatic(&self) -> bool {
        self.mode == Mode::Auto && matches!(*lock(&self.state), State::Ready(_))
    }

    /// Starts a check when the time has come.
    pub fn tick(&mut self, engine: &Engine) {
        let waits = matches!(*lock(&self.state), State::Ready(_));
        if self.mode == Mode::Off || waits || self.is_busy() || self.started.elapsed() < DELAY {
            return;
        }
        // A clock moved backwards must not stop the checks.
        let now = Utc::now();
        if self.checked.is_none_or(|t| t > now || now - t >= INTERVAL) {
            self.check(engine);
        }
    }

    /// Updater that uses the current proxy settings.
    fn connected(&self, engine: &Engine) -> Option<Updater> {
        match Network::load(&engine.store, &engine.vault()) {
            Ok(network) => Some(self.updater.clone().through(network)),
            Err(e) => {
                *lock(&self.state) = State::Failed(e.message().to_string());
                None
            }
        }
    }

    pub fn check(&mut self, engine: &Engine) {
        if self.is_busy() {
            return;
        }
        self.checked = Some(Utc::now());
        if let Err(e) = engine.store.set_setting(CHECKED, &self.checked) {
            *lock(&self.state) = State::Failed(e.message().to_string());
            return;
        }
        let Some(updater) = self.connected(engine) else { return };
        let (state, ctx) = (self.state.clone(), engine.context());
        let automatic = self.mode == Mode::Auto;
        *lock(&state) = State::Checking;
        engine.spawn(async move {
            let next = match updater.check().await {
                Ok(None) => State::Current,
                Ok(Some(release)) if updater.ready().is_some_and(|r| r.version == release.version) => {
                    State::Ready(release)
                }
                // A version that did not start here waits for the user or for its successor.
                Ok(Some(release)) if automatic && updater.failed().as_ref() != Some(&release.version) => {
                    load(&updater, &state, &ctx, release).await
                }
                Ok(Some(release)) => State::Found(release),
                Err(e) => State::Failed(e.message().to_string()),
            };
            *lock(&state) = next;
            ctx.request_repaint();
        });
    }

    /// Downloads the found version when needed, and installs it.
    pub fn install(&self, engine: &Engine) {
        let Some(release) = self.waiting() else { return };
        let Some(updater) = self.connected(engine) else { return };
        let (state, ctx) = (self.state.clone(), engine.context());
        let downloaded = matches!(*lock(&state), State::Ready(_));
        *lock(&state) = if downloaded { State::Installing } else { State::Loading(release.clone(), 0.0) };
        engine.spawn(async move {
            let mut next = if downloaded { State::Ready(release) } else { load(&updater, &state, &ctx, release).await };
            if let State::Ready(_) = next {
                *lock(&state) = State::Installing;
                ctx.request_repaint();
                let done = tokio::task::spawn_blocking(move || updater.install()).await;
                next = match done {
                    Ok(Ok(_)) => State::Installed,
                    Ok(Err(e)) => State::Failed(e.message().to_string()),
                    Err(e) => State::Failed(e.to_string()),
                };
            }
            *lock(&state) = next;
            ctx.request_repaint();
        });
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        title(ui, &t!("app.updates"));
        let modes = Mode::ALL.map(|m| {
            let text = match m {
                Mode::Auto => t!("app.updates_auto"),
                Mode::Notify => t!("app.updates_notify"),
                Mode::Off => t!("app.updates_off"),
            };
            (m, text)
        });
        if choice(ui, &t!("app.updates_mode"), &mut self.mode, &modes) {
            actions.push(Action::check(engine.store.set_setting(UPDATES, &self.mode)));
        }
        hint(ui, &t!("app.updates_hint"));
        let state = self.state();
        match &state {
            State::Failed(text) => notice(ui, text, Tone::Danger),
            State::Current => notice(ui, &t!("app.update_current"), Tone::Ok),
            State::Loading(release, part) => {
                hint(ui, &t!("app.update_loading", version = release.version));
                ui.add(ProgressBar::new(*part).desired_height(6.0));
            }
            State::Installing | State::Installed => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    hint(ui, &t!("app.update_installing"));
                });
            }
            State::Found(release) | State::Ready(release) => {
                let version = &release.version;
                let ready = matches!(state, State::Ready(_));
                let text = if ready { t!("app.update_ready", version) } else { t!("app.update_found", version) };
                notice(ui, &text, Tone::Info);
                let notes: String = release.notes().chars().take(NOTES).collect();
                for line in notes.lines() {
                    ui.label(printable(line));
                }
            }
            State::Idle | State::Checking => {}
        }
        ui.horizontal(|ui| {
            if self.waiting().is_some() {
                let free = !engine.is_working();
                let install = button_if(ui, free, &t!("app.update_install"), Kind::Primary);
                let install = if free { install } else { install.on_disabled_hover_text(t!("app.update_after_work")) };
                if install.clicked() {
                    self.install(engine);
                }
            } else if matches!(state, State::Checking) {
                ui.spinner();
                hint(ui, &t!("app.update_checking"));
            } else if !self.is_busy() && button(ui, &t!("app.update_check"), Kind::Secondary).clicked() {
                actions.push(Action::Do(Do::Update));
            }
            ui.add(Hyperlink::from_label_and_url(t!("app.update_page"), PAGE));
        });
        let current = t!("app.version", version = self.updater.current());
        let checked = self.checked.map(|t| t.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M"));
        hint(ui, &checked.map_or(current.clone(), |time| format!("{current} · {}", t!("app.update_checked", time))));
    }
}

async fn load(updater: &Updater, state: &Mutex<State>, ctx: &egui::Context, release: Release) -> State {
    let shown = release.clone();
    let progress = |done: u64, total: u64| {
        #[allow(clippy::cast_precision_loss)]
        let part = done as f32 / total.max(1) as f32;
        *lock(state) = State::Loading(shown.clone(), part);
        ctx.request_repaint_after(Duration::from_millis(100));
    };
    match updater.download(&CancellationToken::new(), progress).await {
        Ok(Some(release)) => State::Ready(release),
        Ok(None) => State::Current,
        Err(e) => State::Failed(e.message().to_string()),
    }
}

/// Installs a downloaded version after the window was closed.
pub fn install_after_closing() {
    let Ok(updater) = Updater::of_this_program() else { return };
    let trusted = updater.ready().is_some_and(|r| updater.failed().as_ref() != Some(&r.version));
    if trusted && let Err(e) = updater.install() {
        eprintln!("{e}");
    }
}
