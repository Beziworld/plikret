//! Panel with the content of one directory, local or remote.

use std::cmp::Ordering;
use std::collections::BTreeSet;

use eframe::egui::{
    self, Align, Color32, CornerRadius, CursorIcon, FontId, Key, Layout, Modifiers, Pos2, Rect, Role, ScrollArea,
    Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use eframe::epaint::StrokeKind;
use plikret_core::model::{Entry, EntryKind, Environment, Location, Profile};
use plikret_core::text::{printable, size};
use plikret_core::{path as paths, t};

use crate::Action;
use crate::commands::Do;
use crate::compare::State;
use crate::dialogs::{Dialog, NameFor};
use crate::engine::{Command, Side};
use crate::icons::Icon;
use crate::theme::{Palette, palette, semibold};
use crate::widgets::{
    Kind, RADIUS, Tone, badge, button, cell, cell_with, focus_ring, icon, icon_button, input, local_time, menu_item,
    toggle_icon,
};

const ROW: f32 = 29.0;
const SIZE: f32 = 76.0;
const TIME: f32 = 122.0;
const MODE: f32 = 42.0;
const STATE: f32 = 108.0;
/// Remembered directories of one panel.
const HISTORY: usize = 50;
const FOOTER: f32 = 31.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Name,
    Size,
    Modified,
    Mode,
    State,
}

/// Files dragged from a panel.
struct Dragged(Side);

pub struct Panel {
    side: Side,
    pub place: Location,
    /// Path being typed by the user.
    path: String,
    entries: Vec<Entry>,
    /// Visible entries after filtering and sorting.
    order: Vec<u32>,
    selected: BTreeSet<String>,
    cursor: usize,
    anchor: usize,
    filter: String,
    site_filter: String,
    sort: (Column, bool),
    number: u64,
    loading: bool,
    problem: Option<String>,
    offset: f32,
    height: f32,
    reveal: bool,
    back: Vec<Location>,
    forward: Vec<Location>,
    /// The path is being typed instead of being shown as parts.
    editing: bool,
    /// The filter or the path should receive the keyboard.
    focus: Option<Field>,
    filtering: bool,
    /// Differences from the other panel, in the order of `entries`.
    states: Option<Vec<State>>,
    only_differences: bool,
    /// Increases when the listing changes.
    pub version: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Filter,
    Path,
}

/// Everything a panel shows besides its own content.
pub struct Around<'a> {
    pub profiles: &'a [Profile],
    pub active: bool,
    pub bookmarked: bool,
}

impl Panel {
    pub fn new(side: Side) -> Self {
        Self {
            side,
            place: Location { profile: None, path: String::new() },
            path: String::new(),
            entries: Vec::new(),
            order: Vec::new(),
            selected: BTreeSet::new(),
            cursor: 0,
            anchor: 0,
            filter: String::new(),
            site_filter: String::new(),
            sort: (Column::Name, true),
            number: 0,
            loading: false,
            problem: None,
            offset: 0.0,
            height: 0.0,
            reveal: false,
            back: Vec::new(),
            forward: Vec::new(),
            editing: false,
            focus: None,
            filtering: false,
            states: None,
            only_differences: false,
            version: 0,
        }
    }

    /// Requests a listing; the previous content disappears at once, so an
    /// operation cannot use names from another directory.
    pub fn open(&mut self, place: Location) -> Command {
        if place != self.place && !self.place.path.is_empty() {
            self.back.push(self.place.clone());
            self.forward.clear();
            if self.back.len() > HISTORY {
                self.back.remove(0);
            }
        }
        self.load(place)
    }

    /// Returns to the previous directory, or moves forward again.
    pub fn travel(&mut self, back: bool) -> Option<Command> {
        let place = if back { self.back.pop() } else { self.forward.pop() }?;
        let left = if back { &mut self.forward } else { &mut self.back };
        left.push(self.place.clone());
        Some(self.load(place))
    }

    fn load(&mut self, place: Location) -> Command {
        self.editing = false;
        self.states = None;
        self.version += 1;
        if place != self.place {
            self.selected.clear();
            self.filter.clear();
            (self.cursor, self.anchor, self.offset) = (0, 0, 0.0);
            self.entries.clear();
            self.order.clear();
        }
        self.path.clone_from(&place.path);
        self.place = place.clone();
        self.number += 1;
        (self.loading, self.problem) = (true, None);
        Command::List { side: self.side, number: self.number, place }
    }

    pub fn refresh(&mut self) -> Command {
        self.open(self.place.clone())
    }

    pub fn listed(&mut self, number: u64, path: String, entries: Vec<Entry>) {
        if number != self.number {
            return;
        }
        self.loading = false;
        self.path.clone_from(&path);
        self.place.path = path;
        self.entries = entries;
        self.states = None;
        self.version += 1;
        let names: BTreeSet<_> = self.entries.iter().map(|e| e.name.as_str()).collect();
        self.selected.retain(|n| names.contains(n.as_str()));
        self.arrange();
    }

