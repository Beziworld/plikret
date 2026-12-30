//! Window of Plikret.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod compare;
mod dialogs;
mod engine;
mod files;
mod frame;
mod icons;
mod plans;
mod projects;
#[cfg(feature = "screenshots")]
mod screenshots;
mod settings;
mod sidebar;
mod sites;
mod theme;
mod transfers;
mod tray;
mod updates;
mod widgets;

use std::fs::{File, TryLockError};
use std::panic::AssertUnwindSafe;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, CornerRadius, CursorIcon, Frame, Key, Layout, Margin, Panel, PointerButton, Rect, RichText, Sense,
    Stroke, TextureHandle, Theme, Ui, UiBuilder, ViewportCommand, pos2, vec2,
};
use eframe::epaint::StrokeKind;
use plikret_core::i18n::{self, LANGUAGE, Language};
use plikret_core::location::DataDir;
use plikret_core::model::{Location, Profile, TransferState};
use plikret_core::path as paths;
use plikret_core::store::Store;
use plikret_core::system::{self, HIDDEN, Signal};
use plikret_core::text::printable;
use plikret_core::{Error, Result, msg, t};
use plikret_net::local;
use plikret_net::update::SELF_TEST;
use uuid::Uuid;

use crate::commands::{Chosen, Do, Search};
use crate::dialogs::{Confirmed, Dialog};
use crate::engine::{Command, Engine, Event, Side, is_empty};
use crate::files::Around;
use crate::icons::Icon;
use crate::plans::{History, Review};
use crate::projects::Projects;
use crate::settings::Settings;
use crate::sidebar::{Lists, Sidebar};
use crate::sites::Sites;
use crate::theme::palette;
use crate::transfers::{TABS, Transfers};
use crate::tray::{Tray, Wish};
use crate::widgets::{Kind, Tone, divider, icon, icon_button, icon_text, toggle_icon};

/// How long a short message stays visible.
const TOAST: Duration = Duration::from_secs(5);
/// How often plans of other programs are looked for.
const WATCH: Duration = Duration::from_secs(3);

/// Result of an interaction, carried out after the frame was drawn.
pub enum Action {
    Send(Command),
    Ask(Box<Dialog>),
    Do(Do),
    Confirmed(Confirmed),
    /// Opens the initial directory of a server or of this computer.
    Open(Side, Option<Uuid>),
    /// Copies the selection of a panel to the other one.
    Transfer(Side),
    Activate(Side),
    /// Opens a directory below the shown one.
    Enter(Side, String),
    /// Goes up by the given number of directories.
    Ascend(Side, usize),
    Visit(Location),
    Unbookmark(Location),
    /// Opens both ends of a project.
    OpenTarget(Uuid, String),
    EditProject(Uuid),
    EditSite(Uuid),
    Toast(String, Tone),
    /// Reads lists from the database again.
    Reload,
    /// The data directory changed, so the program has to be closed.
    Moved(String),
    Nothing,
}

impl Action {
    pub fn ask(dialog: Dialog) -> Self {
        Self::Ask(Box::new(dialog))
    }

    /// Reads the lists again after a change, or explains why it failed.
    pub fn after<T>(result: Result<T>) -> Self {
        result.map_or_else(|e| Self::ask(Dialog::problem(e.message().to_string())), |_| Self::Reload)
    }

    /// Reports only a failure.
    pub fn check<T>(result: Result<T>) -> Self {
        result.map_or_else(|e| Self::ask(Dialog::problem(e.message().to_string())), |_| Self::Nothing)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Files,
    Sites,
    Projects,
    Consents,
    History,
    Settings,
}

impl View {
    pub fn label(self) -> String {
        match self {
            Self::Files => t!("app.files_view"),
            Self::Sites => t!("app.sites_view"),
            Self::Projects => t!("app.projects_view"),
            Self::Consents => t!("app.consents_view"),
            Self::History => t!("app.history_view"),
            Self::Settings => t!("app.settings_view"),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Files => Icon::Folder,
            Self::Sites => Icon::Server,
            Self::Projects => Icon::Layers,
            Self::Consents => Icon::ShieldCheck,
            Self::History => Icon::History,
            Self::Settings => Icon::Settings,
        }
    }
}

const ARRANGEMENT: &str = "window-arrangement";
const BOOKMARKS: &str = "bookmarks";

/// Parts of the window chosen by the user.
#[derive(Clone, Copy, PartialEq)]
struct Arrangement {
    sidebar: bool,
    dock: bool,
    link: bool,
    compare: bool,
    differences: bool,
    sidebar_width: f32,
    dock_height: f32,
    /// Part of the width that belongs to the left panel.
    split: f32,
}

type Stored = ((bool, bool, bool, bool), (f32, f32, f32));

impl Arrangement {
    fn load(store: &Store) -> Result<Self> {
        let default = ((true, true, false, false), (244.0, 212.0, 0.5));
        let ((sidebar, dock, link, compare), (width, height, split)) =
            store.setting::<Stored>(ARRANGEMENT)?.unwrap_or(default);
        Ok(Self {
            sidebar,
            dock,
            link,
            compare,
            differences: false,
            sidebar_width: width.clamp(200.0, 380.0),
            dock_height: height.clamp(120.0, 480.0),
            split: split.clamp(0.25, 0.75),
        })
    }

