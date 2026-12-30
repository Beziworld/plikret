//! Queue of transfers in the lower part of the window.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use egui::{
    self, Align, CursorIcon, FontId, Layout, Rect, Role, ScrollArea, Sense, Stroke, Ui, WidgetInfo, pos2, vec2,
};
use plikret_core::model::{Event, Location, Overwrite, Profile, Transfer, TransferState};
use plikret_core::t;
use plikret_core::text::{printable, size};
use uuid::Uuid;

use crate::Action;
use crate::commands::Do;
use crate::editing::Editing;
use crate::ending::{Ending, Watch};
use crate::engine::Engine;
use crate::files::file_icon;
use crate::icons::Icon;
use crate::terminal::Terminals;
use crate::theme::{palette, semibold};
use crate::widgets::{
    Kind, Tone, badge, cell, cell_with, focus_ring, icon, icon_button, icon_text, local_time, menu_item, progress,
    toggle_icon,
};

const ROW: f32 = 30.0;
/// Height of the bar with tabs, visible also when the list is hidden.
pub const TABS: f32 = 38.0;
/// Period over which the speed is measured.
const WINDOW: f32 = 1.0;

/// Bytes per second in both directions, seen from this computer.
#[derive(Clone, Copy, Default)]
pub struct Speed {
    pub up: f64,
    pub down: f64,
}

impl Speed {
    /// Number of remembered measurements.
    pub const KEPT: usize = 60;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Queue,
    Finished,
    Problems,
    Edited,
    Terminal,
    Journal,
}

impl Tab {
    #[cfg(test)]
    const TRANSFERS: [Self; 3] = [Self::Queue, Self::Finished, Self::Problems];

    fn contains(self, state: TransferState) -> bool {
        let problem = state.needs_attention();
        let active = matches!(state, TransferState::Running | TransferState::Queued | TransferState::Paused);
        match self {
            Self::Queue => active && !problem,
            Self::Problems => problem,
            Self::Finished => !active && !problem,
            Self::Edited | Self::Terminal | Self::Journal => false,
        }
    }
}

pub struct Transfers {
    list: Vec<Transfer>,
    revision: Option<u64>,
    pub tab: Tab,
    /// Moment and transferred bytes at the start of the current measurement.
    measured: Option<(Instant, HashMap<Uuid, u64>)>,
    /// Speed of single transfers.
    single: HashMap<Uuid, f64>,
    pub speeds: VecDeque<Speed>,
    pub ending: Watch,
}

impl Default for Transfers {
    fn default() -> Self {
        Self {
            list: Vec::new(),
            revision: None,
            tab: Tab::Queue,
            measured: None,
            single: HashMap::new(),
            speeds: VecDeque::new(),
            ending: Watch::default(),
        }
    }
}

fn moved(t: &Transfer) -> u64 {
    if t.state == TransferState::Done { t.size } else { t.offset }
}

impl Transfers {
    /// Reads the queue when it changed or when something is running.
    pub fn update(&mut self, engine: &Engine) {
        let totals = engine.queue.totals();
        let revision = Some(engine.queue.revision());
        if totals.running > 0 || revision != self.revision {
            self.list = engine.queue.snapshot();
            // Unfinished work stays at the top of the list.
            self.list.sort_by_key(|t| (rank(t.state), std::cmp::Reverse(t.priority)));
            self.revision = revision;
        }
        let state = || self.list.iter().map(|t| (t.id, moved(t))).collect::<HashMap<_, _>>();
        let now = Instant::now();
        match &self.measured {
            None if totals.running > 0 => self.measured = Some((now, state())),
            Some((start, before)) if now.duration_since(*start).as_secs_f32() >= WINDOW => {
                let seconds = now.duration_since(*start).as_secs_f64();
                let mut speed = Speed::default();
                self.single.clear();
                for t in &self.list {
                    let bytes = moved(t).saturating_sub(before.get(&t.id).copied().unwrap_or(0)) as f64 / seconds;
                    if bytes > 0.0 {
                        speed.up += if t.target.profile.is_some() { bytes } else { 0.0 };
                        speed.down += if t.source.profile.is_some() { bytes } else { 0.0 };
                        self.single.insert(t.id, bytes);
                    }
                }
                self.speeds.push_back(speed);
                if self.speeds.len() > Speed::KEPT {
                    self.speeds.pop_front();
                }
                self.measured = (totals.running > 0).then(|| (now, state()));
                if totals.running == 0 {
                    self.speeds.clear();
                }
            }
            _ => {}
        }
    }

