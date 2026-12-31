//! Profiles of servers together with import and export.

use std::collections::BTreeMap;
use std::path::PathBuf;

use egui::{RichText, ScrollArea, Ui};
use plikret_core::connection::FtpMode;
use plikret_core::exchange::{self, Format, Import};
use plikret_core::location::write_atomic;
use plikret_core::model::{AgentAccess, Auth, Environment, Profile, Protocol};
use plikret_core::text::printable;
use plikret_core::{Error, Result, msg, path as paths, t};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::Action;
use crate::dialogs::{Confirmed, Dialog};
use crate::engine::{Command, Engine};
use crate::icons::Icon;
use crate::sidebar::{Row, place};
use crate::theme::{palette, semibold};
use crate::widgets::{
    Kind, Tone, button, button_if, caption, card, choice, field, hint, input, named, notice, switch, title,
};

pub fn full_name(p: &Profile) -> String {
    if p.folder.is_empty() { p.name.clone() } else { format!("{}/{}", p.folder, p.name) }
}

const PROTOCOLS: [Protocol; 6] =
    [Protocol::Sftp, Protocol::Ftps, Protocol::FtpsImplicit, Protocol::Ftp, Protocol::WebDav, Protocol::S3];
const ENVIRONMENTS: [Environment; 4] = [Environment::Private, Environment::Dev, Environment::Test, Environment::Prod];

/// Way of logging in without its details.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Login {
    Password,
    Ask,
    Interactive,
    Key,
    Agent,
    Anonymous,
}

/// Profile being edited.
struct Form {
    profile: Profile,
    is_new: bool,
    port: String,
    login: Login,
    key: String,
    tags: String,
    limit: String,
    connections: String,
    encoding: String,
    /// New password; an empty field keeps the saved one.
    password: Zeroizing<String>,
    forget: bool,
    has_password: bool,
    access: AgentAccess,
}

struct Importing {
    file: PathBuf,
    format: Format,
    import: Import,
    chosen: Vec<bool>,
    passwords: bool,
}

struct Exporting {
    format: Format,
    passwords: bool,
}

#[derive(Default)]
pub struct Sites {
    query: String,
    form: Option<Form>,
    importing: Option<Importing>,
    exporting: Option<Exporting>,
}

fn number<T: std::str::FromStr + Default>(text: &str) -> Result<T> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(T::default());
    }
    text.parse().map_err(|_| Error::invalid(msg!("app.bad_number", text)))
}

impl Form {
    fn new(profile: Profile, is_new: bool, engine: &Engine) -> Self {
        let (login, key) = match &profile.auth {
            Auth::Password => (Login::Password, String::new()),
            Auth::Ask => (Login::Ask, String::new()),
            Auth::Interactive => (Login::Interactive, String::new()),
            Auth::Key { path } => (Login::Key, path.clone()),
            Auth::Agent => (Login::Agent, String::new()),
            Auth::Anonymous => (Login::Anonymous, String::new()),
        };
        let positive = |n: u32| if n == 0 { String::new() } else { n.to_string() };
        Self {
            port: profile.port.to_string(),
            login,
            key,
            tags: profile.tags.join(", "),
            limit: positive(profile.limit_kib),
            connections: positive(profile.max_connections.map_or(0, u32::from)),
            encoding: profile.encoding.clone().unwrap_or_default(),
            password: Zeroizing::default(),
            forget: false,
            has_password: engine.vault().contains(&profile.secret_id()),
            access: engine.store.agent_access().ok().and_then(|a| a.get(&profile.id).copied()).unwrap_or_default(),
            profile,
            is_new,
        }
    }