    pub fn failed(&mut self, number: u64, problem: String) {
        if number == self.number {
            (self.loading, self.problem) = (false, Some(problem));
            self.entries.clear();
            self.order.clear();
            self.version += 1;
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn is_compared(&self) -> bool {
        self.states.is_some()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn has_directory(&self, name: &str) -> bool {
        self.entries.iter().any(|e| e.name == name && e.kind != EntryKind::File)
    }

    pub fn set_states(&mut self, states: Option<Vec<State>>, only_differences: bool) {
        self.states = states;
        self.only_differences = only_differences;
        if self.states.is_none() && self.sort.0 == Column::State {
            self.sort = (Column::Name, true);
        }
        self.arrange();
    }

    pub fn is_empty_place(&self) -> bool {
        self.place.path.is_empty() && !self.loading
    }

    fn arrange(&mut self) {
        let filter = self.filter.to_lowercase();
        let keep = |e: &Entry| {
            filter.is_empty()
                || if filter.contains(['*', '?']) {
                    paths::name_matches(&filter, &e.name.to_lowercase())
                } else {
                    e.name.to_lowercase().contains(&filter)
                }
        };
        let mut order: Vec<(u32, String)> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(i, e)| {
                let differs = |s: &Vec<State>| s.get(*i).is_none_or(|s| s.differs());
                keep(e) && (!self.only_differences || self.states.as_ref().is_none_or(differs))
            })
            .map(|(i, e)| (i as u32, e.name.to_lowercase()))
            .collect();
        let (column, ascending) = self.sort;
        let entries = &self.entries;
        order.sort_by(|(a, a_name), (b, b_name)| {
            let (x, y) = (&entries[*a as usize], &entries[*b as usize]);
            let folders = (y.kind == EntryKind::Dir).cmp(&(x.kind == EntryKind::Dir));
            let by = match column {
                Column::Name => Ordering::Equal,
                Column::Size => x.size.cmp(&y.size),
                Column::Modified => x.modified.cmp(&y.modified),
                Column::Mode => x.mode.cmp(&y.mode),
                Column::State => {
                    let state = |i: u32| self.states.as_ref().and_then(|s| s.get(i as usize));
                    state(*a).cmp(&state(*b))
                }
            }
            .then_with(|| a_name.cmp(b_name));
            folders.then(if ascending { by } else { by.reverse() })
        });
        self.order = order.into_iter().map(|(i, _)| i).collect();
        self.cursor = self.cursor.min(self.order.len().saturating_sub(1));
        self.anchor = self.anchor.min(self.order.len().saturating_sub(1));
        // Hidden entries must not take part in an operation.
        if self.order.len() < self.entries.len() {
            let visible: BTreeSet<_> = self.order.iter().map(|&i| self.entries[i as usize].name.as_str()).collect();
            self.selected.retain(|n| visible.contains(n.as_str()));
        }
    }

    fn at(&self, row: usize) -> Option<&Entry> {
        self.order.get(row).map(|&i| &self.entries[i as usize])
    }

    pub fn names(&self) -> Vec<String> {
        self.selected.iter().cloned().collect()
    }

    #[cfg(feature = "screenshots")]
    pub fn all_names(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.name.clone()).collect()
    }

    pub fn up(&mut self) -> Command {
        let path = paths::parent(&self.place.path).to_owned();
        self.open(Location { path, ..self.place.clone() })
    }

    fn select(&mut self, row: usize, keys: Modifiers) {
        let Some(name) = self.at(row).map(|e| e.name.clone()) else { return };
        if keys.shift {
            let (from, to) = (self.anchor.min(row), self.anchor.max(row));
            if !keys.command {
                self.selected.clear();
            }
            let range: Vec<_> = (from..=to).filter_map(|r| self.at(r)).map(|e| e.name.clone()).collect();
            self.selected.extend(range);
        } else if keys.command {
            if !self.selected.remove(&name) {
                self.selected.insert(name);
            }
            self.anchor = row;
        } else {
            self.selected = [name].into();
            self.anchor = row;
        }
        self.cursor = row;
    }

    fn enter(&mut self, row: usize, actions: &mut Vec<Action>) {
        let Some(entry) = self.at(row) else { return };
        if matches!(entry.kind, EntryKind::Dir | EntryKind::Symlink) {
            actions.push(Action::Enter(self.side, entry.name.clone()));
        } else if entry.kind == EntryKind::File {
            self.selected = [entry.name.clone()].into();
            actions.push(Action::Transfer(self.side));
        }
    }

    /// Handles keys while no text field is active.
    pub fn keys(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let pressed = |key: Key, keys: Modifiers| ctx.input_mut(|i| i.consume_key(keys, key));
        let last = self.order.len().saturating_sub(1);
        let page = ((self.height / ROW) as usize).max(2) - 1;
        for (key, target) in [
            (Key::ArrowDown, (self.cursor + 1).min(last)),
            (Key::ArrowUp, self.cursor.saturating_sub(1)),
            (Key::PageDown, (self.cursor + page).min(last)),
            (Key::PageUp, self.cursor.saturating_sub(page)),
            (Key::Home, 0),
            (Key::End, last),
        ] {
            for keys in [Modifiers::SHIFT, Modifiers::NONE] {
                if pressed(key, keys) {
                    self.select(target, keys);
                    self.reveal = true;
                }
            }
        }
        if pressed(Key::Enter, Modifiers::NONE) {
            self.enter(self.cursor, actions);
        }
    }

    /// Permissions have no meaning in listings that do not contain them.
    fn last_column(&self) -> Option<Column> {
        if self.states.is_some() {
            Some(Column::State)
        } else {
            self.entries.iter().any(|e| e.mode.is_some()).then_some(Column::Mode)
        }
    }

    /// Carries out a command that concerns only this panel.
    pub fn command(&mut self, command: Do, actions: &mut Vec<Action>) {
        match command {
            Do::SelectAll => {
                self.selected = self.order.iter().map(|&i| self.entries[i as usize].name.clone()).collect();
            }
            Do::Delete => self.delete(actions),
            Do::Rename => self.rename(actions),
            Do::Mode => self.change_mode(actions),
            Do::NewDir => actions.push(Action::ask(Dialog::name(NameFor::NewDir, self.place.clone(), ""))),
            Do::Refresh => actions.push(Action::Send(self.refresh())),
            Do::Back | Do::Forward => actions.extend(self.travel(command == Do::Back).map(Action::Send)),
            Do::Filter => (self.filtering, self.focus) = (true, Some(Field::Filter)),
            Do::EditPath => (self.editing, self.focus) = (true, Some(Field::Path)),
            _ => {}
        }
    }

    fn change_mode(&self, actions: &mut Vec<Action>) {
        let first = self.entries.iter().find(|e| self.selected.contains(&e.name)).and_then(|e| e.mode);
        if let (Some(mode), true) = (first, self.place.profile.is_some()) {
            let mode = format!("{:03o}", mode & 0o7777);
            actions.push(Action::ask(Dialog::name(NameFor::Mode(self.names()), self.place.clone(), &mode)));
        }
    }

    fn delete(&self, actions: &mut Vec<Action>) {
        if !self.selected.is_empty() {
            actions.push(Action::Send(Command::Delete { root: self.place.clone(), names: self.names() }));
        }
    }

    fn rename(&self, actions: &mut Vec<Action>) {
        if let [name] = self.names().as_slice() {
            actions.push(Action::ask(Dialog::name(NameFor::Rename(name.clone()), self.place.clone(), name)));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, around: &Around, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let area = ui.max_rect();
        let line = if around.active { p.accent.lerp_to_gamma(p.line, 0.45) } else { p.line };
        let round = CornerRadius::same(9);
        ui.painter().rect_filled(area, round, p.surface);
        let response = ui.interact(area, ui.scope_id().with("drop"), Sense::hover());
        let mut inner = ui.new_child(UiBuilder::new().max_rect(area.shrink(1.0)));
        inner.spacing_mut().item_spacing = vec2(4.0, 0.0);
        self.head(&mut inner, around, actions);
        self.path_row(&mut inner, around, actions);
        if self.filtering {
            self.filter_row(&mut inner);
        }
        self.header(&mut inner);
        self.list(&mut inner, actions);
        self.footer(&mut inner, around.profiles);
        ui.painter().rect_stroke(area, round, Stroke::new(1.0, line), StrokeKind::Inside);
        if response.dnd_hover_payload::<Dragged>().is_some_and(|d| d.0 != self.side) {
            ui.painter().rect_stroke(area, round, Stroke::new(2.0, p.accent), StrokeKind::Inside);
        }
        if response.dnd_release_payload::<Dragged>().is_some_and(|d| d.0 != self.side) {
            actions.push(Action::Transfer(1 - self.side));
        }
    }

    /// Name of the opened computer together with the list of servers.
    fn head(&mut self, ui: &mut Ui, around: &Around, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let area = strip(ui, 44.0);
        ui.painter().hline(area.x_range(), area.bottom(), Stroke::new(1.0, p.soft));
        let mut row = inside(ui, area, "head");
        let ui = &mut row;
        let current = self.place.profile.and_then(|id| around.profiles.iter().find(|p| p.id == id));
        let name = current.map_or_else(|| t!("app.this_computer"), |p| printable(&p.name));
        let sign = if current.is_some() { Icon::Server } else { Icon::Monitor };

        let badges = if current.is_some() { 130.0 } else { 20.0 };
        let width = (ui.available_width() - badges - 70.0).max(80.0);
        let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), FontId::new(13.5, semibold()), p.strong);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width - 58.0);
        let galley = ui.painter().layout_job(job);
        let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 58.0, 32.0), Sense::click());
        response.widget_info(|| WidgetInfo::labeled(Role::ComboBox, true, &name));
        if response.hovered() {
            ui.painter().rect_filled(rect, RADIUS, p.hover);
        }
        let y = rect.center().y;
        icon(ui.painter(), sign, pos2(rect.left() + 16.0, y), 17.0, if current.is_some() { p.accent } else { p.info });
        ui.painter().galley(pos2(rect.left() + 32.0, y - galley.size().y / 2.0), galley, p.strong);
        icon(ui.painter(), Icon::ChevronDown, pos2(rect.right() - 13.0, y), 13.0, p.muted);
        focus_ring(ui, &response, rect);
        let response = response.on_hover_cursor(CursorIcon::PointingHand);
        egui::Popup::menu(&response).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            self.places(ui, around.profiles, actions);
        });

        if let Some(p) = current {
            environment(ui, p.environment);
            if p.read_only {
                badge(ui, &t!("cli.read_only"), Tone::Info);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = icon_button(ui, Icon::Ellipsis, 28.0, true, &t!("app.more_commands"));
            egui::Popup::menu(&more).show(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for command in [Do::NewDir, Do::SelectAll, Do::Rename, Do::Mode, Do::Delete, Do::EditPath] {
                    if menu_item(ui, command.icon(), &command.label(), command.keys()) {
                        actions.extend([Action::Activate(self.side), Action::Do(command)]);
                    }
                }
            });
            let filter = toggle_icon(ui, Icon::Search, 28.0, true, self.filtering, &t!("app.filter"));
            if filter.clicked() {
                self.filtering = !self.filtering;
                self.focus = self.filtering.then_some(Field::Filter);
                if !self.filtering && !self.filter.is_empty() {
                    self.filter.clear();
                    self.arrange();
                }
            }
        });
    }

    fn places(&mut self, ui: &mut Ui, profiles: &[Profile], actions: &mut Vec<Action>) {
        ui.set_width(300.0);
        let field = ui.add(input(&mut self.site_filter).hint_text(t!("app.search")).desired_width(f32::INFINITY));
        if !field.has_focus() && ui.memory(|m| m.focused().is_none()) {
            field.request_focus();
        }
        let mut chosen = None;
        ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.site_filter.is_empty() && menu_item(ui, Icon::Monitor, &t!("app.this_computer"), "") {
                chosen = Some(None);
            }
            for p in profiles.iter().filter(|p| p.matches(&self.site_filter, None)) {
                let name = printable(&crate::sites::full_name(p));
                if menu_item(ui, Icon::Server, &name, &p.environment.label()) {
                    chosen = Some(Some(p.id));
                }
            }
        });
        if let Some(profile) = chosen {
            self.site_filter.clear();
            actions.push(Action::Open(self.side, profile));
            ui.close();
        }
    }

    fn path_row(&mut self, ui: &mut Ui, around: &Around, actions: &mut Vec<Action>) {
        let area = strip(ui, 42.0);
        let mut row = inside(ui, area, "path");
        let ui = &mut row;
        ui.spacing_mut().item_spacing.x = 1.0;
        let side = self.side;
        let root = paths::parent(&self.place.path) == self.place.path;
        for (command, ready) in
            [(Do::Back, !self.back.is_empty()), (Do::Forward, !self.forward.is_empty()), (Do::Up, !root)]
        {
            if icon_button(ui, command.icon(), 28.0, ready, &command.label()).clicked() {
                actions.extend([Action::Activate(side), Action::Do(command)]);
            }
        }
        ui.add_space(5.0);
        let width = (ui.available_width() - 34.0).max(60.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, 30.0), Sense::hover());
        if self.editing {
            self.path_field(ui, rect, actions);
        } else {
            self.crumbs(ui, rect, around.bookmarked, actions);
        }
        ui.add_space(4.0);
        if icon_button(ui, Icon::RefreshCw, 28.0, true, &t!("app.refresh")).clicked() {
            actions.push(Action::Send(self.refresh()));
        }
    }

    fn path_field(&mut self, ui: &mut Ui, rect: Rect, actions: &mut Vec<Action>) {
        let field = ui.put(rect, input(&mut self.path).desired_width(rect.width()));
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, t!("app.path")));
        if self.focus == Some(Field::Path) {
            self.focus = None;
            field.request_focus();
            return;
        }
        if field.lost_focus() {
            self.editing = false;
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                let typed = self.path.trim().replace('\\', "/");
                // A drive letter needs the root directory to be complete.
                let typed = if typed.len() == 2 && typed.ends_with(':') { typed + "/" } else { typed };
                actions.push(Action::Send(self.open(Location { path: typed, ..self.place.clone() })));
            } else {
                self.path.clone_from(&self.place.path);
            }
        }
    }

    /// Path divided into parts that can be clicked.
    fn crumbs(&mut self, ui: &mut Ui, rect: Rect, bookmarked: bool, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let field = ui.interact(rect, ui.scope_id().with("crumbs"), Sense::click());
        field.widget_info(|| WidgetInfo::labeled(Role::Button, true, t!("app.edit_path")));
        let line = Stroke::new(1.0, if field.hovered() { p.faint } else { p.line });
        ui.painter().rect(rect, RADIUS, p.field, line, StrokeKind::Inside);
        focus_ring(ui, &field, rect);
        if field.on_hover_cursor(CursorIcon::Text).clicked() {
            (self.editing, self.focus) = (true, Some(Field::Path));
            actions.push(Action::Activate(self.side));
        }

        let mut parts = Vec::new();
        let mut path = self.place.path.clone();
        while !path.is_empty() {
            let parent = paths::parent(&path).to_owned();
            let name = path[parent.len().min(path.len())..].trim_matches('/').to_owned();
            let last = parent == path || name.is_empty();
            parts.push((if last { path.clone() } else { name }, path));
            if last {
                break;
            }
            path = parent;
        }
        let star = Rect::from_center_size(pos2(rect.right() - 16.0, rect.center().y), vec2(24.0, 24.0));
        let font = FontId::proportional(13.0);
        let galleys: Vec<_> = parts
            .iter()
            .map(|(name, _)| ui.painter().layout_no_wrap(printable(name), font.clone(), Color32::PLACEHOLDER))
            .collect();
        // Leading parts give way, because the end of a path says the most.
        let space = star.left() - rect.left() - 34.0;
        let (mut used, mut shown) = (0.0, 0);
        for galley in &galleys {
            used += galley.size().x + 22.0;
            if used > space && shown > 0 {
                break;
            }
            shown += 1;
        }
        let mut x = rect.left() + 8.0;
        if shown < parts.len() {
            icon(ui.painter(), Icon::Ellipsis, pos2(x + 8.0, rect.center().y), 13.0, p.faint);
            x += 20.0;
        }
        let clip = Rect::from_min_max(rect.min, pos2(star.left(), rect.bottom()));
        for (i, galley) in galleys.into_iter().enumerate().take(shown).rev() {
            let size = galley.size();
            let part = Rect::from_min_size(pos2(x, rect.center().y - 11.0), vec2(size.x + 8.0, 22.0)).intersect(clip);
            let response = ui.interact(part, ui.scope_id().with(("crumb", i)), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Link, true, &parts[i].0));
            if response.hovered() {
                ui.painter().rect_filled(part, CornerRadius::same(4), p.hover);
            }
            let ink = if i == 0 || response.hovered() { p.strong } else { p.muted };
            let at = pos2(x + 4.0, rect.center().y - size.y / 2.0);
            ui.painter().with_clip_rect(clip).galley(at, galley, ink);
            focus_ring(ui, &response, part);
            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                actions.extend([Action::Activate(self.side), Action::Ascend(self.side, i)]);
            }
            x += size.x + 8.0;
            if i > 0 {
                icon(ui.painter(), Icon::ChevronRight, pos2(x + 6.0, rect.center().y), 11.0, p.faint);
                x += 13.0;
            }
        }
        let name = if bookmarked { t!("app.remove_bookmark") } else { t!("app.bookmark") };
        let response = ui.interact(star, ui.scope_id().with("star"), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, bookmarked, &name));
        let ink = match (bookmarked, response.hovered()) {
            (true, _) => p.folder,
            (_, true) => p.strong,
            _ => p.faint,
        };
        icon(ui.painter(), Icon::Star, star.center(), 15.0, ink);
        focus_ring(ui, &response, star);
        if response.on_hover_text(name).clicked() {
            actions.extend([Action::Activate(self.side), Action::Do(Do::Bookmark)]);
        }
    }

    fn filter_row(&mut self, ui: &mut Ui) {
        let area = strip(ui, 38.0);
        let mut row = inside(ui, area.translate(vec2(0.0, -4.0)), "filter");
        let width = row.available_width();
        let field = row.add(input(&mut self.filter).hint_text(t!("app.filter_hint")).desired_width(width - 20.0));
        field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, t!("app.filter")));
        if self.focus == Some(Field::Filter) {
            self.focus = None;
            field.request_focus();
        }
        if field.changed() {
            self.arrange();
        }
        if field.lost_focus() && row.input(|i| i.key_pressed(Key::Escape)) {
            self.filtering = false;
            self.filter.clear();
            self.arrange();
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let p = palette(ui.ctx());
        let rect = strip(ui, 30.0);
        ui.painter().rect_filled(rect, CornerRadius::ZERO, p.sub);
        for y in [rect.top(), rect.bottom()] {
            ui.painter().hline(rect.x_range(), y, Stroke::new(1.0, p.soft));
        }
        let cells = columns(rect, self.last_column());
        let last =
            if self.states.is_some() { (Column::State, t!("app.state")) } else { (Column::Mode, t!("app.mode")) };
        let titles = [
            (Column::Name, t!("app.name")),
            (Column::Size, t!("app.size")),
            (Column::Modified, t!("app.modified")),
            last,
        ];
        for ((column, title), area) in titles.into_iter().zip(cells) {
            if area.width() < 1.0 {
                continue;
            }
            let response = ui.interact(area, ui.scope_id().with(("column", column as u8)), Sense::click());
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &title));
            let sorted = self.sort.0 == column;
            let ink = if response.hovered() || sorted { p.ink } else { p.muted };
            let font = FontId::proportional(12.0);
            let width = ui.painter().layout_no_wrap(title.clone(), font.clone(), ink).size().x + 11.0;
            // A column of signs is too narrow for its title.
            if area.width() > 20.0 {
                cell_with(ui, area, title.clone(), font, ink, column == Column::Size);
            }
            if sorted {
                let x = if column == Column::Size { area.right() - width } else { area.left() + width };
                let mark = if self.sort.1 { Icon::ChevronUp } else { Icon::ChevronDown };
                icon(ui.painter(), mark, pos2(x, area.center().y), 11.0, ink);
            }
            focus_ring(ui, &response, area.shrink2(vec2(0.0, 3.0)));
            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                self.sort = (column, !sorted || !self.sort.1);
                self.arrange();
            }
        }
    }

    fn list(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let space = (ui.available_height() - FOOTER).max(ROW);
        let (area, background) = ui.allocate_exact_size(vec2(ui.available_width(), space), Sense::click());
        let background_menu = |ui: &mut Ui, panel: &mut Self, actions: &mut Vec<Action>| {
            for command in [Do::NewDir, Do::SelectAll, Do::Refresh] {
                if menu_item(ui, command.icon(), &command.label(), command.keys()) {
                    panel.command(command, actions);
                }
            }
        };
        if background.clicked() {
            self.selected.clear();
            actions.push(Action::Activate(self.side));
        }
        background.context_menu(|ui| background_menu(ui, self, actions));

        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(area).layout(Layout::top_down(Align::Min)));
        inner.set_clip_rect(area.intersect(ui.clip_rect()));
        if let Some(problem) = self.problem.clone() {
            let mut part = inner.new_child(UiBuilder::new().max_rect(area.shrink(14.0)));
            crate::widgets::notice(&mut part, &problem, Tone::Danger);
            part.add_space(10.0);
            if button(&mut part, &t!("app.retry"), Kind::Secondary).clicked() {
                actions.push(Action::Send(self.refresh()));
            }
        } else if self.loading && self.entries.is_empty() {
            inner.centered_and_justified(|ui| ui.spinner());
        } else if self.order.is_empty() {
            let text = if self.entries.is_empty() {
                t!("app.empty")
            } else if self.filter.is_empty() {
                t!("app.no_differences")
            } else {
                t!("app.nothing_found")
            };
            inner.centered_and_justified(|ui| crate::widgets::hint(ui, &text));
        } else {
            self.rows(&mut inner, actions);
        }
    }

    fn footer(&self, ui: &mut Ui, profiles: &[Profile]) {
        let p = palette(ui.ctx());
        let area = strip(ui, FOOTER - 1.0);
        ui.painter().hline(area.x_range(), area.top(), Stroke::new(1.0, p.soft));
        let chosen: u64 = self.entries.iter().filter(|e| self.selected.contains(&e.name)).map(|e| e.size).sum();
        let text = if self.selected.is_empty() {
            t!("app.entries", count = self.order.len())
        } else {
            t!("app.selected", count = self.selected.len(), size = size(chosen))
        };
        let server = self.place.profile.and_then(|id| profiles.iter().find(|p| p.id == id));
        let link = server.map_or_else(|| t!("app.local_disk"), |p| format!("{} · {}", p.protocol.label(), p.port));
        let row = area.shrink2(vec2(12.0, 0.0));
        let font = FontId::proportional(12.0);
        cell_with(ui, row.with_max_x(row.center().x + 40.0), text, font.clone(), p.muted, false);
        cell_with(ui, row.with_min_x(row.center().x + 50.0), link, font, p.muted, true);
    }

    fn rows(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = ScrollArea::vertical().id_salt(("rows", self.side)).auto_shrink(false);
        if std::mem::take(&mut self.reveal) {
            let top = self.cursor as f32 * ROW;
            let offset = self.offset.min(top).max(top + ROW - self.height);
            area = area.vertical_scroll_offset(offset);
        }
        let output = area.show_rows(ui, ROW, self.order.len(), |ui, range| {
            for row in range {
                self.row(ui, row, actions);
            }
        });
        (self.offset, self.height) = (output.state.clamped_offset().y, output.inner_rect.height());
    }

    fn row(&mut self, ui: &mut Ui, row: usize, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let Some(entry) = self.at(row).cloned() else { return };
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click_and_drag());
        let chosen = self.selected.contains(&entry.name);
        response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, chosen, &entry.name));
        let fill = match (chosen, response.hovered()) {
            (true, _) => p.select,
            (_, true) => p.hover,
            _ => Color32::TRANSPARENT,
        };
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
        if chosen {
            let mark = Rect::from_min_size(rect.min, vec2(3.0, rect.height()));
            ui.painter().rect_filled(mark, CornerRadius::ZERO, p.accent);
        }
        let state = self.states.as_ref().and_then(|s| s.get(self.order[row] as usize)).copied();
        let [mut name, bytes, time, last] = columns(rect, self.last_column());
        glyph(ui, pos2(name.left() + 8.0, name.center().y), &entry);
        name.min.x += 25.0;
        cell(ui, name, printable(&entry.name), if chosen { p.strong } else { p.ink }, false);
        let small = |area: Rect, text: String, ink: Color32, right: bool| {
            if area.width() > 1.0 {
                cell_with(ui, area, text, FontId::proportional(12.5), ink, right);
            }
        };
        if entry.kind == EntryKind::File {
            small(bytes, size(entry.size), p.muted, true);
        }
        if let Some(t) = entry.modified {
            small(time, local_time(t), p.muted, false);
        }
        if let Some(state) = state {
            let (sign, color) = state.look(p);
            if last.width() > 1.0 {
                icon(ui.painter(), sign, pos2(last.left() + 7.0, last.center().y), 14.0, color);
                small(last.with_min_x(last.left() + 20.0), state.label(), p.muted, false);
            }
        } else if let Some(m) = entry.mode {
            small(last, format!("{:03o}", m & 0o7777), p.muted, false);
        }
        if let Some(state) = state {
            let over = ui.input(|i| i.pointer.hover_pos()).is_some_and(|at| last.contains(at));
            if over {
                response.clone().on_hover_text(state.hint());
            }
        }

        let keys = ui.input(|i| i.modifiers);
        if response.clicked() {
            self.select(row, keys);
            actions.push(Action::Activate(self.side));
        }
        if response.double_clicked() {
            self.enter(row, actions);
        }
        if (response.secondary_clicked() || response.drag_started()) && !chosen {
            self.select(row, Modifiers::NONE);
            actions.push(Action::Activate(self.side));
        }
        if response.dragged() {
            response.dnd_set_drag_payload(Dragged(self.side));
            if let Some(pointer) = ui.pointer_interact_pos() {
                drag_label(ui, pointer, &t!("app.selected_count", count = self.selected.len()));
            }
        }
        response.context_menu(|ui| self.menu(ui, &entry, actions));
    }

    fn menu(&mut self, ui: &mut Ui, entry: &Entry, actions: &mut Vec<Action>) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let (sign, copy) = if self.side == 0 { (Icon::ArrowRight, Do::Right) } else { (Icon::ArrowLeft, Do::Left) };
        if menu_item(ui, sign, &t!("app.copy_other"), copy.keys()) {
            actions.push(Action::Transfer(self.side));
        }
        let mut commands = Vec::new();
        if self.selected.len() == 1 {
            commands.push(Do::Rename);
        }
        if entry.mode.is_some() && self.place.profile.is_some() {
            commands.push(Do::Mode);
        }
        commands.push(Do::Delete);
        for command in commands {
            if menu_item(ui, command.icon(), &command.label(), command.keys()) {
                self.command(command, actions);
            }
        }
        ui.separator();
        if menu_item(ui, Icon::Copy, &t!("app.copy_path"), "")
            && let Ok(path) = paths::join(&self.place.path, &entry.name)
        {
            ui.copy_text(path);
        }
        for command in [Do::NewDir, Do::Refresh] {
            if menu_item(ui, command.icon(), &command.label(), command.keys()) {
                self.command(command, actions);
            }
        }
    }
}

