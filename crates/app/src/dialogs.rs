//! Questions that need an answer before the work continues.

use std::time::{Duration, Instant};

use egui::{self, Id, Key, Modal, RichText, ScrollArea, Ui};
use plikret_core::model::{AgentAccess, Deployment, Location, Profile, TransferState};
use plikret_core::plan::{ActionKind, Mode};
use plikret_core::store::TrustedHost;
use plikret_core::text::printable;
use plikret_core::{Error, t};
use plikret_net::backend::Question;
use tokio::sync::oneshot;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::Action;
use crate::commands::Do;
use crate::editors;
use crate::ending::Ending;
use crate::engine::{Command, Engine};
use crate::plans::Review;
use crate::theme::{mono, palette};
use crate::tools::Tool;
use crate::widgets::{Kind, Tone, button, button_if, choice, field, hint, notice, title};

pub enum NameFor {
    NewDir,
    Rename(String),
}

/// Change that is carried out only after a confirmation.
pub enum Confirmed {
    SaveProfile(Box<Profile>, Option<Zeroizing<String>>),
    DeleteProfile(Uuid),
    DeleteProject(Uuid),
    DeleteTask(Uuid),
    ForgetHost(String),
    Unprotect {
        project: Uuid,
        target: String,
        pattern: String,
    },
    Agent(Uuid, AgentAccess),
    /// Removes empty directories and links.
    Clear(Location, Vec<String>),
    /// Removes an edited file with changes that were not sent.
    DiscardDraft(Uuid),
    /// Sends several lines to a terminal.
    Paste(Uuid, String),
    Quit,
    Restart,
}

type Answers = Option<Vec<Zeroizing<String>>>;

const SOURCE: &str = env!("CARGO_PKG_REPOSITORY");
const DONATIONS: &str = "https://suppi.pl/kamilcwiertnia";

pub enum Dialog {
    Notice {
        title: String,
        text: String,
    },
    Name {
        what: NameFor,
        place: Location,
        text: String,
    },
    Trust {
        host: String,
        key: String,
        fingerprint: String,
        retry: Command,
    },
    Unlock {
        password: Zeroizing<String>,
        problem: Option<String>,
        retry: Option<Command>,
    },
    Questions {
        title: String,
        questions: Vec<Question>,
        answers: Vec<Zeroizing<String>>,
        answer: Option<oneshot::Sender<Answers>>,
    },
    /// With `expected` the user has to retype this text.
    Confirm {
        text: String,
        expected: Option<String>,
        typed: String,
        change: Option<Confirmed>,
    },
    Review(Box<Review>),
    Report(Box<Deployment>),
    /// Changes of one file in the unified format.
    Difference {
        path: String,
        text: String,
    },
    Sync {
        /// Directories of the left and the right panel.
        places: [Location; 2],
        /// Panel that receives the changes.
        to: usize,
        mode: Mode,
        max_deletes: String,
    },
    /// Choice of the editor before a file is opened for the first time.
    Editor {
        place: Location,
        name: String,
        program: String,
        automatic: bool,
    },
    /// The computer is about to be put to sleep or turned off.
    Countdown {
        ending: Ending,
        until: Instant,
    },
    /// Window of a tool for files.
    Tool(Box<Tool>),
    Keys,
    About,
}

impl Dialog {
    pub fn name(what: NameFor, place: Location, text: &str) -> Self {
        Self::Name { what, place, text: text.into() }
    }

    pub fn problem(text: String) -> Self {
        Self::Notice { title: t!("app.problem"), text }
    }

    pub fn confirm(text: String, expected: Option<String>, change: Confirmed) -> Self {
        Self::Confirm { text, expected, typed: String::new(), change: Some(change) }
    }

    pub fn sync(places: [Location; 2], to: usize) -> Self {
        Self::Sync { places, to, mode: Mode::Update, max_deletes: String::new() }
    }