    fn finish(&self) -> Result<Profile> {
        let mut p = self.profile.clone();
        p.port = number(&self.port)?;
        p.limit_kib = number(&self.limit)?;
        p.max_connections = Some(number::<u8>(&self.connections)?).filter(|n| *n > 0);
        p.encoding = Some(self.encoding.trim().to_owned()).filter(|e| !e.is_empty());
        p.tags = self.tags.split(',').map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()).collect();
        p.folder = p.folder.trim_matches('/').to_owned();
        (p.name, p.host) = (p.name.trim().to_owned(), p.host.trim().to_owned());
        if !p.remote_root.is_empty() {
            p.remote_root = paths::normalize(&p.remote_root)?;
        }
        p.auth = match self.login {
            Login::Password => Auth::Password,
            Login::Ask => Auth::Ask,
            Login::Interactive => Auth::Interactive,
            Login::Key if self.key.trim().is_empty() => return Err(Error::invalid(msg!("app.key_needed"))),
            Login::Key => Auth::Key { path: self.key.trim().to_owned() },
            Login::Agent => Auth::Agent,
            Login::Anonymous => Auth::Anonymous,
        };
        p.validate()?;
        Ok(p)
    }

    fn show(&mut self, ui: &mut Ui, profiles: &[Profile]) {
        let p = &mut self.profile;
        ui.columns(2, |c| {
            field(&mut c[0], &t!("app.name"), &mut p.name, false);
            field(&mut c[1], &t!("app.folder"), &mut p.folder, false);
        });
        ui.columns(3, |c| {
            let before = p.protocol;
            let items = PROTOCOLS.map(|v| (v, v.label()));
            if choice(&mut c[0], &t!("app.protocol"), &mut p.protocol, &items)
                && self.port == before.default_port().to_string()
            {
                self.port = p.protocol.default_port().to_string();
            }
            field(&mut c[1], &t!("app.host"), &mut p.host, false);
            field(&mut c[2], &t!("app.port"), &mut self.port, false);
        });
        if p.protocol == Protocol::Ftp {
            notice(ui, &t!("app.plain_ftp"), Tone::Danger);
        }
        if p.protocol == Protocol::S3 {
            ui.columns(2, |c| {
                field(&mut c[0], &t!("app.bucket"), &mut p.s3.bucket, false);
                field(&mut c[1], &t!("app.region"), &mut p.s3.region, false);
            });
            switch(ui, &mut p.s3.path_style, &t!("app.path_style"));
        }
        ui.columns(3, |c| {
            field(&mut c[0], &t!("app.user"), &mut p.user, false);
            let mut items = vec![
                (Login::Password, t!("app.login_password")),
                (Login::Ask, t!("app.login_ask")),
                (Login::Anonymous, t!("app.login_anonymous")),
            ];
            if p.protocol == Protocol::Sftp {
                items.extend([
                    (Login::Key, t!("app.login_key")),
                    (Login::Agent, t!("app.login_agent")),
                    (Login::Interactive, t!("app.login_interactive")),
                ]);
            }
            choice(&mut c[1], &t!("app.login"), &mut self.login, &items);
            if matches!(self.login, Login::Password | Login::Key) {
                let label = match (self.login, self.has_password) {
                    (_, true) => t!("app.password_saved"),
                    (Login::Key, false) => t!("app.passphrase"),
                    _ => t!("app.password"),
                };
                field(&mut c[2], &label, &mut self.password, true);
            }
        });
        if self.login == Login::Key {
            caption(ui, &t!("app.key_file"));
            ui.horizontal(|ui| {
                named(ui.add(input(&mut self.key).desired_width(ui.available_width() - 150.0)), &t!("app.key_file"));
                if button(ui, &t!("app.browse"), Kind::Secondary).clicked()
                    && let Some(file) = rfd::FileDialog::new().pick_file()
                {
                    self.key = file.to_string_lossy().into_owned();
                }
            });
        }
        if self.has_password {
            switch(ui, &mut self.forget, &t!("app.forget_password"));
        }
        ui.columns(2, |c| {
            let items = ENVIRONMENTS.map(|v| (v, v.label()));
            choice(&mut c[0], &t!("app.environment"), &mut p.environment, &items);
            let items = AgentAccess::ALL.map(|v| (v, v.label()));
            choice(&mut c[1], &t!("app.agents"), &mut self.access, &items);
        });
        switch(ui, &mut p.read_only, &t!("app.read_only"));
        ui.columns(2, |c| {
            field(&mut c[0], &t!("app.remote_root"), &mut p.remote_root, false);
            field(&mut c[1], &t!("app.local_root"), &mut p.local_root, false);
        });
        ui.collapsing(t!("app.more"), |ui| {
            ui.columns(3, |c| {
                field(&mut c[0], &t!("app.limit"), &mut self.limit, false);
                field(&mut c[1], &t!("app.connections"), &mut self.connections, false);
                field(&mut c[2], &t!("app.encoding"), &mut self.encoding, false);
            });
            if p.protocol == Protocol::Sftp {
                let mut items = vec![(None, t!("app.no_jump"))];
                let hosts =
                    profiles.iter().filter(|o| o.protocol == Protocol::Sftp && o.id != p.id && o.jump.is_none());
                items.extend(hosts.map(|o| (Some(o.id), printable(&full_name(o)))));
                choice(ui, &t!("app.jump"), &mut p.jump, &items);
            }
            if matches!(p.protocol, Protocol::Ftp | Protocol::Ftps | Protocol::FtpsImplicit) {
                let modes = FtpMode::ALL.map(|m| (m, m.label()));
                choice(ui, &t!("app.ftp_mode"), &mut p.ftp_mode, &modes);
            }
            switch(ui, &mut p.bypass_proxy, &t!("app.bypass_proxy"));
            field(ui, &t!("app.tags"), &mut self.tags, false);
            field(ui, &t!("app.notes"), &mut p.notes, false);
        });
    }
}