/// Exchanges the panels and reads both again, because answers that are on the
/// way belong to the previous sides.
pub fn swap(panels: &mut [Panel; 2]) -> [Command; 2] {
    panels.swap(0, 1);
    let number = panels[0].number.max(panels[1].number);
    for (side, panel) in panels.iter_mut().enumerate() {
        (panel.side, panel.number) = (side, number);
    }
    let [left, right] = panels;
    [left.refresh(), right.refresh()]
}

/// Takes a full-width strip of the panel.
fn strip(ui: &mut Ui, height: f32) -> Rect {
    ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover()).0
}

fn inside(ui: &mut Ui, area: Rect, salt: &str) -> Ui {
    let area = area.shrink2(vec2(9.0, 0.0));
    let layout = Layout::left_to_right(Align::Center);
    ui.new_child(UiBuilder::new().id_salt(salt).max_rect(area).layout(layout))
}

/// Areas of the columns; the narrow panel gives up the least needed ones.
fn columns(rect: Rect, kind: Option<Column>) -> [Rect; 4] {
    let gap = 12.0;
    let compared = kind == Some(Column::State);
    let last = match kind {
        Some(Column::State) if rect.width() > 400.0 => STATE,
        // Only the sign fits.
        Some(Column::State) => 16.0,
        Some(_) if rect.width() > 460.0 => MODE,
        _ => 0.0,
    };
    let time = if rect.width() > if compared { 480.0 } else { 390.0 } { TIME } else { 0.0 };
    let mut right = rect.right() - 12.0;
    let mut take = |width: f32| {
        let area = Rect::from_min_max(pos2(right - width, rect.top()), pos2(right, rect.bottom()));
        if width > 0.0 {
            right -= width + gap;
        }
        area
    };
    let (last, time, bytes) = (take(last), take(time), take(SIZE));
    [Rect::from_min_max(rect.min + vec2(12.0, 0.0), pos2(bytes.left() - gap, rect.bottom())), bytes, time, last]
}

