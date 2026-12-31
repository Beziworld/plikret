//! Review of a plan, plans waiting for a consent and the history.

use chrono::Utc;
use egui::{self, Align, Layout, Role, ScrollArea, Sense, Ui, WidgetInfo, vec2};
use plikret_core::manner::Existing;
use plikret_core::model::{Deployment, Environment, Event, Profile, TransferState};
use plikret_core::plan::{ActionKind, Plan};
use plikret_core::store::StoredPlan;
use plikret_core::tasks::is_left;
use plikret_core::text::{printable, size};
use plikret_core::{Error, Result, t};
use plikret_net::deploy::{self, Decisions};
use uuid::Uuid;

use crate::Action;
use crate::dialogs::{Dialog, decide};
use crate::engine::{After, Command, Engine, ORIGIN};
use crate::files::environment;
use crate::icons::Icon;
use crate::theme::palette;
use crate::transfers::journal;
use crate::widgets::{
    Kind, Tone, arrow, badge, button, card, cell, choice, field, hint, icon_button, input, local_time, named, notice,
    title,
};

const ROW: f32 = 30.0;
/// Longest history kept in memory.
const EVENTS: usize = 500;

/// Plan shown to the user together with decisions about single files.
pub struct Review {
    original: Plan,
    plan: Plan,
    decisions: Decisions,
    /// Way of treating existing files, applied to all of them at once.
    existing: Existing,
    after: After,
    changed: Vec<Profile>,
    typed: String,
    /// Digest of a plan prepared by another program; it cannot be edited.
    stored: Option<(String, String)>,
    /// Numbers of actions other than skipped ones.
    rows: Vec<usize>,
}

impl Review {
    /// `decisions` were made by the settings and still can be changed.
    pub fn new(engine: &Engine, original: Plan, decisions: Decisions, after: After) -> Result<Self> {
        let plan = if decisions.is_empty() { original.clone() } else { original.with_decisions(&decisions) };
        let changed = deploy::changed_profiles(&engine.hub, &plan)?;
        let rows = (0..original.actions.len()).filter(|&i| original.actions[i].kind != ActionKind::Skip).collect();
        Ok(Self {
            original,
            plan,
            decisions,
            existing: Existing::Ask,
            after,
            changed,
            typed: String::new(),
            stored: None,
            rows,
        })
    }

    fn of_stored(engine: &Engine, stored: StoredPlan) -> Result<Self> {
        let mut review = Self::new(engine, stored.plan, Decisions::new(), After::Nothing)?;
        review.stored = Some((stored.origin, stored.digest));
        Ok(review)
    }

    pub fn has_no_actions(&self) -> bool {
        self.plan.actions.is_empty() && !self.plan.changes_something()
    }

    /// Whether the plan can run without any question.
    pub fn is_harmless(&self) -> bool {
        let s = self.plan.summary();
        s.conflicts + s.blocked == 0
            && !deploy::needs_consent(&self.plan, None)
            && !self.changed.iter().any(|p| deploy::needs_consent(&self.plan, Some(p)))
    }

    /// Whether the settings decided about every existing file, on servers that
    /// do not need special care.
    pub fn is_settled(&self) -> bool {
        !self.decisions.is_empty()
            && deploy::is_settled(&self.plan)
            && self.changed.iter().all(|p| p.environment != Environment::Prod)
    }

    /// Whether an edited file replaces exactly the version it was made from, on
    /// a server where this does not need special care.
    pub fn is_plain_replacement(&self) -> bool {
        let s = self.plan.summary();
        s.conflicts + s.blocked + s.deletes == 0
            && s.writes == 1
            && self.changed.iter().all(|p| p.environment != Environment::Prod)
    }

    /// Edited file that this plan sends.
    pub fn draft(&self) -> Option<Uuid> {
        if let After::Sent { draft, .. } = &self.after { Some(draft.id) } else { None }
    }