    fn save(self, store: &Store) -> Result<()> {
        let stored: Stored = (
            (self.sidebar, self.dock, self.link, self.compare),
            (self.sidebar_width.round(), self.dock_height.round(), self.split),
        );
        store.set_setting(ARRANGEMENT, &stored)
    }
}

pub struct App {
    pub engine: Engine,
    inbox: Receiver<Event>,
    pub view: View,
    pub panels: [files::Panel; 2],
    active: Side,
    pub dialogs: Vec<Dialog>,
    toasts: Vec<(Instant, String, Tone)>,
    profiles: Vec<Profile>,
    sites: Sites,
    pub projects: Projects,
    pub transfers: Transfers,
    sidebar: Sidebar,
    pub search: Search,
    bookmarks: Vec<(String, Location)>,
    arrangement: Arrangement,
    /// Arrangement known to the database.
    saved: Arrangement,
    /// Listings for which the differences were computed.
    compared: Option<[u64; 2]>,
    logo: Option<TextureHandle>,
    history: History,
    settings: Settings,
    activity: Instant,
    watched: Instant,
    closing: bool,
    /// The user wants to end the program, not only to close its window.
    quitting: bool,
    hidden: bool,
    tray: Option<Tray>,
    /// The system refused to show the icon, so the window must stay reachable.
    tray_failed: bool,
    wishes: Receiver<Wish>,
    wish: Sender<Wish>,
    exit: Arc<Exit>,
    #[cfg(feature = "screenshots")]
    script: Option<screenshots::Script>,
}

impl App {
    fn new(ctx: &egui::Context, data: DataDir, store: Arc<Store>, exit: Arc<Exit>) -> Result<Self> {
        theme::apply(ctx);
        let (engine, inbox) = Engine::start(data, store, ctx.clone())?;
        let settings = Settings::load(&engine)?;
        ctx.set_theme(settings.preference());
        let arrangement = Arrangement::load(&engine.store)?;
        let bookmarks = engine.store.setting(BOOKMARKS)?.unwrap_or_default();
        let (wish, wishes) = channel();
        let (sender, waker, ending) = (wish.clone(), ctx.clone(), exit.clone());
        system::listen(engine.data.root(), move |signal| {
            // A program that is already closing starts again instead.
            if signal == Signal::Show && ending.closed.load(Ordering::SeqCst) {
                ending.restart.store(true, Ordering::SeqCst);
            }
            let _ = sender.send(signal.into());
            waker.request_repaint();
        })?;
        let mut app = Self {
            engine,
            inbox,
            view: View::Files,
            panels: [files::Panel::new(0), files::Panel::new(1)],
            active: 0,
            dialogs: Vec::new(),
            toasts: Vec::new(),
            profiles: Vec::new(),
            sites: Sites::default(),
            projects: Projects::default(),
            transfers: Transfers::default(),
            sidebar: Sidebar::default(),
            search: Search::default(),
            bookmarks,
            arrangement,
            saved: arrangement,
            compared: None,
            logo: frame::logo(ctx),
            history: History::default(),
            settings,
            activity: Instant::now(),
            watched: Instant::now(),
            closing: false,
            quitting: false,
            hidden: exit.hidden.load(Ordering::SeqCst),
            tray: None,
            tray_failed: false,
            wishes,
            wish,
            exit,
            #[cfg(feature = "screenshots")]
            script: screenshots::Script::from_arguments(),
        };
        app.reload();
        app.act(vec![Action::Open(0, None), Action::Open(1, None)], ctx);
        if app.profiles.is_empty() {
            app.view = View::Sites;
        }
        Ok(app)
    }

    pub fn reload(&mut self) {
        let mut load = || -> Result<()> {
            self.profiles = self.engine.store.profiles()?;
            self.profiles.sort_by_key(|p| (p.folder.to_lowercase(), p.name.to_lowercase()));
            self.projects.list = self.engine.store.projects()?;
            self.settings.hosts = self.engine.store.trusted_hosts()?;
            self.history.reload(&self.engine)
        };
        if let Err(e) = load() {
            self.dialogs.push(Dialog::problem(e.message().to_string()));
        }
    }

    fn receive(&mut self, ctx: &egui::Context) {
        let mut actions = Vec::new();
        while let Ok(event) = self.inbox.try_recv() {
            match event {
                Event::Listed { side, number, path, entries } => self.panels[side].listed(number, path, entries),
                Event::Planned { plan, after, ask } => {
                    if is_empty(&plan) && matches!(after, engine::After::Nothing) {
                        actions.push(Action::Toast(t!("app.nothing_to_do"), Tone::Info));
                        continue;
                    }
                    let after_copy = after.clone();
                    match Review::new(&self.engine, plan, after) {
                        // Only empty directories and links were chosen, so there is no file to protect.
                        Ok(review) if review.has_no_actions() => {
                            if let engine::After::Clear { root, names } = after_copy {
                                let text = t!("app.delete_empty", count = names.len());
                                actions.push(Action::ask(Dialog::confirm(text, None, Confirmed::Clear(root, names))));
                            }
                        }
                        Ok(review) if !ask && review.is_harmless() => match review.approve(&self.engine) {
                            Ok(command) => actions.extend(command.map(Action::Send)),
                            Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
                        },
                        Ok(review) => self.dialogs.push(Dialog::Review(Box::new(review))),
                        Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
                    }
                }
                Event::Executed(done) => {
                    let stopped = |s| matches!(s, TransferState::Paused | TransferState::Cancelled);
                    let expected = !done.items.is_empty()
                        && done.items.iter().all(|i| i.state == TransferState::Done || stopped(i.state));
                    if done.code == 0 {
                        actions.push(Action::Toast(t!("app.done", count = done.items.len()), Tone::Ok));
                    } else if expected {
                        actions.push(Action::Toast(t!("app.stopped"), Tone::Warn));
                    } else {
                        actions.push(Action::ask(Dialog::Report(done)));
                    }
                    for panel in &mut self.panels {
                        actions.push(Action::Send(panel.refresh()));
                    }
                    actions.push(Action::Reload);
                }
                Event::Changed(place) => {
                    for panel in self.panels.iter_mut().filter(|p| p.place == place) {
                        actions.push(Action::Send(panel.refresh()));
                    }
                    actions.push(Action::Reload);
                }
                Event::Connected(name) => actions.push(Action::Toast(t!("cli.connected", name), Tone::Ok)),
                Event::Failed { error: Error::Cancelled, command } => {
                    if let Command::List { side, number, .. } = command {
                        self.panels[side].failed(number, Error::Cancelled.message().to_string());
                    }
                }
                Event::Failed { command, error } => {
                    if let Command::List { side, number, .. } = &command {
                        self.panels[*side].failed(*number, error.message().to_string());
                        let question =
                            matches!(error, Error::UnknownHost { .. } | Error::HostChanged { .. } | Error::VaultLocked);
                        if !question {
                            continue;
                        }
                    }
                    // Two panels may ask about the same server at once.
                    actions.push(Action::ask(Dialog::for_error(command, error)));
                    actions.push(Action::Reload);
                }
                Event::Asked { title, questions, answer } => {
                    let answers = questions.iter().map(|_| Default::default()).collect();
                    self.dialogs.push(Dialog::Questions { title, questions, answers, answer: Some(answer) });
                }
            }
        }
        self.act(actions, ctx);
    }