/// Icon and colour of a file, chosen by its name.
pub fn file_icon(name: &str, p: &Palette) -> (Icon, Color32) {
    let name = name.to_lowercase();
    if name.starts_with(".env") || name.ends_with(".key") || name.ends_with(".pem") {
        return (Icon::FileLock2, p.violet);
    }
    match name.rsplit_once('.').map_or("", |(_, extension)| extension) {
        "php" | "phtml" => (Icon::FileCode, p.violet),
        "js" | "mjs" | "ts" | "tsx" | "jsx" | "vue" | "svelte" => (Icon::FileCode, p.warn),
        "css" | "scss" | "sass" | "less" | "html" | "htm" | "xml" | "twig" => (Icon::FileCode, p.info),
        "py" | "rs" | "go" | "rb" | "java" | "cs" | "c" | "cpp" | "h" | "sh" | "ps1" => (Icon::FileCode, p.accent),
        "json" | "toml" | "yml" | "yaml" => (Icon::Braces, p.warn),
        "ini" | "conf" | "cfg" | "htaccess" | "lock" => (Icon::FileCog, p.muted),
        "sql" | "sqlite" | "db" => (Icon::Database, p.violet),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "avif" | "svg" | "ico" => (Icon::Image, p.accent),
        "zip" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" | "tar" | "zst" => (Icon::FileArchive, p.warn),
        "pdf" => (Icon::FileText, p.danger),
        "md" | "txt" | "log" | "csv" | "doc" | "docx" => (Icon::FileText, p.info),
        _ => (Icon::File, p.muted),
    }
}