    /// Records the consent and starts the execution.
    pub fn approve(&self, engine: &Engine) -> Result<Option<Command>> {
        let digest = match &self.stored {
            Some((origin, digest)) if !is_left(origin) => {
                engine.store.decide_plan(self.plan.plan_id, digest, true)?;
                // The program that prepared the plan executes it itself.
                return Ok(None);
            }
            stored => {
                for profile in &self.changed {
                    profile.ensure_writable()?;
                }
                match stored {
                    Some((_, digest)) => digest.clone(),
                    None => engine.store.save_plan(&self.plan, ORIGIN)?,
                }
            }
        };
        engine.store.decide_plan(self.plan.plan_id, &digest, true)?;
        let label = printable(&self.plan.target_label);
        Ok(Some(Command::Execute { plan: self.plan.plan_id, label, after: self.after.clone() }))
    }

    fn decide_all(&mut self, kind: ActionKind) {
        for a in &self.original.actions {
            let open = matches!(a.kind, ActionKind::Conflict)
                || (kind == ActionKind::Skip && matches!(a.kind, ActionKind::Replace | ActionKind::Blocked));
            if open {
                self.decisions.insert(a.path.clone(), kind);
            }
        }
        self.plan = self.original.with_decisions(&self.decisions);
    }

    /// Applies one way of treating existing files to all of them.
    fn apply_existing(&mut self) {
        self.decisions =
            self.original.actions.iter().filter_map(|a| Some((a.path.clone(), self.existing.decide(a)?))).collect();
        self.plan = self.original.with_decisions(&self.decisions);
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) -> bool {
        title(ui, &printable(&self.plan.target_label));
        ui.horizontal(|ui| {
            for p in &self.changed {
                environment(ui, p.environment);
            }
            if let Some((origin, _)) = &self.stored {
                badge(ui, &t!("app.origin", name = author(origin)), Tone::Info);
            }
            let s = self.plan.summary();
            let open = s.conflicts + s.blocked;
            badge(ui, &t!("app.plan_writes", count = s.writes, size = size(s.bytes)), Tone::Ok);
            if s.deletes > 0 {
                badge(ui, &t!("app.plan_deletes", count = s.deletes), Tone::Danger);
            }
            if open > 0 {
                badge(ui, &t!("app.plan_open", count = open), Tone::Warn);
            }
            if s.skipped > 0 {
                badge(ui, &t!("app.plan_skipped", count = s.skipped), Tone::Quiet);
            }
        });
        hint(ui, &format!("{}  →  {}", printable(&self.plan.source.path), printable(&self.plan.target.path)));

        let choices = self.original.actions.iter().any(|a| !a.choices(self.original.mode).is_empty());
        let copied = self.original.actions.iter().any(|a| a.spare.is_some());
        if copied && self.stored.is_none() {
            let label = |e: Existing| if e == Existing::Ask { t!("app.existing_table") } else { e.label() };
            let items = Existing::ALL.map(|e| (e, label(e)));
            if choice(ui, &t!("app.existing_all"), &mut self.existing, &items) {
                self.apply_existing();
            }
        } else if choices && self.stored.is_none() {
            ui.horizontal(|ui| {
                if button(ui, &t!("app.replace_all"), Kind::Secondary).clicked() {
                    self.decide_all(ActionKind::Replace);
                }
                if button(ui, &t!("app.skip_all"), Kind::Secondary).clicked() {
                    self.decide_all(ActionKind::Skip);
                }
            });
        }
        if !self.rows.is_empty() {
            self.table(ui, actions);
        }
        crate::steps::planned(ui, &self.plan);

        let s = self.plan.summary();
        let production = self.changed.iter().find(|p| p.environment == Environment::Prod);
        if s.deletes > 0 {
            notice(ui, &t!("app.delete_hint"), Tone::Info);
        }
        if let Some(p) = production {
            notice(ui, &t!("app.production_hint"), Tone::Danger);
            let label = t!("app.retype", name = printable(&p.name));
            field(ui, &label, &mut self.typed, false);
        }
        let named = production.is_none_or(|p| p.name == self.typed);
        let ready = s.conflicts + s.blocked == 0 && self.plan.changes_something() && named;
        let (label, kind) = if self.stored.is_some() {
            (t!("app.approve"), Kind::Danger)
        } else if s.deletes > 0 || production.is_some() {
            (t!("app.execute"), Kind::Danger)
        } else {
            (t!("app.execute"), Kind::Primary)
        };
        let choice = decide(ui, &label, ready, kind);
        if choice == Some(true) {
            match self.approve(engine) {
                Ok(command) => actions.extend(command.map(Action::Send)),
                Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
            }
            actions.push(Action::Reload);
        }
        choice.is_some()
    }