    /// Question that lets an interrupted command continue.
    pub fn for_error(command: Command, error: Error) -> Self {
        match error {
            Error::UnknownHost { host, fingerprint, key } => Self::Trust { host, key, fingerprint, retry: command },
            Error::VaultLocked => Self::Unlock { password: Zeroizing::default(), problem: None, retry: Some(command) },
            error @ Error::HostChanged { .. } => Self::Notice {
                title: t!("app.host_changed"),
                text: format!("{}\n\n{}", error.message(), t!("app.host_changed_hint")),
            },
            error => Self::problem(error.message().to_string()),
        }
    }

    /// Whether one answer settles both questions.
    pub fn is_same_question(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Trust { host, key, .. }, Self::Trust { host: h, key: k, .. }) => host == h && key == k,
            (Self::Unlock { .. }, Self::Unlock { .. }) => true,
            _ => false,
        }
    }

    /// Command that waits for the answer.
    pub fn retry(self) -> Option<Command> {
        match self {
            Self::Trust { retry, .. } => Some(retry),
            Self::Unlock { retry, .. } => retry,
            _ => None,
        }
    }

    fn width(&self) -> f32 {
        match self {
            Self::Review(_) | Self::Report(_) | Self::Difference { .. } => 860.0,
            Self::Sync { .. } => 560.0,
            Self::Tool(tool) => tool.width(),
            _ => 460.0,
        }
    }

    /// Returns `true` when the dialog should disappear.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        engine: &Engine,
        profiles: &[Profile],
        actions: &mut Vec<Action>,
    ) -> bool {
        let screen = ctx.content_rect().size();
        let width = self.width().min(screen.x - 120.0);
        let p = palette(ctx);
        let frame = egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(egui::CornerRadius::same(12))
            .shadow(p.shadow)
            .inner_margin(egui::Margin::same(22));
        let shown = Modal::new(Id::unique("dialog")).frame(frame).show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.set_width(width);
            ui.set_max_height(screen.y - 160.0);
            self.contents(ui, engine, profiles, actions)
        });
        // A click outside must not discard an answer that was being prepared.
        let escaped = !shown.inner
            && !shown.any_popup_open
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
        if escaped && matches!(self, Self::Countdown { .. }) {
            actions.push(Action::End(false));
        }
        shown.inner || escaped
    }

    fn contents(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) -> bool {
        match self {
            Self::Notice { title: name, text } => {
                title(ui, name);
                ScrollArea::vertical().max_height(320.0).show(ui, |ui| ui.label(printable_lines(text)));
                ui.add_space(6.0);
                button(ui, &t!("app.close"), Kind::Primary).clicked() || enter(ui)
            }
            Self::Name { what, place, text } => {
                let (name, label, confirm) = match what {
                    NameFor::NewDir => (t!("app.new_dir"), t!("app.name"), t!("app.create")),
                    NameFor::Rename(_) => (t!("app.rename"), t!("app.name"), t!("app.rename")),
                };
                title(ui, &name);
                first_field(ui, &label, text, false);
                let choice = decide(ui, &confirm, !text.trim().is_empty(), Kind::Primary);
                if choice == Some(true) {
                    let (parent, name) = (place.clone(), text.clone());
                    actions.push(Action::Send(match what {
                        NameFor::NewDir => Command::MakeDir { parent, name },
                        NameFor::Rename(from) => Command::Rename { parent, from: from.clone(), to: name },
                    }));
                }
                choice.is_some()
            }
            Self::Trust { host, key, fingerprint, retry } => {
                title(ui, &t!("app.new_host"));
                ui.label(t!("app.new_host_text", host));
                ui.label(mono(fingerprint));
                notice(ui, &t!("app.new_host_hint"), Tone::Warn);
                let choice = decide(ui, &t!("app.trust"), true, Kind::Primary);
                if choice == Some(true) {
                    let host = TrustedHost { host: host.clone(), key: key.clone(), fingerprint: fingerprint.clone() };
                    match engine.store.trust_host(&host) {
                        Ok(()) => actions.push(Action::Settled(Some(host.host), Some(retry.clone()))),
                        Err(e) => actions.push(Action::ask(Self::problem(e.message().to_string()))),
                    }
                }
                choice.is_some()
            }
            Self::Unlock { password, problem, retry } => {
                title(ui, &t!("app.unlock"));
                first_field(ui, &t!("cli.master_password"), password, true);
                if let Some(problem) = problem {
                    notice(ui, problem, Tone::Danger);
                }
                match decide(ui, &t!("app.unlock"), !password.is_empty(), Kind::Primary) {
                    Some(true) => match engine.vault().unlock(password) {
                        Ok(()) => {
                            actions.push(Action::Settled(None, retry.take()));
                            true
                        }
                        Err(e) => {
                            *problem = Some(e.message().to_string());
                            false
                        }
                    },
                    other => other.is_some(),
                }
            }
            Self::Questions { title: name, questions, answers, answer } => {
                title(ui, &printable(name));
                for (i, (question, text)) in questions.iter().zip(answers.iter_mut()).enumerate() {
                    let label = printable(&question.text);
                    if i == 0 {
                        first_field(ui, &label, text, !question.visible);
                    } else {
                        field(ui, &label, text, !question.visible);
                    }
                }
                let choice = decide(ui, &t!("app.continue"), true, Kind::Primary);
                if let (Some(yes), Some(sender)) = (choice, answer.take_if(|_| choice.is_some())) {
                    let _ = sender.send(yes.then(|| std::mem::take(answers)));
                }
                choice.is_some()
            }
            Self::Confirm { text, expected, typed, change } => {
                title(ui, &t!("app.confirm"));
                ui.label(printable_lines(text));
                if let Some(expected) = expected {
                    first_field(ui, &t!("app.retype", name = printable(expected)), typed, false);
                }
                let ready = expected.as_ref().is_none_or(|e| e == typed);
                let choice = decide(ui, &t!("app.confirm"), ready, Kind::Danger);
                if choice == Some(true) {
                    actions.extend(change.take().map(Action::Confirmed));
                }
                choice.is_some()
            }
            Self::Editor { place, name, program, automatic } => {
                title(ui, &t!("app.editor_choice"));
                hint(ui, &t!("app.editor_choice_hint"));
                editor(ui, program);
                choice(ui, &t!("app.editor_after"), automatic, &after_saving());
                hint(ui, &t!("app.editor_after_hint"));
                let answer = decide(ui, &t!("app.edit"), !program.is_empty(), Kind::Primary);
                if answer == Some(true) {
                    actions.push(Action::ChooseEditor(program.clone(), *automatic));
                    actions.push(Action::Edit(place.clone(), name.clone()));
                }
                answer.is_some()
            }
            Self::Tool(tool) => tool.show(ui, engine, profiles, actions),
            Self::Review(review) => review.show(ui, engine, actions),
            Self::Report(done) => report(ui, done, actions),
            Self::Difference { path, text } => difference(ui, path, text),
            Self::Sync { places, to, mode, max_deletes } => {
                title(ui, &t!("app.sync"));
                hint(ui, &t!("app.sync_hint"));
                let name = |place: &Location| {
                    let site = profiles.iter().find(|p| Some(p.id) == place.profile);
                    let site = site.map_or_else(|| t!("app.this_computer"), |p| p.name.clone());
                    printable(&format!("{site}: {}", place.path))
                };
                let names = [name(&places[0]), name(&places[1])];
                choice(ui, &t!("app.sync_target"), to, &[(1, names[1].clone()), (0, names[0].clone())]);
                hint(ui, &t!("app.sync_source", path = names[1 - *to]));
                choice(ui, &t!("app.sync_mode"), mode, &modes());
                if *mode == Mode::Mirror {
                    field(ui, &t!("app.max_deletes"), max_deletes, false);
                    hint(ui, &t!("app.max_deletes_hint"));
                }
                let limit = if *mode == Mode::Mirror && !max_deletes.trim().is_empty() {
                    max_deletes.trim().parse().ok()
                } else {
                    Some(0)
                };
                let answer = decide(ui, &t!("app.compare"), limit.is_some(), Kind::Primary);
                if let (Some(true), Some(max_deletes)) = (answer, limit) {
                    let (source, target) = (places[1 - *to].clone(), places[*to].clone());
                    actions.push(Action::Send(Command::Sync { source, target, mode: *mode, max_deletes }));
                }
                answer.is_some()
            }
            Self::Countdown { ending, until } => {
                title(ui, &t!("ending.title"));
                let left = until.saturating_duration_since(Instant::now());
                ui.label(ending.warning(left.as_secs_f32().ceil() as u64));
                ui.ctx().request_repaint_after(Duration::from_millis(250));
                let answer = decide(ui, &t!("ending.now"), true, Kind::Danger);
                if let Some(now) = answer {
                    actions.push(Action::End(now));
                }
                answer.is_some()
            }
            Self::Keys => {
                title(ui, &t!("app.shortcuts"));
                let p = palette(ui.ctx());
                let others = [("Tab", t!("app.key_panel")), ("Enter", t!("app.key_open"))];
                let commands = Do::ALL.into_iter().chain([Do::Palette]).filter(|c| !c.keys().is_empty());
                let keys: Vec<_> = others.into_iter().chain(commands.map(|c| (c.keys(), c.label()))).collect();
                ScrollArea::vertical().max_height(440.0).auto_shrink([false, true]).show(ui, |ui| {
                    egui::Grid::new("keys").num_columns(2).spacing([28.0, 7.0]).show(ui, |ui| {
                        for (key, text) in keys {
                            ui.label(RichText::new(key).color(p.muted));
                            ui.label(text);
                            ui.end_row();
                        }
                    });
                });
                ui.add_space(6.0);
                button(ui, &t!("app.close"), Kind::Primary).clicked() || enter(ui)
            }
            Self::About => {
                title(ui, &format!("Plikret {}", env!("CARGO_PKG_VERSION")));
                ui.label(t!("app.about_text"));
                ui.label(t!("app.about_author", name = env!("CARGO_PKG_AUTHORS")));
                ui.horizontal(|ui| {
                    ui.hyperlink_to(t!("app.about_source"), SOURCE);
                    ui.add_space(8.0);
                    ui.hyperlink_to(t!("app.about_problems"), format!("{SOURCE}/issues"));
                });
                ui.add_space(6.0);
                ui.label(RichText::new(t!("app.about_support")).strong());
                hint(ui, &t!("app.about_support_text"));
                if button(ui, &t!("app.about_support_button"), Kind::Secondary).on_hover_text(DONATIONS).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(DONATIONS));
                }
                ui.add_space(6.0);
                hint(ui, &t!("app.about_parts"));
                ui.label(mono(&engine.data.root().display().to_string()));
                ui.add_space(6.0);
                button(ui, &t!("app.close"), Kind::Primary).clicked() || enter(ui)
            }
        }
    }
}

