//! Settings of the program, the vault and trusted servers.

use std::time::Duration;

use egui::{ScrollArea, ThemePreference, Ui};
use plikret_core::flow::{HOURS, Hours, LIMIT, RETRY, Retry, format_time, parse_time};
use plikret_core::i18n::{self, LANGUAGE, Language};
use plikret_core::location::install_dir;
use plikret_core::model::Profile;
use plikret_core::store::TrustedHost;
use plikret_core::system::{self, BACKGROUND};
use plikret_core::text::printable;
use plikret_core::{Error, Result, t};
use plikret_net::queue::DEFAULT_PARALLEL;
use plikret_net::update::PROGRAM;
use zeroize::Zeroizing;

use crate::Action;
use crate::commands::Do;
use crate::copies::Copies;
use crate::dialogs::{self, Confirmed, Dialog};
use crate::editing::Editing;
use crate::engine::{Engine, PARALLEL, VERIFY};
use crate::network::Network;
use crate::theme::mono;
use crate::updates::Updates;
use crate::widgets::{Kind, Tone, button, button_if, card, choice, field, hint, notice, switch, title};

const THEME: &str = "theme";
const IDLE: &str = "idle-lock-minutes";
/// Shorter passwords would make the key derivation the only protection.
const MIN_PASSWORD: usize = 10;

pub struct Settings {
    language: Language,
    pub theme: String,
    parallel: usize,
    limit: String,
    retry: Retry,
    hours: Hours,
    /// Hours and the limit as typed by the user.
    typed_hours: [String; 3],
    verify: bool,
    /// Minutes without activity after which the vault is locked.
    idle: u64,
    /// The program keeps working after its window is closed.
    pub background: bool,
    autostart: bool,
    pub updates: Updates,
    pub network: Network,
    password: Zeroizing<String>,
    repeated: Zeroizing<String>,
    pub hosts: Vec<TrustedHost>,
    pub copies: Copies,
}

impl Settings {
    pub fn load(engine: &Engine) -> Result<Self> {
        let store = &engine.store;
        let limit: u32 = store.setting(LIMIT)?.unwrap_or(0);
        let hours: Hours = store.setting(HOURS)?.unwrap_or(Hours { from: 8 * 60, to: 16 * 60, ..Hours::default() });
        Ok(Self {
            retry: store.setting(RETRY)?.unwrap_or(Retry::PATIENT),
            hours,
            typed_hours: typed(hours),
            language: i18n::current(),
            theme: store.setting(THEME)?.unwrap_or_else(|| "system".into()),
            parallel: store.setting(PARALLEL)?.unwrap_or(DEFAULT_PARALLEL),
            limit: if limit == 0 { String::new() } else { limit.to_string() },
            verify: store.setting(VERIFY)?.unwrap_or(false),
            idle: store.setting(IDLE)?.unwrap_or(0),
            background: store.setting(BACKGROUND)?.unwrap_or(false),
            // Another program may forbid reading the entry, which must not stop the window.
            autostart: system::starts_with_system(&install_dir()?.join(PROGRAM)).unwrap_or(false),
            updates: Updates::load(engine)?,
            network: Network::load(engine)?,
            password: Zeroizing::default(),
            repeated: Zeroizing::default(),
            hosts: store.trusted_hosts()?,
            copies: Copies::default(),
        })
    }

    /// Reads settings changed by another computer.
    pub fn refresh(&mut self, engine: &Engine) -> Result<()> {
        if let Some(language) = engine.store.setting(LANGUAGE)? {
            i18n::set(language);
        }
        let copies = std::mem::take(&mut self.copies);
        *self = Self { copies, ..Self::load(engine)? };
        engine.queue.set_parallel(self.parallel);
        engine.hub.limit.set_hours(self.usual(), self.hours);
        engine.queue.set_retry(self.retry);
        engine.context().set_theme(self.preference());
        Ok(())
    }