/// Saves a profile with its password after all questions were answered.
pub fn save(engine: &Engine, profile: &Profile, password: Option<&Zeroizing<String>>) -> Result<()> {
    if let Some(password) = password {
        engine.vault().put(&profile.secret_id(), password)?;
    }
    engine.store.save_profile(profile)
}

impl Sites {
    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) {
        ui.horizontal(|ui| {
            if button(ui, &t!("app.new_connection"), Kind::Primary).clicked() {
                self.create(engine);
            }
            if button(ui, &t!("app.import"), Kind::Secondary).clicked() {
                self.pick_import(engine, actions);
            }
            if let Some(file) = filezilla_file()
                && button(ui, &t!("app.import_filezilla"), Kind::Secondary).clicked()
            {
                self.open_import(file, engine, actions);
            }
            if button_if(ui, !profiles.is_empty(), &t!("app.export"), Kind::Secondary).clicked() {
                self.export();
            }
        });
        ui.add_space(4.0);
        let height = ui.available_height();
        let list = (ui.available_width() * 0.3).clamp(190.0, 290.0);
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(list);
                ui.set_height(height);
                self.list(ui, engine, profiles);
            });
            ui.vertical(|ui| {
                ui.set_height(height);
                ScrollArea::vertical().id_salt("site").auto_shrink(false).show(ui, |ui| {
                    if self.importing.is_some() {
                        self.show_import(ui, engine, actions);
                    } else if self.exporting.is_some() {
                        self.show_export(ui, engine, profiles, actions);
                    } else if self.form.is_some() {
                        self.show_form(ui, engine, profiles, actions);
                    } else {
                        card(ui, |ui| {
                            title(ui, &t!("app.sites_empty"));
                            hint(ui, &t!("app.sites_hint"));
                            if profiles.is_empty() && button(ui, &t!("copies.have_copy"), Kind::Secondary).clicked() {
                                actions.push(Action::Copies);
                            }
                        });
                    }
                });
            });
        });
    }

    /// Whether a form with possibly unsaved changes is open.
    pub fn is_editing(&self) -> bool {
        self.form.is_some()
    }

    /// Starts an empty profile.
    pub fn create(&mut self, engine: &Engine) {
        self.form = Some(Form::new(Profile::new("", Protocol::Sftp, ""), true, engine));
        (self.importing, self.exporting) = (None, None);
    }

    pub fn pick_import(&mut self, engine: &Engine, actions: &mut Vec<Action>) {
        if let Some(file) = rfd::FileDialog::new().pick_file() {
            self.open_import(file, engine, actions);
        }
    }

    pub fn export(&mut self) {
        self.exporting = Some(Exporting { format: Format::FileZilla, passwords: false });
        (self.importing, self.form) = (None, None);
    }

    fn list(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile]) {
        named(
            ui.add(input(&mut self.query).hint_text(t!("app.search")).desired_width(f32::INFINITY)),
            &t!("app.search"),
        );
        let p = palette(ui.ctx());
        let current = self.form.as_ref().map(|f| f.profile.id);
        let mut opened = None;
        ScrollArea::vertical().id_salt("sites").auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let mut folder = None;
            for site in profiles.iter().filter(|p| p.matches(&self.query, None)) {
                if folder != Some(&site.folder) {
                    folder = Some(&site.folder);
                    if !site.folder.is_empty() {
                        ui.add_space(6.0);
                        let name = RichText::new(printable(&site.folder)).family(semibold()).size(12.0).color(p.faint);
                        ui.label(name);
                    }
                }
                let text = printable(&site.name);
                let row = Row {
                    icon: Icon::Server,
                    color: None,
                    text: &text,
                    indent: 0.0,
                    active: current == Some(site.id),
                    environment: Some(site.environment).filter(|e| *e != Environment::Private),
                };
                if place(ui, &row).clicked() {
                    opened = Some(site.clone());
                }
            }
        });
        if let Some(site) = opened {
            self.form = Some(Form::new(site, false, engine));
            (self.importing, self.exporting) = (None, None);
        }
    }

    fn show_form(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) {
        let Some(form) = &mut self.form else { return };
        let mut close = false;
        card(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            title(ui, &if form.is_new { t!("app.new_site") } else { printable(&full_name(&form.profile)) });
            let id = form.profile.id;
            if !form.is_new {
                ui.horizontal_wrapped(|ui| {
                    if button(ui, &t!("app.open_left"), Kind::Secondary).clicked() {
                        actions.push(Action::Open(0, Some(id)));
                    }
                    if button(ui, &t!("app.open_right"), Kind::Secondary).clicked() {
                        actions.push(Action::Open(1, Some(id)));
                    }
                    if button(ui, &t!("app.test"), Kind::Ghost).clicked() {
                        actions.push(Action::Send(Command::Test(id)));
                    }
                });
            }
            form.show(ui, profiles);
            ui.horizontal(|ui| {
                if button(ui, &t!("app.save"), Kind::Primary).clicked() {
                    match store_form(form, engine, profiles, actions) {
                        Ok(()) => close = true,
                        Err(Error::VaultLocked) => actions.push(Action::ask(Dialog::Unlock {
                            password: Zeroizing::default(),
                            problem: None,
                            retry: None,
                        })),
                        Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
                    }
                }
                if button(ui, &t!("app.cancel"), Kind::Ghost).clicked() {
                    close = true;
                }
                if !form.is_new && button(ui, &t!("app.delete"), Kind::Danger).clicked() {
                    let text = t!("app.delete_site", name = full_name(&form.profile));
                    actions.push(Action::ask(Dialog::confirm(text, None, Confirmed::DeleteProfile(id))));
                }
            });
        });
        if close {
            self.form = None;
        }
    }

    pub fn edit(&mut self, profile: Profile, engine: &Engine) {
        self.form = Some(Form::new(profile, false, engine));
    }

    pub fn close_form(&mut self) {
        self.form = None;
    }

    fn open_import(&mut self, file: PathBuf, engine: &Engine, actions: &mut Vec<Action>) {
        let read = || -> Result<Importing> {
            let data = Zeroizing::new(std::fs::read(&file)?);
            let format = Format::detect(&data).ok_or_else(|| Error::invalid(msg!("cli.unknown_format")))?;
            let mut import = Import::parse(format, &data, false)?;
            import.mark_duplicates(&engine.store.profiles()?);
            let chosen = import.items.iter().map(|i| !i.duplicate).collect();
            let passwords = import.items.iter().any(|i| i.has_password);
            Ok(Importing { file: file.clone(), format, import, chosen, passwords })
        };
        match read() {
            Ok(importing) => {
                self.importing = Some(importing);
                (self.form, self.exporting) = (None, None);
            }
            Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
        }
    }

    fn show_import(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        let Some(state) = &mut self.importing else { return };
        let mut close = false;
        card(ui, |ui| {
            title(ui, &t!("app.import_from", format = state.format.label()));
            hint(ui, &state.file.display().to_string());
            switch(ui, &mut state.passwords, &t!("app.import_passwords"));
            ScrollArea::vertical().id_salt("import").max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
                for (item, chosen) in state.import.items.iter().zip(&mut state.chosen) {
                    ui.horizontal(|ui| {
                        ui.add_enabled_ui(!item.duplicate, |ui| {
                            ui.checkbox(chosen, printable(&full_name(&item.profile)));
                        });
                        hint(ui, &item.profile.protocol.label());
                        if item.duplicate {
                            hint(ui, &t!("cli.duplicate"));
                        }
                    });
                    for note in &item.notes {
                        ui.indent("note", |ui| hint(ui, &printable(&note.to_string())));
                    }
                }
                for (name, reason) in &state.import.skipped {
                    hint(ui, &format!("{}: {}", printable(name), printable(&reason.to_string())));
                }
            });
            ui.horizontal(|ui| {
                let count = state.chosen.iter().filter(|c| **c).count();
                if button_if(ui, count > 0, &t!("app.import_count", count), Kind::Primary).clicked() {
                    match import(state, engine) {
                        Ok(text) => {
                            actions.extend([Action::Toast(text, Tone::Ok), Action::Reload]);
                            close = true;
                        }
                        Err(Error::VaultLocked) => actions.push(Action::ask(Dialog::Unlock {
                            password: Zeroizing::default(),
                            problem: None,
                            retry: None,
                        })),
                        Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
                    }
                }
                close |= button(ui, &t!("app.cancel"), Kind::Ghost).clicked();
            });
        });
        if close {
            self.importing = None;
        }
    }

    fn show_export(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) {
        let Some(state) = &mut self.exporting else { return };
        let mut close = false;
        card(ui, |ui| {
            title(ui, &t!("app.export"));
            let formats = [Format::FileZilla, Format::WinScp, Format::OpenSsh, Format::Plikret];
            choice(ui, &t!("app.format"), &mut state.format, &formats.map(|f| (f, f.label().to_owned())));
            if state.format.can_hold_passwords() {
                switch(ui, &mut state.passwords, &t!("app.export_passwords"));
            } else {
                state.passwords = false;
            }
            if state.passwords {
                notice(ui, &t!("app.export_warning"), Tone::Danger);
            }
            ui.horizontal(|ui| {
                if button(ui, &t!("app.save_as"), Kind::Primary).clicked()
                    && let Some(file) = rfd::FileDialog::new().set_file_name(state.format.default_file()).save_file()
                {
                    match export(state, engine, profiles, &file) {
                        Ok(notes) => {
                            close = true;
                            let done = t!("app.exported", count = profiles.len());
                            if notes.is_empty() {
                                actions.push(Action::Toast(done, Tone::Ok));
                            } else {
                                actions.push(Action::ask(Dialog::Notice { title: done, text: notes.join("\n") }));
                            }
                        }
                        Err(Error::VaultLocked) => actions.push(Action::ask(Dialog::Unlock {
                            password: Zeroizing::default(),
                            problem: None,
                            retry: None,
                        })),
                        Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
                    }
                }
                close |= button(ui, &t!("app.cancel"), Kind::Ghost).clicked();
            });
        });
        if close {
            self.exporting = None;
        }
    }
}