/// List of editors with a way to point at another one.
pub fn editor(ui: &mut Ui, program: &mut String) -> bool {
    let mut changed = false;
    let mut items = editors::choices(program);
    if !items.is_empty() {
        if program.is_empty() {
            items.insert(0, (String::new(), t!("app.editor_none")));
        }
        changed = choice(ui, &t!("app.editor_program"), program, &items);
    }
    if button(ui, &t!("app.editor_browse"), Kind::Secondary).clicked()
        && let Some(path) = editors::browse()
    {
        (*program, changed) = (path, true);
    }
    changed
}

pub fn after_saving() -> [(bool, String); 2] {
    [(false, t!("app.editor_asks")), (true, t!("app.editor_sends"))]
}

/// Ways of comparing two directories.
pub fn modes() -> [(Mode, String); 3] {
    [
        (Mode::Update, t!("app.mode_update")),
        (Mode::TwoWay, t!("app.mode_two_way")),
        (Mode::Mirror, t!("app.mode_mirror")),
    ]
}

fn enter(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(Key::Enter))
}

/// Field that receives the keyboard when the dialog appears.
fn first_field(ui: &mut Ui, label: &str, text: &mut String, password: bool) {
    let response = field(ui, label, text, password);
    let id = ui.scope_id().with("focused");
    if !ui.data(|d| d.get_temp::<bool>(id).unwrap_or(false)) {
        response.request_focus();
        ui.data_mut(|d| d.insert_temp(id, true));
    }
    if ui.memory(|m| m.focused().is_none()) && !enter(ui) {
        ui.data_mut(|d| d.remove::<bool>(id));
    }
}