    pub fn preference(&self) -> ThemePreference {
        match self.theme.as_str() {
            "dark" => ThemePreference::Dark,
            "light" => ThemePreference::Light,
            _ => ThemePreference::System,
        }
    }

    pub fn set_theme(&mut self, theme: &str, engine: &Engine) -> Result<()> {
        self.theme = theme.into();
        engine.store.set_setting(THEME, &self.theme)
    }

    pub fn idle_time(&self) -> Option<Duration> {
        (self.idle > 0).then(|| Duration::from_secs(self.idle * 60))
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        editing: &mut Editing,
        engine: &Engine,
        profiles: &[Profile],
        actions: &mut Vec<Action>,
    ) {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            card(ui, |ui| self.general(ui, engine, actions));
            #[cfg(feature = "screenshots")]
            if self.network.is_example() {
                ui.scroll_to_cursor(Some(egui::Align::TOP));
            }
            card(ui, |ui| self.network.copying(ui, engine, actions));
            card(ui, |ui| self.flow(ui, engine, actions));
            card(ui, |ui| self.network.connections(ui, engine, actions));
            card(ui, |ui| editor(ui, editing, engine, actions));
            card(ui, |ui| self.background(ui, engine, actions));
            card(ui, |ui| self.updates.show(ui, engine, actions));
            card(ui, |ui| self.copies.show(ui, engine, profiles, actions));
            card(ui, |ui| self.vault(ui, engine, actions));
            card(ui, |ui| self.trusted(ui, actions));
            card(ui, |ui| data(ui, engine, actions));
        });
    }

    fn general(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        let store = &engine.store;
        title(ui, &t!("app.general"));
        ui.columns(2, |c| {
            let items = [Language::Pl, Language::En].map(|l| (l, l.name().to_owned()));
            if choice(&mut c[0], &t!("cli.language"), &mut self.language, &items) {
                i18n::set(self.language);
                actions.push(Action::check(store.set_setting(LANGUAGE, &self.language)));
            }
            let themes =
                [("system", t!("app.theme_system")), ("dark", t!("app.theme_dark")), ("light", t!("app.theme_light"))]
                    .map(|(v, text)| (v.to_owned(), text));
            if choice(&mut c[1], &t!("app.theme"), &mut self.theme, &themes) {
                c[1].ctx().set_theme(self.preference());
                actions.push(Action::check(store.set_setting(THEME, &self.theme)));
            }
        });
        ui.columns(2, |c| {
            let counts: Vec<_> = (1..=16).map(|n: usize| (n, n.to_string())).collect();
            if choice(&mut c[0], &t!("app.parallel"), &mut self.parallel, &counts) {
                engine.queue.set_parallel(self.parallel);
                actions.push(Action::check(store.set_setting(PARALLEL, &self.parallel)));
            }
            let limit = field(&mut c[1], &t!("app.total_limit"), &mut self.limit, false);
            if limit.lost_focus() {
                let kib: u32 = self.limit.trim().parse().unwrap_or(0);
                self.limit = if kib == 0 { String::new() } else { kib.to_string() };
                engine.hub.limit.set_hours(kib, self.hours);
                actions.push(Action::check(store.set_setting(LIMIT, &kib)));
            }
        });
        if switch(ui, &mut self.verify, &t!("app.verify")).changed() {
            actions.push(Action::check(store.set_setting(VERIFY, &self.verify)));
        }
        hint(ui, &t!("app.verify_hint"));
    }

    fn usual(&self) -> u32 {
        self.limit.trim().parse().unwrap_or(0)
    }

    fn flow(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        let store = &engine.store;
        title(ui, &t!("flow.retries"));
        let mut changed = false;
        let attempts = numbers(&[0, 1, 3, 5, 10, 20], self.retry.attempts, |n| n.to_string());
        let pauses = numbers(&[1, 2, 5, 10, 30, 60], self.retry.delay, |n| t!("flow.seconds", count = n));
        let waits = numbers(&[0, 10, 30, 60, 240, 720], self.retry.wait, |n| {
            if n == 0 { t!("flow.no_waiting") } else { t!("app.minutes", count = n) }
        });
        ui.columns(2, |c| {
            changed |= choice(&mut c[0], &t!("flow.attempts"), &mut self.retry.attempts, &attempts);
            changed |= choice(&mut c[1], &t!("flow.delay"), &mut self.retry.delay, &pauses);
        });
        changed |= choice(ui, &t!("flow.wait"), &mut self.retry.wait, &waits);
        hint(ui, &t!("flow.wait_hint"));
        if changed {
            engine.queue.set_retry(self.retry);
            actions.push(Action::check(store.set_setting(RETRY, &self.retry)));
        }

        ui.add_space(6.0);
        let mut changed = switch(ui, &mut self.hours.enabled, &t!("flow.hours")).changed();
        if self.hours.enabled {
            ui.columns(3, |c| {
                let names = [t!("flow.from"), t!("flow.to"), t!("flow.hours_limit")];
                for ((ui, name), text) in c.iter_mut().zip(names).zip(&mut self.typed_hours) {
                    changed |= field(ui, &name, text, false).lost_focus();
                }
            });
        }
        hint(ui, &t!("flow.hours_hint"));
        if changed {
            let read = || -> Result<Hours> {
                let [from, to, kib] = &self.typed_hours;
                let kib = if kib.trim().is_empty() { 0 } else { kib.trim().parse().unwrap_or(self.hours.kib) };
                Ok(Hours { from: parse_time(from)?, to: parse_time(to)?, kib, ..self.hours })
            };
            match read() {
                Ok(hours) => {
                    self.hours = hours;
                    engine.hub.limit.set_hours(self.usual(), hours);
                    actions.push(Action::check(store.set_setting(HOURS, &hours)));
                }
                Err(e) => actions.push(Action::Toast(e.message().to_string(), Tone::Warn)),
            }
            self.typed_hours = typed(self.hours);
        }
    }

    fn background(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        title(ui, &t!("app.background"));
        let items = [(false, t!("app.background_off")), (true, t!("app.background_on"))];
        let mut change = choice(ui, &t!("app.background_mode"), &mut self.background, &items);
        if change && !self.background {
            self.autostart = false;
        }
        hint(ui, &if self.background { t!("app.background_on_hint") } else { t!("app.background_off_hint") });
        if self.background {
            change |= switch(ui, &mut self.autostart, &t!("app.autostart")).changed();
            hint(ui, &t!("app.autostart_hint"));
        }
        if change {
            let done = install_dir().and_then(|dir| {
                system::configure(&engine.store, &dir.join(PROGRAM), Some(self.background), Some(self.autostart))
            });
            actions.push(Action::check(done));
        }
        if button(ui, &t!("app.restart"), Kind::Secondary).clicked() {
            actions.push(Action::Do(Do::Restart));
        }
    }

    fn vault(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        title(ui, &t!("app.vault"));
        let (locked, has_password, mut account) = {
            let vault = engine.vault();
            (vault.is_locked(), vault.has_password(), vault.opens_with_account())
        };
        if locked {
            notice(ui, &t!("error.vault_locked"), Tone::Warn);
            if button(ui, &t!("app.unlock"), Kind::Primary).clicked() {
                let dialog = Dialog::Unlock { password: Zeroizing::default(), problem: None, retry: None };
                actions.push(Action::ask(dialog));
            }
            return;
        }
        hint(ui, &if has_password { t!("app.vault_has_password") } else { t!("app.vault_no_password") });
        ui.columns(2, |c| {
            field(&mut c[0], &t!("app.new_password"), &mut self.password, true);
            field(&mut c[1], &t!("app.repeat_password"), &mut self.repeated, true);
        });
        let long = self.password.chars().count() >= MIN_PASSWORD;
        if !self.password.is_empty() && !long {
            hint(ui, &t!("app.short_password", count = MIN_PASSWORD));
        }
        if button_if(ui, long && *self.password == *self.repeated, &t!("app.set_password"), Kind::Secondary).clicked() {
            let done = engine.vault().set_password(&self.password);
            (self.password, self.repeated) = Default::default();
            actions.push(Action::after(done));
        }
        if has_password && switch(ui, &mut account, &t!("app.vault_account")).changed() {
            actions.push(Action::after(engine.vault().set_account_unlock(account)));
        }
        if has_password {
            let minutes = [0_u64, 5, 15, 30, 60]
                .map(|m| (m, if m == 0 { t!("app.never") } else { t!("app.minutes", count = m) }));
            if choice(ui, &t!("app.idle_lock"), &mut self.idle, &minutes) {
                actions.push(Action::check(engine.store.set_setting(IDLE, &self.idle)));
            }
            if button(ui, &t!("app.lock_now"), Kind::Secondary).clicked() {
                lock(engine);
            }
        }
    }

    fn trusted(&self, ui: &mut Ui, actions: &mut Vec<Action>) {
        title(ui, &t!("app.trusted"));
        if self.hosts.is_empty() {
            hint(ui, &t!("app.trusted_empty"));
        }
        for host in &self.hosts {
            ui.horizontal(|ui| {
                ui.label(printable(&host.host));
                ui.label(mono(&host.fingerprint));
                if button(ui, &t!("app.forget"), Kind::Ghost).clicked() {
                    let text = t!("cli.forget_question", host = host.host);
                    let change = Confirmed::ForgetHost(host.host.clone());
                    actions.push(Action::ask(Dialog::confirm(text, None, change)));
                }
            });
        }
    }
}