    pub fn act(&mut self, actions: Vec<Action>, ctx: &egui::Context) {
        for action in actions {
            match action {
                Action::Send(command) => self.engine.send(command),
                Action::Ask(dialog) => self.dialogs.push(*dialog),
                Action::Do(command) => self.run(command, ctx),
                Action::Confirmed(change) => {
                    if let Err(e) = self.confirmed(change, ctx) {
                        self.dialogs.push(Dialog::problem(e.message().to_string()));
                    }
                    self.reload();
                }
                Action::Open(side, profile) => self.open(side, profile),
                Action::Enter(side, name) => self.enter(side, &name),
                Action::Ascend(side, levels) => self.ascend(side, levels),
                Action::Visit(place) => self.visit(usize::from(place.profile.is_some()), place),
                Action::Unbookmark(place) => {
                    self.bookmarks.retain(|(_, p)| *p != place);
                    self.save_bookmarks();
                }
                Action::OpenTarget(project, target) => {
                    let found = self.projects.list.iter().find(|p| p.id == project);
                    if let Some((root, target)) = found.and_then(|p| Some((&p.local_root, p.targets.get(&target)?))) {
                        let local = Location { profile: None, path: local::from_native(&PathBuf::from(root)) };
                        let remote = Location { profile: Some(target.profile), path: target.root.clone() };
                        self.visit(0, local);
                        self.visit(1, remote);
                    }
                }
                Action::EditProject(id) => {
                    self.projects.select(id);
                    self.view = View::Projects;
                }
                Action::EditSite(id) => {
                    if let Some(p) = self.profiles.iter().find(|p| p.id == id).cloned() {
                        self.sites.edit(p, &self.engine);
                        self.view = View::Sites;
                    }
                }
                Action::Transfer(side) => {
                    let (source, target) = (&self.panels[side], &self.panels[1 - side]);
                    let names = source.names();
                    if names.is_empty() || target.is_empty_place() {
                        continue;
                    }
                    if source.place == target.place {
                        self.toasts.push((Instant::now(), t!("app.same_place"), Tone::Warn));
                        continue;
                    }
                    let (source, target) = (source.place.clone(), target.place.clone());
                    self.engine.send(Command::Copy { source, target, names, ask: false });
                }
                Action::Activate(side) => self.active = side,
                Action::Toast(text, tone) => self.toasts.push((Instant::now(), text, tone)),
                Action::Reload => self.reload(),
                Action::Moved(text) => {
                    self.closing = true;
                    rfd::MessageDialog::new().set_title("Plikret").set_description(text).show();
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                Action::Nothing => {}
            }
        }
    }

    fn open(&mut self, side: Side, profile: Option<Uuid>) {
        let site = profile.and_then(|id| self.profiles.iter().find(|p| p.id == id));
        let (path, other) = site.map_or_else(Default::default, |p| (p.remote_root.clone(), p.local_root.clone()));
        self.visit(side, Location { profile, path });
        // The local directory of the profile appears on the other side.
        if !other.is_empty() && self.panels[1 - side].place.profile.is_none() {
            let path = local::from_native(&PathBuf::from(other));
            let command = self.panels[1 - side].open(Location { profile: None, path });
            self.engine.send(command);
        }
    }

    fn visit(&mut self, side: Side, place: Location) {
        let command = self.panels[side].open(place);
        self.engine.send(command);
        self.active = side;
        self.view = View::Files;
    }

    fn enter(&mut self, side: Side, name: &str) {
        let follows = self.arrangement.link.then(|| self.panels[1 - side].has_directory(name));
        for (panel, wanted) in [(1 - side, follows == Some(true)), (side, true)] {
            let place = &self.panels[panel].place;
            if let (true, Ok(path)) = (wanted, paths::join(&place.path, name)) {
                self.visit(panel, Location { path, ..place.clone() });
            }
        }
        if follows == Some(false) {
            self.unlink();
        }
    }

    fn ascend(&mut self, side: Side, levels: usize) {
        let above = |place: &Location| {
            let mut path = place.path.as_str();
            for _ in 0..levels {
                let parent = paths::parent(path);
                if parent == path {
                    return None;
                }
                path = parent;
            }
            Some(Location { path: path.to_owned(), ..place.clone() })
        };
        let Some(place) = above(&self.panels[side].place) else { return };
        if self.arrangement.link {
            match above(&self.panels[1 - side].place) {
                Some(other) => self.visit(1 - side, other),
                None => self.unlink(),
            }
        }
        self.visit(side, place);
    }

    /// Ends the common navigation, because the directories stopped matching.
    fn unlink(&mut self) {
        self.arrangement.link = false;
        self.toasts.push((Instant::now(), t!("app.link_ended"), Tone::Warn));
    }

    fn save_bookmarks(&mut self) {
        self.bookmarks.sort_by_key(|(name, _)| name.to_lowercase());
        if let Err(e) = self.engine.store.set_setting(BOOKMARKS, &self.bookmarks) {
            self.dialogs.push(Dialog::problem(e.message().to_string()));
        }
    }

    /// Adds the shown directory to the favourites or removes it.
    fn bookmark(&mut self) {
        let place = self.panels[self.active].place.clone();
        if place.path.is_empty() {
            return;
        }
        if self.is_bookmarked(self.active) {
            self.bookmarks.retain(|(_, p)| *p != place);
        } else {
            let last = place.path.rsplit('/').find(|part| !part.is_empty()).unwrap_or("/");
            let site = self.profiles.iter().find(|p| Some(p.id) == place.profile);
            let name = site.map_or_else(|| last.to_owned(), |p| format!("{last} ({})", p.name));
            self.bookmarks.push((name, place));
        }
        self.save_bookmarks();
    }

    fn is_bookmarked(&self, side: Side) -> bool {
        self.bookmarks.iter().any(|(_, p)| *p == self.panels[side].place)
    }

    fn run(&mut self, command: Do, ctx: &egui::Context) {
        let mut actions = Vec::new();
        let layout = &mut self.arrangement;
        match command {
            Do::Show(view) => {
                self.view = view;
                self.reload();
            }
            Do::NewSite => {
                self.sites.create(&self.engine);
                self.view = View::Sites;
            }
            Do::Import => {
                self.view = View::Sites;
                self.sites.pick_import(&self.engine, &mut actions);
            }
            Do::Export => {
                self.view = View::Sites;
                self.sites.export();
            }
            Do::NewProject => {
                self.view = View::Projects;
                self.projects.pick(&self.engine, &mut actions);
            }
            Do::Quit => {
                self.quitting = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            Do::Restart if self.engine.is_working() => {
                self.reveal(ctx);
                self.dialogs.push(Dialog::confirm(t!("app.restart_question"), None, Confirmed::Restart));
            }
            Do::Restart => self.restart(ctx),
            Do::Update => {
                self.view = View::Settings;
                self.settings.updates.check(&self.engine);
            }
            Do::Pause | Do::Resume | Do::Clear => {
                actions.push(Action::check(self.transfers.command(&self.engine, command)));
            }
            Do::Sidebar => layout.sidebar = !layout.sidebar,
            Do::Dock => layout.dock = !layout.dock,
            Do::Theme => {
                let theme = if ctx.theme() == Theme::Dark { "light" } else { "dark" };
                actions.push(Action::check(self.settings.set_theme(theme, &self.engine)));
                ctx.set_theme(self.settings.preference());
            }
            Do::Palette => self.search.toggle(),
            Do::Lock => {
                if self.engine.vault().has_password() {
                    settings::lock(&self.engine);
                } else {
                    self.view = View::Settings;
                    actions.push(Action::Toast(t!("app.lock_needs_password"), Tone::Info));
                }
            }
            Do::Keys => self.dialogs.push(Dialog::Keys),
            Do::About => self.dialogs.push(Dialog::About),
            // The remaining commands concern files, so the panels have to be visible first.
            _ if self.view != View::Files => self.view = View::Files,
            Do::Right => actions.push(Action::Transfer(0)),
            Do::Left => actions.push(Action::Transfer(1)),
            Do::Up => self.ascend(self.active, 1),
            Do::Bookmark => self.bookmark(),
            Do::Compare => {
                layout.compare = !layout.compare;
                self.compared = None;
            }
            Do::Differences => {
                layout.differences = !(layout.compare && layout.differences);
                layout.compare = true;
                self.compared = None;
            }
            Do::Link => layout.link = !layout.link,
            Do::Swap => {
                for command in files::swap(&mut self.panels) {
                    self.engine.send(command);
                }
                self.active = 1 - self.active;
            }
            Do::Sync => {
                let places = [0, 1].map(|side: Side| self.panels[side].place.clone());
                if places[0] == places[1] {
                    actions.push(Action::Toast(t!("app.same_place"), Tone::Warn));
                } else if places.iter().all(|p| !p.path.is_empty()) {
                    // Files are most often sent from this computer to a server.
                    let to = if places[0].profile.is_some() && places[1].profile.is_none() { 0 } else { 1 };
                    self.dialogs.push(Dialog::sync(places, to));
                }
            }
            _ => self.panels[self.active].command(command, &mut actions),
        }
        self.act(actions, ctx);
    }

    /// Compares the listings again after one of them changed.
    fn compare(&mut self) {
        let Arrangement { compare, differences, .. } = self.arrangement;
        let [left, right] = &mut self.panels;
        if !compare {
            if self.compared.take().is_some() || left.is_compared() {
                left.set_states(None, false);
                right.set_states(None, false);
            }
            return;
        }
        let versions = [left.version, right.version];
        if self.compared == Some(versions) || left.is_loading() || right.is_loading() {
            return;
        }
        let states =
            [compare::states(left.entries(), right.entries()), compare::states(right.entries(), left.entries())];
        let [a, b] = states;
        left.set_states(Some(a), differences);
        right.set_states(Some(b), differences);
        self.compared = Some(versions);
    }

    fn confirmed(&mut self, change: Confirmed, ctx: &egui::Context) -> Result<()> {
        let store = &self.engine.store;
        match change {
            Confirmed::SaveProfile(profile, password) => sites::save(&self.engine, &profile, password.as_ref())?,
            Confirmed::DeleteProfile(id) => {
                let secret = store.profile(id)?.secret_id();
                store.delete_profile(id)?;
                self.engine.vault().remove(&secret)?;
                self.sites.close_form();
                for side in 0..2 {
                    if self.panels[side].place.profile == Some(id) {
                        let command = self.panels[side].open(Location { profile: None, path: String::new() });
                        self.engine.send(command);
                    }
                }
            }
            Confirmed::DeleteProject(id) => store.delete_project(id)?,
            Confirmed::ForgetHost(host) => {
                store.forget_host(&host)?;
                self.engine.hub.disconnect();
            }
            Confirmed::Unprotect { project, target, pattern } => {
                projects::edit_rules(&self.engine, project, &target, |t| {
                    t.rules.protect.retain(|r| r.pattern != pattern);
                })?;
            }
            Confirmed::Agent(id, access) => store.set_agent_access(id, access)?,
            Confirmed::Clear(root, names) => self.engine.send(Command::Clear { root, names }),
            Confirmed::Quit => self.quit(ctx),
            Confirmed::Restart => self.restart(ctx),
        }
        Ok(())
    }

    /// Files dropped from another program always show a plan, because the
    /// system does not tell which panel they were dropped on.
    fn dropped(&mut self, ctx: &egui::Context) {
        let files: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        let target = &self.panels[self.active];
        if files.is_empty() || target.is_empty_place() || self.view != View::Files || !self.dialogs.is_empty() {
            return;
        }
        let mut groups = std::collections::BTreeMap::<PathBuf, Vec<String>>::new();
        for file in &files {
            if let (Some(parent), Some(name)) = (file.parent(), file.file_name()) {
                groups.entry(parent.into()).or_default().push(name.to_string_lossy().into_owned());
            }
        }
        for (parent, names) in groups {
            let source = Location { profile: None, path: local::from_native(&parent) };
            self.engine.send(Command::Copy { source, target: target.place.clone(), names, ask: true });
        }
    }

    fn quit(&mut self, ctx: &egui::Context) {
        self.closing = true;
        self.engine.stop();
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// Ends the program and starts it again in the same form.
    fn restart(&mut self, ctx: &egui::Context) {
        self.exit.restart.store(true, Ordering::SeqCst);
        self.quit(ctx);
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.hidden = true;
        self.exit.hidden.store(true, Ordering::SeqCst);
        ctx.send_viewport_cmd(ViewportCommand::Visible(false));
    }

    fn reveal(&mut self, ctx: &egui::Context) {
        if self.hidden {
            self.hidden = false;
            // A window started in the background waits outside the screen.
            if self.exit.outside.swap(false, Ordering::SeqCst) {
                let command = ViewportCommand::center_on_screen(ctx);
                ctx.send_viewport_cmd(command.unwrap_or(ViewportCommand::OuterPosition(pos2(80.0, 60.0))));
            }
            self.exit.hidden.store(false, Ordering::SeqCst);
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        }
        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    /// Keeps the icon next to the clock in line with the settings.
    fn tray(&mut self, ctx: &egui::Context) {
        if !self.settings.background {
            self.tray = None;
            self.tray_failed = false;
        } else if self.tray.as_ref().is_none_or(Tray::is_outdated) && !self.tray_failed {
            self.tray = None;
            match Tray::new(ctx, &self.wish) {
                Ok(tray) => self.tray = Some(tray),
                Err(e) => {
                    self.tray_failed = true;
                    self.toasts.push((Instant::now(), t!("app.tray_failed", error = e), Tone::Warn));
                    self.reveal(ctx);
                }
            }
        }
        if let Some(tray) = &mut self.tray {
            tray.describe(&format!("Plikret\n{}", self.transfers.status(&self.engine)));
        }
    }

    /// Carries out wishes from the icon and from other copies of the program.
    fn wishes(&mut self, ctx: &egui::Context) {
        while let Ok(wish) = self.wishes.try_recv() {
            match wish {
                Wish::Show => self.reveal(ctx),
                Wish::Quit => self.quit(ctx),
                Wish::Do(command) => {
                    let question = command == Do::Quit && self.engine.is_working();
                    if command == Do::Update || question {
                        self.reveal(ctx);
                    }
                    self.run(command, ctx);
                }
            }
        }
    }

    /// Checks for updates and installs them when nobody uses the program.
    fn update(&mut self, ctx: &egui::Context) {
        let updates = &mut self.settings.updates;
        updates.tick(&self.engine);
        if matches!(updates.state(), updates::State::Installed) && !self.closing {
            self.restart(ctx);
        } else if self.hidden && updates.is_automatic() && !self.engine.is_working() && self.dialogs.is_empty() {
            self.settings.updates.install(&self.engine);
        }
    }

    /// Work that continues when the window is hidden or minimised.
    fn work(&mut self, ctx: &egui::Context) {
        let questions = self.dialogs.len();
        self.receive(ctx);
        self.wishes(ctx);
        self.guard(ctx);
        self.transfers.update(&self.engine);
        self.tray(ctx);
        self.update(ctx);
        // Work must not wait for an answer to a question nobody can see.
        if self.hidden && self.dialogs.len() > questions {
            self.reveal(ctx);
        }
        if self.engine.is_working() {
            ctx.request_repaint_after(Duration::from_millis(if self.hidden { 1000 } else { 200 }));
        }
    }

    fn guard(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        if ctx.input(|i| !i.events.is_empty() || i.pointer.is_moving()) {
            self.activity = now;
        }
        if let Some(limit) = self.settings.idle_time() {
            let lockable = {
                let vault = self.engine.vault();
                vault.has_password() && !vault.is_locked()
            };
            // Transfers in progress may still need a password.
            if lockable && !self.engine.is_working() {
                let idle = now.duration_since(self.activity);
                if idle >= limit {
                    settings::lock(&self.engine);
                } else {
                    ctx.request_repaint_after(limit - idle);
                }
            }
        }
        if now.duration_since(self.watched) >= WATCH {
            self.watched = now;
            let before = self.history.waiting.len();
            if self.history.reload(&self.engine).is_ok() && self.history.waiting.len() > before {
                self.toasts.push((now, t!("app.new_consent"), Tone::Warn));
                ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            }
        }
        ctx.request_repaint_after(WATCH);
        if ctx.input(|i| i.viewport().close_requested()) && !self.closing {
            let quitting = std::mem::take(&mut self.quitting);
            if self.tray.is_some() && !quitting {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.hide(ctx);
            } else if self.engine.is_working() {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.dialogs.push(Dialog::confirm(t!("app.quit_question"), None, Confirmed::Quit));
            } else {
                self.engine.stop();
            }
        }
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.dropped(&ctx);
        self.compare();
        let mut actions = Vec::new();
        self.window(ui, &mut actions);
        // The newest question is answered first.
        if let Some(mut dialog) = self.dialogs.pop() {
            let position = self.dialogs.len();
            if !dialog.show(&ctx, &self.engine, &self.profiles, &mut actions) {
                self.dialogs.insert(position, dialog);
            }
        } else if self.search.open {
            match self.search.show(&ctx, &self.profiles, &self.projects.list, &self.bookmarks) {
                Some(Chosen::Do(command)) => actions.push(Action::Do(command)),
                Some(Chosen::Site(id)) => actions.push(Action::Open(1, Some(id))),
                Some(Chosen::Target(id, name)) => actions.push(Action::OpenTarget(id, name)),
                Some(Chosen::Place(place)) => actions.push(Action::Visit(place)),
                None => {}
            }
        } else {
            let free = self.view == View::Files && ctx.memory(|m| m.focused().is_none());
            actions.extend(Do::pressed(&ctx, free).map(Action::Do));
            if free {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Tab)) {
                    self.active = 1 - self.active;
                }
                self.panels[self.active].keys(&ctx, &mut actions);
            }
        }
        self.messages(&ctx);
        self.act(actions, &ctx);
        frame::edges(&ctx);
        self.remember(&ctx);
    }

    /// Saves the arrangement once the user stops changing it.
    fn remember(&mut self, ctx: &egui::Context) {
        if self.arrangement != self.saved && !ctx.input(|i| i.pointer.any_down()) {
            self.saved = self.arrangement;
            if let Err(e) = self.arrangement.save(&self.engine.store) {
                self.toasts.push((Instant::now(), e.message().to_string(), Tone::Warn));
            }
        }
    }

    fn window(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let area = ui.max_rect();
        let plain = |fill| Frame::new().fill(fill);
        Panel::top("title").exact_size(frame::TITLE).show_separator_line(false).frame(plain(p.top)).show(ui, |ui| {
            actions.extend(frame::title_bar(ui, self.logo.as_ref()).map(Action::Do));
        });
        let bar = plain(p.top).inner_margin(Margin::symmetric(14, 0));
        Panel::bottom("status").exact_size(29.0).show_separator_line(false).frame(bar).show(ui, |ui| {
            let status = self.transfers.status(&self.engine);
            let version = self.settings.updates.waiting().map(|r| r.version.to_string());
            let waiting = self.history.waiting.len();
            let chosen = frame::status_bar(ui, &self.engine, &status, waiting, version.as_deref());
            actions.extend(chosen.map(Action::Do));
        });
        if self.arrangement.sidebar {
            let side = plain(p.side).inner_margin(Margin { left: 10, right: 10, top: 12, bottom: 8 });
            let shown = Panel::left("sidebar")
                .resizable(true)
                .default_size(self.arrangement.sidebar_width)
                .size_range(200.0..=380.0)
                .frame(side)
                .show(ui, |ui| {
                    let lists = Lists {
                        profiles: &self.profiles,
                        projects: &self.projects.list,
                        bookmarks: &self.bookmarks,
                        places: [&self.panels[0].place, &self.panels[1].place],
                        waiting: self.history.waiting.len(),
                        view: self.view,
                    };
                    self.sidebar.show(ui, &lists, &self.transfers.speeds, actions);
                });
            self.arrangement.sidebar_width = shown.response.rect.width();
        }
        let main = plain(p.bg).inner_margin(Margin { left: 12, right: 12, top: 0, bottom: 10 });
        egui::CentralPanel::default().frame(main).show(ui, |ui| {
            if self.view == View::Files {
                self.files(ui, actions);
                return;
            }
            self.heading(ui, actions);
            // Long rows of a form are hard to follow in a wide window.
            if matches!(self.view, View::Projects | View::Settings) {
                ui.set_max_width(ui.available_width().min(900.0));
            }
            match self.view {
                View::Files => {}
                View::Sites => self.sites.show(ui, &self.engine, &self.profiles, actions),
                View::Projects => self.projects.show(ui, &self.engine, &self.profiles, actions),
                View::Consents => self.history.show_waiting(ui, &self.engine, actions),
                View::History => self.history.show(ui, &self.engine, actions),
                View::Settings => self.settings.show(ui, &self.engine, actions),
            }
        });
        // Without a system frame the edge has to be visible on a similar background.
        if !ui.input(|i| i.viewport().maximized.unwrap_or(false)) {
            ui.painter().rect_stroke(area, CornerRadius::ZERO, Stroke::new(1.0, p.line), StrokeKind::Inside);
        }
    }

    /// Title of a view that replaces the panels, with the way back.
    fn heading(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 52.0), Layout::left_to_right(Align::Center), |ui| {
            if sidebar::toggle(ui, self.arrangement.sidebar) {
                actions.push(Action::Do(Do::Sidebar));
            }
            if icon_button(ui, Icon::ArrowLeft, 32.0, true, &t!("app.back_to_files")).clicked() {
                actions.push(Action::Do(Do::Show(View::Files)));
            }
            ui.add_space(4.0);
            let strong = palette(ui.ctx()).strong;
            ui.label(RichText::new(self.view.label()).family(theme::bold()).size(18.0).color(strong));
        });
    }