/// Buttons at the bottom; the answer appears once.
pub fn decide(ui: &mut Ui, confirm: &str, ready: bool, kind: Kind) -> Option<bool> {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let yes = button_if(ui, ready, confirm, kind).clicked();
        let no = button(ui, &t!("app.cancel"), Kind::Ghost).clicked();
        if no {
            Some(false)
        } else if ready && (yes || (kind == Kind::Primary && enter(ui))) {
            Some(true)
        } else {
            None
        }
    })
    .inner
}

fn printable_lines(text: &str) -> String {
    text.lines().map(printable).collect::<Vec<_>>().join("\n")
}

/// Shows changed lines with their surroundings.
fn difference(ui: &mut Ui, path: &str, text: &str) -> bool {
    let p = palette(ui.ctx());
    title(ui, &printable(path));
    if text.is_empty() {
        hint(ui, &t!("cli.equal"));
    }
    let lines: Vec<_> = text.lines().skip(2).collect();
    let height = ui.available_height().clamp(160.0, 520.0);
    ScrollArea::both().max_height(height).auto_shrink([false, true]).show_rows(ui, 18.0, lines.len(), |ui, range| {
        for line in &lines[range] {
            let ink = match line.as_bytes().first() {
                Some(b'+') => p.accent,
                Some(b'-') => p.danger,
                Some(b'@') => p.muted,
                _ => p.ink,
            };
            ui.add(egui::Label::new(mono(&printable(line)).color(ink)).extend());
        }
    });
    ui.add_space(6.0);
    button(ui, &t!("app.close"), Kind::Primary).clicked()
}