fn typed(hours: Hours) -> [String; 3] {
    let kib = if hours.kib == 0 { String::new() } else { hours.kib.to_string() };
    [format_time(hours.from), format_time(hours.to), kib]
}

/// Usual values of a list together with the current one, which may come from
/// the command line.
fn numbers(usual: &[u32], current: u32, label: impl Fn(u32) -> String) -> Vec<(u32, String)> {
    let mut all = usual.to_vec();
    all.push(current);
    all.sort_unstable();
    all.dedup();
    all.into_iter().map(|n| (n, label(n))).collect()
}

fn editor(ui: &mut Ui, editing: &mut Editing, engine: &Engine, actions: &mut Vec<Action>) {
    title(ui, &t!("app.editor"));
    let mut changed = dialogs::editor(ui, &mut editing.editor);
    changed |= choice(ui, &t!("app.editor_after"), &mut editing.automatic, &dialogs::after_saving());
    hint(ui, &t!("app.editor_after_hint"));
    changed |= switch(ui, &mut editing.double_click, &t!("app.editor_double_click")).changed();
    if changed {
        actions.push(Action::check(editing.save(engine)));
    }
}

/// Locks the vault together with everything that was opened with it.
pub fn lock(engine: &Engine) {
    engine.vault().lock();
    engine.hub.disconnect();
    engine.tunnels().clear();
}

fn data(ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
    title(ui, &t!("app.data"));
    ui.label(mono(&engine.data.root().display().to_string()));
    hint(ui, &t!("app.data_hint"));
    if button_if(ui, !engine.is_working(), &t!("app.move_data"), Kind::Secondary).clicked()
        && let Some(target) = rfd::FileDialog::new().pick_folder()
    {
        let work = || -> Result<String> {
            engine.store.checkpoint()?;
            let moved = engine.data.relocate(&install_dir()?, &target)?;
            Ok(t!("cli.data_moved", new = moved.root().display(), old = engine.data.root().display()))
        };
        // The open database still belongs to the previous directory.
        match work() {
            Ok(text) => actions.push(Action::Moved(text)),
            Err(e) => actions.push(Action::after(Err::<(), Error>(e))),
        }
    }
}