    fn toolbar(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 54.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            // Narrow windows keep all commands, but lose some descriptions.
            let wide = ui.available_width() > 830.0;
            if sidebar::toggle(ui, self.arrangement.sidebar) {
                actions.push(Action::Do(Do::Sidebar));
            }
            divider(ui);
            let remote = [0, 1].map(|side: Side| self.panels[side].place.profile.is_some());
            let buttons = match remote {
                [false, true] => [(0, Icon::ArrowUp, t!("app.send")), (1, Icon::ArrowDown, t!("app.receive"))],
                [true, false] => [(1, Icon::ArrowUp, t!("app.send")), (0, Icon::ArrowDown, t!("app.receive"))],
                _ => [(0, Icon::ArrowRight, t!("app.to_right")), (1, Icon::ArrowLeft, t!("app.to_left"))],
            };
            for ((side, sign, text), color) in buttons.into_iter().zip([p.accent, p.info]) {
                let ready = !self.panels[side].names().is_empty();
                let hint = if side == 0 { Do::Right } else { Do::Left };
                let button = icon_text(ui, ready, (sign, Some(color)), &text, Kind::Secondary, 32.0);
                if button.on_hover_text(format!("{} ({})", hint.label(), hint.keys())).clicked() {
                    actions.push(Action::Transfer(side));
                }
            }
            divider(ui);
            let selected = !self.panels[self.active].names().is_empty();
            for (command, ready) in [(Do::NewDir, true), (Do::Delete, selected), (Do::Swap, true)] {
                let name = format!("{} ({})", command.label(), command.keys());
                if icon_button(ui, command.icon(), 32.0, ready, &name).clicked() {
                    actions.push(Action::Do(command));
                }
            }
            if toggle_icon(ui, Icon::Link2, 32.0, true, self.arrangement.link, &t!("app.link")).clicked() {
                actions.push(Action::Do(Do::Link));
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let sync = icon_text(ui, true, (Icon::RefreshCw, None), &t!("app.sync"), Kind::Primary, 32.0);
                if sync.on_hover_text(t!("app.sync_hint")).clicked() {
                    actions.push(Action::Do(Do::Sync));
                }
                ui.add_space(4.0);
                let Arrangement { compare, differences, .. } = self.arrangement;
                let name = t!("app.only_differences");
                if compare && toggle_icon(ui, Icon::Filter, 32.0, true, differences, &name).clicked() {
                    actions.push(Action::Do(Do::Differences));
                }
                let name = t!("app.compare_panels");
                let toggled = if wide && !compare {
                    let sign = (Icon::Columns2, None);
                    icon_text(ui, true, sign, &t!("app.compare_short"), Kind::Secondary, 32.0).on_hover_text(name)
                } else if wide {
                    let sign = (Icon::Columns2, Some(p.accent));
                    let shown = icon_text(ui, true, sign, &t!("app.compare_short"), Kind::Secondary, 32.0);
                    let line = Stroke::new(1.0, p.accent);
                    ui.painter().rect_stroke(shown.rect, widgets::RADIUS, line, StrokeKind::Inside);
                    shown.on_hover_text(name)
                } else {
                    toggle_icon(ui, Icon::Columns2, 32.0, true, compare, &name)
                };
                if toggled.clicked() {
                    actions.push(Action::Do(Do::Compare));
                }
            });
        });
    }

    fn files(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        self.toolbar(ui, actions);
        let p = palette(ui.ctx());
        let mut rest = ui.available_rect_before_wrap();
        let gap = 10.0;
        let open = self.arrangement.dock;
        let limit = (rest.height() - 300.0).max(120.0);
        let height = if open { self.arrangement.dock_height.min(limit) } else { TABS };
        let dock = rest.with_min_y(rest.bottom() - height);
        rest.max.y = dock.top() - gap;

        if open {
            let grip = Rect::from_min_max(pos2(dock.left(), dock.top() - gap), dock.right_top());
            let response = ui.interact(grip, egui::Id::unique("dock-grip"), Sense::drag());
            if let (true, Some(at)) = (response.dragged(), response.interact_pointer_pos()) {
                self.arrangement.dock_height = (dock.bottom() - at.y - gap / 2.0).clamp(120.0, limit);
            }
            mark(ui, grip, response.on_hover_and_drag_cursor(CursorIcon::ResizeVertical), true);
        }
        let grip_width = 12.0;
        let width = rest.width() - grip_width;
        let left = Rect::from_min_size(rest.min, vec2((width * self.arrangement.split).round(), rest.height()));
        let right = Rect::from_min_max(pos2(left.right() + grip_width, rest.top()), rest.max);
        let grip = Rect::from_min_max(left.right_top(), right.left_bottom());
        let response = ui.interact(grip, egui::Id::unique("panel-grip"), Sense::click_and_drag());
        if response.double_clicked() {
            self.arrangement.split = 0.5;
        } else if let (true, Some(at)) = (response.dragged(), response.interact_pointer_pos()) {
            self.arrangement.split = ((at.x - rest.left() - grip_width / 2.0) / width).clamp(0.25, 0.75);
        }
        mark(ui, grip, response.on_hover_and_drag_cursor(CursorIcon::ResizeHorizontal), false);
        for (side, area) in [left, right].into_iter().enumerate() {
            let pressed = ui.input(|i| i.pointer.button_pressed(PointerButton::Primary));
            if pressed && ui.rect_contains_pointer(area) {
                actions.push(Action::Activate(side));
            }
            let mut part = ui.new_child(UiBuilder::new().id_salt(("panel", side)).max_rect(area));
            let around =
                Around { profiles: &self.profiles, active: self.active == side, bookmarked: self.is_bookmarked(side) };
            self.panels[side].show(&mut part, &around, actions);
        }

        let round = CornerRadius::same(9);
        ui.painter().rect_filled(dock, round, p.surface);
        let mut part = ui.new_child(UiBuilder::new().id_salt("dock").max_rect(dock.shrink(1.0)));
        part.set_clip_rect(dock.shrink(1.0));
        self.transfers.show(&mut part, &self.engine, self.history.events(), open, actions);
        ui.painter().rect_stroke(dock, round, Stroke::new(1.0, p.line), StrokeKind::Inside);
    }

    fn messages(&mut self, ctx: &egui::Context) {
        self.toasts.retain(|(since, ..)| since.elapsed() < TOAST);
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let area = egui::Area::new(egui::Id::unique("messages")).order(egui::Order::Tooltip);
        area.anchor(egui::Align2::RIGHT_BOTTOM, vec2(-20.0, -42.0)).show(ctx, |ui| {
            ui.set_width(340.0);
            let p = palette(ctx);
            for (_, text, tone) in &self.toasts {
                let frame = Frame::new().fill(p.raised).stroke(Stroke::new(1.0, p.line)).shadow(p.shadow);
                frame.corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(13, 11)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_top(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(17.0, 17.0), Sense::hover());
                        icon(ui.painter(), tone.icon(), rect.center(), 16.0, tone.colors(p).0);
                        ui.add(egui::Label::new(RichText::new(printable(text)).color(p.ink)).wrap());
                    });
                });
            }
        });
    }
}