/// Saves the form; changes that weaken protection need a separate answer.
fn store_form(form: &Form, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) -> Result<()> {
    let p = form.finish()?;
    if profiles.iter().any(|o| o.id != p.id && o.name == p.name && o.folder == p.folder) {
        return Err(Error::Conflict(msg!("cli.name_taken", name = full_name(&p))));
    }
    let password = (!form.password.is_empty()).then(|| form.password.clone());
    if password.is_some() && engine.vault().is_locked() {
        return Err(Error::VaultLocked);
    }
    if form.forget && password.is_none() {
        engine.vault().remove(&p.secret_id())?;
    }
    let before = profiles.iter().find(|o| o.id == p.id);
    let weaker = before.is_some_and(|o| {
        (o.read_only && !p.read_only) || (o.environment == Environment::Prod && p.environment != Environment::Prod)
    });
    let (id, name) = (p.id, p.name.clone());
    if weaker {
        let expected = before.map(|o| o.name.clone());
        let change = Confirmed::SaveProfile(Box::new(p), password);
        actions.push(Action::ask(Dialog::confirm(t!("app.weaken"), expected, change)));
    } else {
        save(engine, &p, password.as_ref())?;
        actions.push(Action::Toast(t!("cli.saved", name), Tone::Ok));
    }
    let access = engine.store.agent_access()?.get(&id).copied().unwrap_or_default();
    if form.access > access {
        let text = t!("cli.agent_question", name = form.profile.name);
        let change = Confirmed::Agent(id, form.access);
        actions.push(Action::ask(Dialog::confirm(text, Some(form.profile.name.trim().to_owned()), change)));
    } else if form.access < access {
        engine.store.set_agent_access(id, form.access)?;
    }
    actions.push(Action::Reload);
    Ok(())
}