    /// Short description for the status bar.
    pub fn status(&self, engine: &Engine) -> String {
        let s = engine.queue.totals();
        if s.running + s.waiting == 0 {
            return t!("app.queue_idle");
        }
        if s.running == 0 && s.delayed > 0 {
            return t!("flow.waiting", count = s.delayed);
        }
        let speed: f64 = self.single.values().sum();
        t!("app.queue_status", count = s.running + s.waiting, left = size(s.bytes_left), speed = size(speed as u64))
    }

    pub fn is_paused(&self) -> bool {
        self.list.iter().any(|t| t.state == TransferState::Paused)
    }

    /// Text of the notification shown after the work.
    pub fn summary(&self, engine: &Engine) -> String {
        match engine.queue.totals().attention {
            0 => t!("ending.done"),
            count => t!("ending.done_with_problems", count),
        }
    }

    /// Failed transfers grouped by their reason, the most frequent first.
    fn reasons(&self) -> Vec<(usize, String)> {
        let mut counts = std::collections::BTreeMap::<i32, usize>::new();
        for t in self.list.iter().filter(|t| Tab::Problems.contains(t.state)) {
            *counts.entry(t.code.unwrap_or(if t.state == TransferState::Conflict { 4 } else { 1 })).or_default() += 1;
        }
        let mut reasons: Vec<_> = counts.into_iter().map(|(code, count)| (count, reason(code))).collect();
        reasons.sort_by_key(|r| std::cmp::Reverse(r.0));
        reasons
    }