    fn table(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let height =
            (ui.available_height() - 170.0 - if self.plan.steps.is_empty() { 0.0 } else { 150.0 }).clamp(120.0, 380.0);
        let mut decision = None;
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let area = ScrollArea::vertical().max_height(height).auto_shrink([false, true]);
            area.show_rows(ui, ROW, self.rows.len(), |ui, range| {
                for row in &self.rows[range] {
                    let (before, now) = (&self.original.actions[*row], &self.plan.actions[*row]);
                    ui.horizontal(|ui| {
                        ui.set_height(ROW);
                        let options = before.choices(self.original.mode);
                        if !options.is_empty() && self.stored.is_none() {
                            let mut kind = now.kind;
                            let list = egui::ComboBox::from_id_salt(("decision", *row))
                                .width(130.0)
                                .icon(arrow)
                                .selected_text(kind.label())
                                .show_ui(ui, |ui| {
                                    for option in options {
                                        if ui.selectable_value(&mut kind, option, option.label()).changed() {
                                            decision = Some((before.path.clone(), option));
                                        }
                                    }
                                });
                            let name = printable(&format!("{}: {}", before.path, now.kind.label()));
                            list.response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &name));
                        } else {
                            let (rect, _) = ui.allocate_exact_size(vec2(130.0, ROW), Sense::hover());
                            let ink = if now.kind == ActionKind::Delete { p.danger } else { p.muted };
                            cell(ui, rect.with_min_x(rect.left() + 9.0), now.kind.label(), ink, false);
                        }
                        let both = before.kind.changes_something() || before.kind == ActionKind::Conflict;
                        let both = both
                            && !matches!(before.kind, ActionKind::Create | ActionKind::CreateBack)
                            && before.kind != ActionKind::Delete;
                        if icon_button(ui, Icon::FileText, 24.0, both, &t!("app.show_difference")).clicked() {
                            let plan = Box::new(self.original.clone());
                            actions.push(Action::Send(Command::Difference { plan, path: before.path.clone() }));
                        }
                        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                        let reason = (rect.width() * 0.34).max(150.0);
                        let bytes = rect.right() - reason - 14.0;
                        let path = printable(&now.path);
                        cell(ui, rect.with_max_x(bytes - 90.0), path.clone(), p.ink, false);
                        if now.size > 0 {
                            let area = rect.with_min_x(bytes - 80.0).with_max_x(bytes);
                            cell(ui, area, size(now.size), p.muted, true);
                        }
                        let text = printable(&now.reason.to_string());
                        cell(ui, rect.with_min_x(bytes + 14.0), text.clone(), p.muted, false);
                        response.on_hover_text(format!("{path}\n{text}"));
                    });
                }
            });
        });
        if let Some((path, kind)) = decision {
            self.decisions.insert(path, kind);
            self.plan = self.original.with_decisions(&self.decisions);
        }
    }
}

/// Name of the program that prepared a plan, without identifiers.
fn author(origin: &str) -> String {
    if is_left(origin) { t!("app.origin_task") } else { printable(origin) }
}