fn report(ui: &mut Ui, done: &Deployment, actions: &mut Vec<Action>) -> bool {
    let p = palette(ui.ctx());
    title(ui, &printable(&done.label));
    let good = done.items.iter().filter(|i| i.state == TransferState::Done).count();
    match &done.error {
        Some(e) => notice(ui, &e.to_string(), Tone::Danger),
        None => notice(ui, &t!("app.done", count = good), Tone::Ok),
    }
    hint(ui, &t!("app.report_count", done = good, total = done.items.len()));
    crate::steps::finished(ui, done);
    let height = ui.available_height().clamp(160.0, 420.0);
    ScrollArea::vertical().max_height(height).auto_shrink([false, true]).show_rows(
        ui,
        22.0,
        done.items.len(),
        |ui, range| {
            for item in &done.items[range] {
                let detail = match &item.error {
                    Some(e) => e.to_string(),
                    None if item.kind == ActionKind::Delete => String::new(),
                    None => item.verification.label(),
                };
                let ink = if item.state == TransferState::Done { p.ink } else { p.danger };
                ui.horizontal(|ui| {
                    ui.add_sized([90.0, 22.0], egui::Label::new(RichText::new(item.kind.label()).color(p.muted)));
                    ui.label(RichText::new(printable(&item.path)).color(ink));
                    ui.label(RichText::new(printable(&detail)).size(12.5).color(p.muted));
                });
            }
        },
    );
    ui.add_space(6.0);
    // Files arrived, so only a step can be the reason to take them back.
    let undo = done.steps.iter().any(|s| s.error.is_some())
        && (done.release.is_some() || good > 0)
        && button(ui, &t!("app.undo"), Kind::Danger).clicked();
    if undo {
        actions.push(Action::Send(Command::Restore { job: done.id, withdraw: false }));
    }
    undo || button(ui, &t!("app.close"), Kind::Primary).clicked()
}