    /// Shows what failed and lets the user repeat it.
    fn problems(&self, ui: &mut Ui, engine: &Engine, actions: &mut Vec<Action>) {
        ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), Layout::left_to_right(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add_space(12.0);
            let failed = self.list.iter().any(|t| t.state == TransferState::Failed);
            let sign = (Icon::RefreshCw, None);
            if icon_text(ui, failed, sign, &t!("flow.repeat_failed"), Kind::Secondary, 27.0).clicked() {
                actions.push(Action::after(engine.inside(|| engine.queue.repeat_failed())));
            }
            if icon_text(ui, true, (Icon::Copy, None), &t!("flow.copy_list"), Kind::Ghost, 27.0).clicked() {
                let lines = self.list.iter().filter(|t| Tab::Problems.contains(t.state)).map(|t| {
                    let error = t.error.as_ref().map_or_else(|| t.state.label(), ToString::to_string);
                    format!("{}\t{}", printable(&t.target.path), printable(&error))
                });
                ui.copy_text(lines.collect::<Vec<_>>().join("\n"));
            }
            for (count, reason) in self.reasons() {
                badge(ui, &format!("{count} × {reason}"), Tone::Danger);
            }
        });
    }

    /// Changes all transfers that are in one of the given states.
    pub fn command(&self, engine: &Engine, command: Do) -> plikret_core::Result<()> {
        let ids: Vec<Uuid> = self.list.iter().map(|t| t.id).collect();
        engine.inside(|| match command {
            Do::Pause => engine.queue.pause(&ids),
            Do::Resume => engine.queue.resume(&ids),
            _ => engine.queue.clear_finished(),
        })
    }

    pub fn show(
        &mut self,
        ui: &mut Ui,
        engine: &Engine,
        (events, editing, profiles): (&[Event], &Editing, &[Profile]),
        (terminals, offer, free): (&mut Terminals, Option<(&Profile, &Location)>, bool),
        open: bool,
        actions: &mut Vec<Action>,
    ) {
        ui.spacing_mut().item_spacing.y = 0.0;
        self.tabs(ui, (editing.count(), terminals.count()), open, actions);
        if !open {
            return;
        }
        if self.tab == Tab::Journal {
            journal(ui, events);
            return;
        }
        if self.tab == Tab::Edited {
            editing.show(ui, profiles, actions);
            return;
        }
        if self.tab == Tab::Terminal {
            terminals.show(ui, offer, free, actions);
            return;
        }
        let shown: Vec<usize> = (0..self.list.len()).filter(|&i| self.tab.contains(self.list[i].state)).collect();
        if shown.is_empty() {
            let text = match self.tab {
                Tab::Queue => t!("app.queue_empty"),
                Tab::Finished => t!("app.finished_empty"),
                _ => t!("app.problems_empty"),
            };
            ui.centered_and_justified(|ui| crate::widgets::hint(ui, &text));
            return;
        }
        if self.tab == Tab::Problems {
            self.problems(ui, engine, actions);
        }
        self.header(ui);
        ScrollArea::vertical().id_salt("queue").auto_shrink(false).show_rows(ui, ROW, shown.len(), |ui, range| {
            for i in range {
                let after = shown.get(i + 1).map(|&n| self.list[n].id);
                self.row(ui, &self.list[shown[i]], after, engine, actions);
            }
        });
    }

    fn tabs(&mut self, ui: &mut Ui, (edited, sessions): (usize, usize), open: bool, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let bar = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), TABS));
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, p.soft));
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)));
        ui.allocate_rect(bar, Sense::hover());
        let ui = &mut inner;
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(4.0);
        let count = |tab: Tab| self.list.iter().filter(|t| tab.contains(t.state)).count();
        let names = [
            (Tab::Queue, t!("app.queue_view")),
            (Tab::Finished, t!("app.finished")),
            (Tab::Problems, t!("app.problems")),
            (Tab::Edited, t!("app.edited")),
            (Tab::Terminal, t!("app.terminal")),
            (Tab::Journal, t!("app.journal")),
        ];
        for (tab, name) in names {
            let number = match tab {
                Tab::Edited => edited,
                Tab::Terminal => sessions,
                _ => count(tab),
            };
            let active = open && self.tab == tab;
            let warns = tab == Tab::Problems && number > 0;
            let text = if number > 0 { format!("{name}  {number}") } else { name };
            let ink = match (warns, active) {
                (true, _) => p.danger,
                (_, true) => p.strong,
                _ => p.muted,
            };
            let galley = ui.painter().layout_no_wrap(text.clone(), FontId::new(13.0, semibold()), ink);
            let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 24.0, TABS), Sense::click());
            response.widget_info(|| WidgetInfo::selected(Role::Button, true, active, &text));
            ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
            if active {
                let line = rect.shrink2(vec2(10.0, 0.0));
                ui.painter().hline(line.x_range(), rect.bottom() - 1.0, Stroke::new(2.0, p.accent));
            }
            focus_ring(ui, &response, rect.shrink(4.0));
            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                if !open || self.tab == tab {
                    actions.push(Action::Do(Do::Dock));
                }
                self.tab = tab;
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.add_space(6.0);
            let (sign, name) =
                if open { (Icon::ChevronDown, t!("app.collapse")) } else { (Icon::ChevronUp, t!("app.expand")) };
            if icon_button(ui, sign, 28.0, true, &name).clicked() {
                actions.push(Action::Do(Do::Dock));
            }
            let any = |wanted: &[TransferState]| self.list.iter().any(|t| wanted.contains(&t.state));
            use TransferState::{Cancelled, Failed, Paused, Queued, Running};
            let buttons = [
                (Do::Clear, count(Tab::Finished) > 0),
                (Do::Resume, any(&[Paused, Failed, Cancelled])),
                (Do::Pause, any(&[Queued, Running])),
            ];
            let current = self.ending.chosen;
            let name = format!("{}: {}", t!("ending.title"), current.label());
            let clock = toggle_icon(ui, Icon::Clock3, 28.0, true, current != Ending::Nothing, &name);
            egui::Popup::menu(&clock).show(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for ending in Ending::ALL {
                    let sign = if ending == current { Icon::Check } else { ending.icon() };
                    if menu_item(ui, sign, &ending.label(), "") {
                        self.ending.chosen = ending;
                    }
                }
            });
            for (command, enabled) in buttons {
                if icon_button(ui, command.icon(), 28.0, enabled, &command.label()).clicked() {
                    actions.push(Action::Do(command));
                }
            }
        });
    }

    fn header(&self, ui: &mut Ui) {
        let p = palette(ui.ctx());
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 27.0), Sense::hover());
        ui.painter().rect_filled(rect, egui::CornerRadius::ZERO, p.sub);
        let c = Columns::of(rect);
        let detail = if self.tab == Tab::Queue { t!("app.progress") } else { t!("app.result") };
        let mut names =
            vec![(c.name, t!("app.name"), false), (c.way, t!("app.direction"), false), (c.size, t!("app.size"), true)];
        names.push((c.progress, detail, false));
        if self.tab == Tab::Queue {
            names.extend([(c.speed, t!("app.speed"), true), (c.left, t!("app.time_left"), true)]);
        }
        for (area, name, right) in names {
            if area.width() > 20.0 {
                cell_with(ui, area, name, FontId::proportional(12.0), p.muted, right);
            }
        }
    }

    fn row(&self, ui: &mut Ui, t: &Transfer, after: Option<Uuid>, engine: &Engine, actions: &mut Vec<Action>) {
        use TransferState::{Cancelled, Conflict, Done, Failed, Paused, Queued, Running, Skipped, Uncertain};
        let p = palette(ui.ctx());
        let sense = if t.state == Queued { Sense::click_and_drag() } else { Sense::click() };
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), sense);
        let name = t.target.path.rsplit('/').next().unwrap_or(&t.target.path);
        response.widget_info(|| {
            WidgetInfo::labeled(Role::ListItem, true, format!("{} {}", t.target.path, t.state.label()))
        });
        if response.hovered() {
            ui.painter().rect_filled(rect, egui::CornerRadius::ZERO, p.hover);
        }
        let c = Columns::of(rect);
        let (sign, color) = file_icon(name, p);
        icon(ui.painter(), sign, pos2(c.name.left() + 8.0, rect.center().y), 15.0, color);
        let mut text = c.name;
        text.min.x += 24.0;
        cell(ui, text, printable(name), p.ink, false);

        let (arrow, color, way) = match (t.source.profile, t.target.profile) {
            (Some(_), Some(_)) => (Icon::ArrowLeftRight, p.violet, t!("app.between_servers")),
            (None, Some(_)) => (Icon::ArrowUp, p.accent, t!("app.sending")),
            (Some(_), None) => (Icon::ArrowDown, p.info, t!("app.receiving")),
            (None, None) => (Icon::ArrowRight, p.muted, t!("app.locally")),
        };
        icon(ui.painter(), arrow, pos2(c.way.left() + 7.0, rect.center().y), 14.0, color);
        let mut text = c.way;
        text.min.x += 20.0;
        if text.width() > 0.0 {
            cell(ui, text, way, p.muted, false);
        }
        cell(ui, c.size, size(t.size), p.muted, true);
        self.detail(ui, t, &c, color);

        let run = |work: &dyn Fn(&[Uuid]) -> plikret_core::Result<()>| Action::after(engine.inside(|| work(&[t.id])));
        let mut buttons = Vec::new();
        if matches!(t.state, Queued | Running | Paused | Failed | Conflict | Uncertain) {
            buttons.push((Icon::X, t!("app.cancel")));
        }
        match t.state {
            Queued | Running => buttons.push((Icon::Pause, t!("app.pause"))),
            Paused | Failed | Cancelled => buttons.push((Icon::Play, t!("app.resume"))),
            Conflict | Uncertain => buttons.push((Icon::ArrowRight, t!("app.skip"))),
            Done | Skipped => {}
        }
        let mut part = ui.new_child(
            egui::UiBuilder::new().id_salt(t.id).max_rect(c.buttons).layout(Layout::right_to_left(Align::Center)),
        );
        part.spacing_mut().item_spacing.x = 0.0;
        for (sign, name) in buttons {
            if icon_button(&mut part, sign, 25.0, true, &name).clicked() {
                actions.push(match sign {
                    Icon::X => run(&|ids| engine.queue.cancel(ids)),
                    Icon::Pause => run(&|ids| engine.queue.pause(ids)),
                    Icon::Play => run(&|ids| engine.queue.resume(ids)),
                    _ => run(&|ids| engine.queue.resolve(ids, Overwrite::Skip)),
                });
            }
        }
        let full = t.error.as_ref().map_or_else(
            || format!("{}\n{}", printable(&t.source.path), printable(&t.target.path)),
            |e| format!("{}\n{e}", printable(&t.target.path)),
        );
        if t.state == Queued {
            response.dnd_set_drag_payload(Dragged(t.id));
            if response.dragged() {
                ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
            }
            // The upper half of a row means the place before it.
            let above = ui.input(|i| i.pointer.interact_pos()).is_some_and(|at| at.y < rect.center().y);
            if response.dnd_hover_payload::<Dragged>().is_some() {
                let y = if above { rect.top() } else { rect.bottom() };
                ui.painter().hline(rect.x_range(), y, Stroke::new(2.0, p.accent));
            }
            if let Some(dragged) = response.dnd_release_payload::<Dragged>() {
                let before = if above { Some(t.id) } else { after };
                if dragged.0 != t.id && before != Some(dragged.0) {
                    actions.push(Action::after(engine.inside(|| engine.queue.move_before(&[dragged.0], before))));
                }
            }
        }
        let response = response.on_hover_text(full);
        response.context_menu(|ui| {
            if t.state == Queued {
                let waiting: Vec<Uuid> = self.list.iter().filter(|t| t.state == Queued).map(|t| t.id).collect();
                let at = waiting.iter().position(|id| *id == t.id).unwrap_or(0);
                let (first, last) = (at == 0, at + 1 == waiting.len());
                let moves = [
                    (!first, Icon::ArrowUp, t!("app.first"), waiting.first().copied()),
                    (!first, Icon::ChevronUp, t!("flow.earlier"), waiting.get(at.saturating_sub(1)).copied()),
                    (!last, Icon::ChevronDown, t!("flow.later"), waiting.get(at + 2).copied()),
                    (!last, Icon::ArrowDown, t!("flow.last"), None),
                ];
                for (possible, sign, name, before) in moves {
                    if possible && menu_item(ui, sign, &name, "") {
                        actions.push(run(&|ids| engine.queue.move_before(ids, before)));
                    }
                }
            }
            if menu_item(ui, Icon::Copy, &t!("app.copy_path"), "") {
                ui.copy_text(t.target.path.clone());
            }
        });
    }

    fn detail(&self, ui: &Ui, t: &Transfer, c: &Columns, color: egui::Color32) {
        let p = palette(ui.ctx());
        if let (Some(error), true) = (&t.error, t.state != TransferState::Done) {
            let area = Rect::from_min_max(c.progress.min, c.left.max);
            cell(ui, area, printable(&error.to_string()), p.danger, false);
            return;
        }
        match t.state {
            TransferState::Done => {
                icon(ui.painter(), Icon::Check, pos2(c.progress.left() + 7.0, c.progress.center().y), 14.0, p.accent);
                let mut area = Rect::from_min_max(c.progress.min, c.left.max);
                area.min.x += 20.0;
                cell(ui, area, t.verification.label(), p.muted, false);
            }
            TransferState::Running | TransferState::Paused if t.size > 0 => {
                let part = t.offset as f32 / t.size as f32;
                let mut bar = c.progress;
                bar.max.x -= 42.0;
                let bar = Rect::from_center_size(bar.center(), vec2(bar.width(), 5.0));
                progress(ui, bar, part, if t.state == TransferState::Paused { p.faint } else { color });
                cell_with(ui, c.progress, format!("{:.0}%", part * 100.0), FontId::proportional(12.0), p.ink, true);
                let speed = self.single.get(&t.id).copied().unwrap_or(0.0);
                if t.state == TransferState::Paused {
                    cell(ui, c.speed, t.state.label(), p.muted, true);
                } else if speed > 0.0 {
                    cell(ui, c.speed, format!("{}/s", size(speed as u64)), p.ink, true);
                    let seconds = ((t.size - t.offset.min(t.size)) as f64 / speed) as u64;
                    cell(ui, c.left, duration(seconds), p.muted, true);
                }
            }
            _ => cell(ui, c.progress, t.state.label(), p.muted, false),
        }
    }
}