/// Shows that the space between two parts can be dragged.
fn mark(ui: &Ui, grip: Rect, response: egui::Response, horizontal: bool) {
    let p = palette(ui.ctx());
    let active = response.hovered() || response.dragged();
    let size = if horizontal { vec2(36.0, 3.0) } else { vec2(3.0, 36.0) };
    let handle = Rect::from_center_size(grip.center(), size);
    ui.painter().rect_filled(handle, CornerRadius::same(2), if active { p.accent } else { p.line });
}

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.work(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.show(ui);
        #[cfg(feature = "screenshots")]
        screenshots::step(self, ui.ctx());
    }
}

/// Window shown when the program cannot start.
fn refuse(error: &Error) {
    let text = error.message().to_string();
    rfd::MessageDialog::new().set_level(rfd::MessageLevel::Error).set_title("Plikret").set_description(text).show();
}

/// What should happen after the window is gone.
#[derive(Default)]
struct Exit {
    restart: AtomicBool,
    /// The program works without a visible window.
    hidden: AtomicBool,
    /// The window waits outside the screen until it is needed.
    outside: AtomicBool,
    closed: AtomicBool,
}

/// Time for a running copy to save its state.
const CLOSING: Duration = Duration::from_secs(20);
/// A program that fails sooner than this would only fail again.
const STABLE: Duration = Duration::from_secs(60);