/// Lists that change rarely, so they are read only on demand.
#[derive(Default)]
pub struct History {
    pub waiting: Vec<StoredPlan>,
    deployments: Vec<Deployment>,
    events: Vec<Event>,
    query: String,
    withdraw: bool,
}

impl History {
    pub fn reload(&mut self, engine: &Engine) -> Result<()> {
        self.waiting = engine.store.pending_plans()?;
        self.waiting.retain(|s| s.origin != ORIGIN && s.plan.expires_at > Utc::now());
        self.deployments = engine.store.deployments(None, None, 100)?;
        self.events = engine.store.events(&self.query, EVENTS)?;
        Ok(())
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn show_waiting(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        hint(ui, &t!("app.consents_hint"));
        if self.waiting.is_empty() {
            card(ui, |ui| ui.label(t!("app.consents_empty")));
        }
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            for stored in &self.waiting {
                card(ui, |ui| {
                    title(ui, &printable(&stored.plan.target_label));
                    let s = stored.plan.summary();
                    ui.horizontal(|ui| {
                        badge(ui, &t!("app.origin", name = author(&stored.origin)), Tone::Info);
                        badge(ui, &t!("app.plan_writes", count = s.writes, size = size(s.bytes)), Tone::Ok);
                        if s.deletes > 0 {
                            badge(ui, &t!("app.plan_deletes", count = s.deletes), Tone::Danger);
                        }
                        hint(ui, &t!("app.valid_until", time = local_time(stored.plan.expires_at)));
                    });
                    ui.horizontal(|ui| {
                        if button(ui, &t!("app.review"), Kind::Primary).clicked() {
                            let copy = engine.store.plan(stored.plan.plan_id);
                            match copy.and_then(|s| Review::of_stored(engine, s)) {
                                Ok(r) => actions.push(Action::ask(Dialog::Review(Box::new(r)))),
                                Err(e) => actions.push(Action::ask(Dialog::problem(e.message().to_string()))),
                            }
                        }
                        if button(ui, &t!("app.reject"), Kind::Danger).clicked() {
                            let done = engine.store.decide_plan(stored.plan.plan_id, &stored.digest, false);
                            actions.push(Action::after(done));
                        }
                    });
                });
            }
        });
    }

    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        if !self.deployments.is_empty() {
            crate::widgets::switch(ui, &mut self.withdraw, &t!("app.withdraw"));
        }
        let half = ui.available_height() / 2.0;
        ScrollArea::vertical().id_salt("deployments").max_height(half).auto_shrink([false, true]).show(ui, |ui| {
            if self.deployments.is_empty() {
                hint(ui, &t!("app.history_empty"));
            }
            for d in &self.deployments {
                ui.horizontal(|ui| {
                    let tone = if d.code == 0 { Tone::Ok } else { Tone::Danger };
                    let state = if d.code == 0 { TransferState::Done } else { TransferState::Failed };
                    badge(ui, &state.label(), tone);
                    hint(ui, &local_time(d.started));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, &t!("app.undo"), Kind::Ghost).clicked() {
                            actions.push(Action::Send(Command::Restore { job: d.id, withdraw: self.withdraw }));
                        }
                        if button(ui, &t!("app.details"), Kind::Ghost).clicked() {
                            actions.push(Action::ask(Dialog::Report(Box::new(d.clone()))));
                        }
                        hint(ui, &t!("app.files", count = d.items.len()));
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(printable(&d.label)).truncate());
                        });
                    });
                });
            }
        });
        ui.separator();
        let search = ui.add(input(&mut self.query).hint_text(t!("app.search")).desired_width(280.0));
        let search = named(search, &t!("app.search"));
        if search.changed() {
            match engine.store.events(&self.query, EVENTS) {
                Ok(events) => self.events = events,
                Err(e) => actions.push(Action::after(Err::<(), Error>(e))),
            }
        }
        journal(ui, &self.events);
    }
}