struct Columns {
    name: Rect,
    way: Rect,
    size: Rect,
    progress: Rect,
    speed: Rect,
    left: Rect,
    buttons: Rect,
}

impl Columns {
    fn of(rect: Rect) -> Self {
        let mut right = rect.right() - 8.0;
        let mut take = |width: f32| {
            let area = Rect::from_min_max(pos2(right - width, rect.top()), pos2(right, rect.bottom()));
            right -= width + 14.0;
            area
        };
        let (buttons, left, speed) = (take(52.0), take(62.0), take(82.0));
        let progress = take((rect.width() * 0.2).clamp(110.0, 260.0));
        // In a narrow window the arrow alone shows the direction, so names stay readable.
        let (size, way) = (take(74.0), take(if rect.width() < 800.0 { 16.0 } else { 124.0 }));
        let name = Rect::from_min_max(pos2(rect.left() + 12.0, rect.top()), pos2(right, rect.bottom()));
        Self { name, way, size, progress, speed, left, buttons }
    }
}

/// Remaining time, for example `4:05` or `1:02:33`.
fn duration(seconds: u64) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

pub fn journal(ui: &mut Ui, events: &[Event]) {
    if events.is_empty() {
        ui.centered_and_justified(|ui| crate::widgets::hint(ui, &t!("app.history_empty")));
        return;
    }
    let p = palette(ui.ctx());
    ScrollArea::vertical().id_salt("journal").auto_shrink(false).show_rows(ui, 26.0, events.len(), |ui, range| {
        for e in &events[range] {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 26.0), Sense::hover());
            let mut left = rect.left() + 12.0;
            let mut take = |width: f32| {
                let area = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
                left += width + 12.0;
                area
            };
            let detail = e.detail.to_string();
            cell(ui, take(124.0), local_time(e.time), p.muted, false);
            cell(ui, take(120.0), e.operation.label(), p.ink, false);
            let ink = if e.outcome.needs_attention() { p.danger } else { p.accent };
            cell(ui, take(110.0), e.outcome.label(), ink, false);
            let path = take(((rect.right() - rect.left()) * 0.42).max(160.0));
            cell(ui, path, printable(&e.path), p.ink, false);
            let rest = Rect::from_min_max(pos2(path.right() + 12.0, rect.top()), rect.max - vec2(8.0, 0.0));
            if rest.width() > 40.0 {
                cell(ui, rest, printable(&detail), p.muted, false);
            }
            response.on_hover_text(format!("{}\n{}", printable(&e.path), printable(&detail)));
        }
    });
}

/// Transfer that is being moved in the queue.
struct Dragged(Uuid);

/// Name of a group of errors with the same exit code.
fn reason(code: i32) -> String {
    match code {
        2 => t!("flow.reason_missing"),
        3 => t!("flow.reason_connection"),
        4 => t!("flow.reason_conflict"),
        5 => t!("flow.reason_locked"),
        7 => t!("flow.reason_content"),
        _ => t!("flow.reason_files"),
    }
}

fn rank(state: TransferState) -> u8 {
    match state {
        TransferState::Running => 0,
        s if s.needs_attention() => 1,
        TransferState::Queued => 2,
        TransferState::Paused => 3,
        _ => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_transfer_belongs_to_exactly_one_tab() {
        for state in TransferState::ALL {
            assert_eq!(Tab::TRANSFERS.iter().filter(|t| t.contains(state)).count(), 1, "{state:?}");
        }
    }

    #[test]
    fn remaining_time_is_short() {
        assert_eq!([duration(5), duration(245), duration(3753)], ["0:05", "4:05", "1:02:33"]);
    }
}