/// Makes sure that only one window uses the queue.
fn try_lock(data: &DataDir) -> Result<Option<File>> {
    let lock = File::options().create(true).truncate(false).write(true).open(data.work().join("window.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Ends the running copy, so that its files can be replaced.
fn end_running_copy() -> Result<bool> {
    let data = DataDir::resolve()?;
    let start = Instant::now();
    while try_lock(&data)?.is_none() {
        system::send(data.root(), Signal::Quit);
        if start.elapsed() > CLOSING {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(true)
}

/// Keeps the reason of a failure on this computer.
fn note_failures(data: &DataDir) {
    let file = data.logs().join("failures.log");
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        let line = format!("{} {} {info}\n", chrono::Local::now().to_rfc3339(), env!("CARGO_PKG_VERSION"));
        eprintln!("{line}");
        let opened = File::options().create(true).append(true).open(&file);
        let _ = opened.and_then(|mut f| f.write_all(line.as_bytes()));
    }));
}

fn main() -> ExitCode {
    let has = |name: &str| std::env::args().skip(1).any(|a| a == name);
    if has(SELF_TEST) {
        return ExitCode::SUCCESS;
    }
    if has("--quit") {
        return if end_running_copy().unwrap_or(false) { ExitCode::SUCCESS } else { ExitCode::FAILURE };
    }
    let open = || -> Result<Option<(DataDir, Arc<Store>, File)>> {
        let data = DataDir::resolve()?;
        let store = Arc::new(Store::open(&data.database())?);
        i18n::set(store.setting::<Language>(LANGUAGE)?.unwrap_or_default());
        match try_lock(&data)? {
            Some(lock) => Ok(Some((data, store, lock))),
            None if has(HIDDEN) || system::send(data.root(), Signal::Show) => Ok(None),
            None => Err(Error::Conflict(msg!("app.already_open"))),
        }
    };
    let (data, store, lock) = match open() {
        Ok(Some(parts)) => parts,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            refuse(&e);
            return ExitCode::FAILURE;
        }
    };
    note_failures(&data);
    // Without the icon a hidden window could not be opened again.
    let background = |s: &Store| s.setting(system::BACKGROUND).ok().flatten().unwrap_or(false);
    let hidden = has(HIDDEN) && background(&store);
    let exit = Arc::new(Exit { hidden: hidden.into(), outside: hidden.into(), ..Exit::default() });
    let started = Instant::now();
    let shared = (store.clone(), exit.clone());
    let result = std::panic::catch_unwind(AssertUnwindSafe(move || run(data, shared.0, shared.1, hidden)));
    exit.closed.store(true, Ordering::SeqCst);

    let code = match result {
        Ok(Ok(())) => {
            let automatic = store.setting(system::UPDATES).ok().flatten() == Some(system::Updates::Auto);
            if automatic && !exit.restart.load(Ordering::SeqCst) {
                updates::install_after_closing();
            }
            ExitCode::SUCCESS
        }
        Ok(Err(e)) => {
            refuse(&Error::Unsupported(e.to_string().into()));
            ExitCode::FAILURE
        }
        Err(_) => {
            let again = background(&store) && started.elapsed() > STABLE;
            exit.restart.fetch_or(again, Ordering::SeqCst);
            ExitCode::FAILURE
        }
    };
    drop((lock, store));
    if exit.restart.load(Ordering::SeqCst)
        && let Ok(program) = std::env::current_exe()
    {
        let mut next = std::process::Command::new(program);
        if exit.hidden.load(Ordering::SeqCst) {
            next.arg(HIDDEN);
        }
        if let Err(e) = next.spawn() {
            refuse(&e.into());
        }
    }
    code
}

fn run(data: DataDir, store: Arc<Store>, exit: Arc<Exit>, hidden: bool) -> eframe::Result {
    let narrow = cfg!(feature = "screenshots") && std::env::var_os("PLIKRET_NARROW").is_some();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Plikret")
        .with_inner_size(if narrow { [960.0, 600.0] } else { [1360.0, 850.0] })
        .with_min_inner_size([960.0, 600.0])
        .with_decorations(false)
        .with_drag_and_drop(true);
    if hidden {
        // The first frame always shows the window, so it is drawn outside the screen.
        viewport = viewport.with_position([-32000.0, -32000.0]).with_active(false);
    }
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let create: eframe::AppCreator<'_> = Box::new(move |cc| {
        let app = App::new(&cc.egui_ctx, data, store, exit).map_err(|e| e.message().to_string())?;
        if app.hidden {
            cc.egui_ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }
        Ok(Box::new(app))
    });
    eframe::run_native("Plikret", options, create)
}