fn import(state: &Importing, engine: &Engine) -> Result<String> {
    let data = Zeroizing::new(std::fs::read(&state.file)?);
    let mut import = Import::parse(state.format, &data, state.passwords)?;
    if state.passwords && import.items.iter().any(|i| i.has_password) && engine.vault().is_locked() {
        return Err(Error::VaultLocked);
    }
    // The file may have changed since it was shown.
    let same = import.items.len() == state.import.items.len()
        && import.items.iter().zip(&state.import.items).all(|(a, b)| a.profile.identity() == b.profile.identity());
    if !same {
        return Err(Error::Conflict(msg!("app.import_changed")));
    }
    let mut chosen = state.chosen.iter();
    import.items.retain(|_| *chosen.next().unwrap_or(&false));
    let done = import.apply(&engine.store, &mut engine.vault())?;
    Ok(t!("cli.imported", added = done.added, duplicates = done.duplicates, passwords = done.passwords))
}

fn export(state: &Exporting, engine: &Engine, profiles: &[Profile], file: &std::path::Path) -> Result<Vec<String>> {
    let mut secrets: BTreeMap<Uuid, Zeroizing<String>> = BTreeMap::new();
    if state.passwords {
        for p in profiles {
            if let Some(secret) = engine.vault().get(&p.secret_id())? {
                secrets.insert(p.id, secret);
            }
        }
    }
    let export = exchange::export(state.format, profiles, &secrets)?;
    write_atomic(file, &export.content)?;
    Ok(export.report.iter().map(|(name, note)| format!("{name}: {note}")).collect())
}

/// Site manager of FileZilla installed on this computer.
fn filezilla_file() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("APPDATA")?).join("FileZilla")
    } else {
        PathBuf::from(std::env::var_os("HOME")?).join(".config/filezilla")
    };
    Some(base.join("sitemanager.xml")).filter(|f| f.is_file())
}