fn glyph(ui: &Ui, center: Pos2, entry: &Entry) {
    let p = palette(ui.ctx());
    let painter = ui.painter();
    match entry.kind {
        EntryKind::Dir => {
            let body = Rect::from_center_size(center + vec2(0.0, 1.5), vec2(17.0, 11.0));
            let back = Rect::from_min_max(body.min - vec2(0.0, 1.5), body.max);
            let tab = Rect::from_min_size(body.min - vec2(0.0, 3.5), vec2(8.0, 6.0));
            painter.rect_filled(tab, CornerRadius::same(2), p.folder_back);
            painter.rect_filled(back, CornerRadius::same(2), p.folder_back);
            painter.rect_filled(body.with_min_y(body.top() + 0.5), CornerRadius::same(2), p.folder);
        }
        EntryKind::File => {
            let (sign, color) = file_icon(&entry.name, p);
            icon(painter, sign, center, 16.0, color);
        }
        EntryKind::Symlink => icon(painter, Icon::Link2, center, 16.0, p.info),
        EntryKind::Other => icon(painter, Icon::SquareTerminal, center, 16.0, p.faint),
    }
}

fn drag_label(ui: &Ui, pointer: Pos2, text: &str) {
    let p = palette(ui.ctx());
    let painter = ui.layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.scope_id().with("drag")));
    let galley = painter.layout_no_wrap(text.to_owned(), FontId::new(12.5, semibold()), p.accent_ink);
    let rect = Rect::from_min_size(pointer + vec2(14.0, 10.0), galley.size() + vec2(18.0, 10.0));
    painter.rect_filled(rect, RADIUS, p.accent);
    painter.galley(rect.min + vec2(9.0, 5.0), galley, p.accent_ink);
}

pub fn tone(environment: Environment) -> Tone {
    match environment {
        Environment::Prod => Tone::Danger,
        Environment::Test => Tone::Warn,
        Environment::Dev => Tone::Info,
        Environment::Private => Tone::Quiet,
    }
}

pub fn environment(ui: &mut Ui, environment: Environment) {
    badge(ui, &environment.label(), tone(environment));
}
