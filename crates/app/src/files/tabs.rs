//! Tabs of one side of the window.
//!
//! Every tab keeps its own listing, selection and history, so moving between
//! servers shows their content at once and does not connect again.

use std::ops::{Deref, DerefMut};

use egui::epaint::StrokeKind;
use egui::{
    self, Align, CornerRadius, CursorIcon, FontId, Layout, Rect, Role, ScrollArea, Sense, Stroke, Ui, UiBuilder,
    WidgetInfo, pos2, vec2,
};
use plikret_core::model::{Entry, Environment, Location, Profile};
use plikret_core::t;
use plikret_core::text::printable;
use uuid::Uuid;

use super::{Around, Dragged, Field, Panel, inside, strip, tone};
use crate::Action;
use crate::commands::Do;
use crate::engine::{Command, Side};
use crate::icons::Icon;
use crate::sites::full_name;
use crate::theme::{palette, semibold};
use crate::widgets::{badge, cell_with, focus_ring, icon, icon_button, input, menu_item, named, toggle_icon};

const HEIGHT: f32 = 44.0;
const WIDEST: f32 = 210.0;
/// Narrower tabs would hide the names, so the bar scrolls instead.
const NARROWEST: f32 = 96.0;

pub struct Tabs {
    side: Side,
    list: Vec<Panel>,
    current: usize,
    site_filter: String,
    /// The current tab should be moved into the visible part of the bar.
    reveal: bool,
}

impl Deref for Tabs {
    type Target = Panel;

    fn deref(&self) -> &Panel {
        &self.list[self.current]
    }
}

impl DerefMut for Tabs {
    fn deref_mut(&mut self) -> &mut Panel {
        &mut self.list[self.current]
    }
}

impl Tabs {
    pub fn new(side: Side) -> Self {
        Self { side, list: vec![Panel::new(side)], current: 0, site_filter: String::new(), reveal: false }
    }

    /// Restores tabs from the previous run; each is read when it is shown.
    pub fn restore(&mut self, places: Vec<Location>, current: usize) {
        if places.is_empty() {
            return;
        }
        self.list = places.into_iter().map(|place| Panel::waiting(self.side, place)).collect();
        self.current = current.min(self.list.len() - 1);
        self.reveal = true;
    }

    pub fn places(&self) -> Vec<Location> {
        self.list.iter().map(|p| p.place.clone()).collect()
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn all(&mut self) -> impl Iterator<Item = &mut Panel> {
        self.list.iter_mut()
    }

    pub fn profiles(&self) -> impl Iterator<Item = Uuid> {
        self.list.iter().filter_map(|p| p.place.profile)
    }

    pub fn show_tab(&mut self, index: usize) {
        if index < self.list.len() {
            (self.current, self.reveal) = (index, true);
        }
    }

    pub fn step(&mut self, forward: bool) {
        let count = self.list.len();
        self.show_tab((self.current + if forward { 1 } else { count - 1 }) % count);
    }

    /// Shows a tab of the given computer; `false` means that there is none.
    pub fn find(&mut self, profile: Option<Uuid>) -> bool {
        if self.place.profile == profile {
            return true;
        }
        let found = self.list.iter().position(|p| p.place.profile == profile);
        found.inspect(|&index| self.show_tab(index)).is_some()
    }

    /// Adds a tab, or takes over one that the user has not used yet.
    pub fn add(&mut self) {
        if !self.untouched {
            self.list.insert(self.current + 1, Panel::new(self.side));
            self.show_tab(self.current + 1);
        }
    }

    /// Closes a tab. The last one becomes a view of this computer.
    pub fn close(&mut self, index: usize) {
        if index >= self.list.len() {
            return;
        }
        self.list.remove(index);
        if self.list.is_empty() {
            self.list.push(Panel::waiting(self.side, Location { profile: None, path: String::new() }));
        }
        if index < self.current || self.current == self.list.len() {
            self.current -= 1;
        }
        self.reveal = true;
    }

    /// Closes the tabs of a removed server.
    pub fn close_profile(&mut self, profile: Uuid) {
        while let Some(index) = self.list.iter().position(|p| p.place.profile == Some(profile)) {
            self.close(index);
        }
    }

    pub fn listed(&mut self, number: u64, path: &str, entries: &mut Vec<Entry>) {
        if let Some(panel) = self.list.iter_mut().find(|p| p.number == number) {
            panel.listed(path, std::mem::take(entries));
        }
    }

    pub fn failed(&mut self, number: u64, problem: &str) {
        if let Some(panel) = self.list.iter_mut().find(|p| p.number == number) {
            panel.failed(problem.to_owned());
        }
    }

    /// Request of the shown tab, when its content is missing or outdated.
    pub fn wanted(&mut self) -> Option<Command> {
        self.stale.then(|| self.refresh())
    }

    pub fn show(&mut self, ui: &mut Ui, around: &Around, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let area = ui.max_rect();
        let line = if around.active { p.accent.lerp_to_gamma(p.line, 0.45) } else { p.line };
        let round = CornerRadius::same(9);
        ui.painter().rect_filled(area, round, p.surface);
        let response = ui.interact(area, ui.scope_id().with("drop"), Sense::hover());
        let inner = area.shrink(1.0);
        let mut head = ui.new_child(UiBuilder::new().id_salt("tabs").max_rect(inner));
        self.head(&mut head, around, actions);
        let body = inner.with_min_y(inner.top() + HEIGHT);
        let id = self.id;
        let mut part = ui.new_child(UiBuilder::new().id_salt(("tab", id)).max_rect(body));
        part.spacing_mut().item_spacing = vec2(4.0, 0.0);
        self.body(&mut part, around, actions);
        ui.painter().rect_stroke(area, round, Stroke::new(1.0, line), StrokeKind::Inside);
        if response.dnd_hover_payload::<Dragged>().is_some_and(|d| d.0 != self.side) {
            ui.painter().rect_stroke(area, round, Stroke::new(2.0, p.accent), StrokeKind::Inside);
        }
        if response.dnd_release_payload::<Dragged>().is_some_and(|d| d.0 != self.side) {
            actions.push(Action::Transfer(1 - self.side));
        }
    }

    fn head(&mut self, ui: &mut Ui, around: &Around, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let area = strip(ui, HEIGHT);
        ui.painter().hline(area.x_range(), area.bottom() - 0.5, Stroke::new(1.0, p.soft));
        let mut row = inside(ui, area, "head");
        let ui = &mut row;
        ui.spacing_mut().item_spacing.x = 2.0;
        // The remaining buttons need a constant part of the bar.
        let space = (ui.available_width() - 98.0).max(NARROWEST);
        let width = (space / self.list.len() as f32 - 2.0).clamp(NARROWEST, WIDEST);
        let used = ((width + 2.0) * self.list.len() as f32).min(space);
        let (bar, _) = ui.allocate_exact_size(vec2(used, HEIGHT), Sense::hover());
        let mut part = ui.new_child(UiBuilder::new().id_salt("bar").max_rect(bar));
        let scroll = ScrollArea::horizontal().id_salt("tab-bar").auto_shrink(false);
        scroll.scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(&mut part, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for index in 0..self.list.len() {
                    self.tab(ui, index, width, around, actions);
                }
            });
        });
        self.reveal = false;

        let add = icon_button(ui, Icon::Plus, 28.0, true, &t!("app.new_tab"));
        egui::Popup::menu(&add).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            self.choose(ui, around.profiles, actions);
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let more = icon_button(ui, Icon::Ellipsis, 28.0, true, &t!("app.more_commands"));
            egui::Popup::menu(&more).show(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for command in
                    [Do::Edit, Do::NewDir, Do::SelectAll, Do::Rename, Do::Mode, Do::Delete, Do::EditPath, Do::CloseTab]
                {
                    if menu_item(ui, command.icon(), &command.label(), command.keys()) {
                        actions.extend([Action::Activate(self.side), Action::Do(command)]);
                    }
                }
            });
            let panel = &mut **self;
            if toggle_icon(ui, Icon::Search, 28.0, true, panel.filtering, &t!("app.filter")).clicked() {
                panel.filtering = !panel.filtering;
                panel.focus = panel.filtering.then_some(Field::Filter);
                if !panel.filtering && !panel.filter.is_empty() {
                    panel.filter.clear();
                    panel.arrange();
                }
            }
        });
    }

    fn tab(&self, ui: &mut Ui, index: usize, width: f32, around: &Around, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let panel = &self.list[index];
        let site = panel.place.profile.and_then(|id| around.profiles.iter().find(|p| p.id == id));
        let name = site.map_or_else(|| t!("app.this_computer"), |p| printable(&p.name));
        let current = index == self.current;
        let (rect, response) = ui.allocate_exact_size(vec2(width, 32.0), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Tab, true, current, &name));
        if current && self.reveal {
            response.scroll_to_me(None);
        }
        let over = ui.rect_contains_pointer(rect);
        if current || over {
            ui.painter().rect_filled(rect, CornerRadius::same(6), if current { p.raised } else { p.hover });
        }
        if current {
            let line = rect.shrink2(vec2(8.0, 0.0));
            ui.painter().hline(line.x_range(), rect.bottom() - 1.0, Stroke::new(2.0, p.accent));
        }
        let (sign, color) = match (panel.problem.is_some(), site) {
            (true, _) => (Icon::TriangleAlert, p.danger),
            (_, Some(site)) if site.environment == Environment::Private => (Icon::Server, p.accent),
            (_, Some(site)) => (Icon::Server, tone(site.environment).colors(p).0),
            _ => (Icon::Monitor, p.info),
        };
        icon(ui.painter(), sign, pos2(rect.left() + 15.0, rect.center().y), 15.0, color);

        let closable = self.list.len() > 1 || site.is_some();
        let cross = Rect::from_center_size(pos2(rect.right() - 13.0, rect.center().y), vec2(20.0, 20.0));
        let mut text = rect.with_min_x(rect.left() + 28.0).with_max_x(rect.right() - if closable { 26.0 } else { 8.0 });
        // The environment stays visible, because it decides how careful one has to be.
        if let Some(site) = site.filter(|s| s.environment != Environment::Private && width > 140.0) {
            let mut part = ui.new_child(
                UiBuilder::new()
                    .id_salt(("badge", panel.id))
                    .max_rect(text)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            text.max.x = badge(&mut part, &site.environment.label(), tone(site.environment)).rect.left() - 6.0;
        }
        let ink = if current { p.strong } else { p.muted };
        cell_with(ui, text, name.clone(), FontId::new(13.0, semibold()), ink, false);
        focus_ring(ui, &response, rect);

        let mut close = response.middle_clicked();
        if closable && (current || over) {
            let button = ui.interact(cross, ui.scope_id().with(("close", panel.id)), Sense::click());
            let label = t!("app.close_tab");
            button.widget_info(|| WidgetInfo::labeled(Role::Button, true, &label));
            if button.hovered() {
                ui.painter().rect_filled(cross, CornerRadius::same(4), p.line);
            }
            icon(ui.painter(), Icon::X, cross.center(), 12.0, if button.hovered() { p.strong } else { p.muted });
            focus_ring(ui, &button, cross);
            close |= button.on_hover_text(label).clicked();
        }
        let full = site.map_or(name, |p| printable(&full_name(p)));
        let mut hint = format!("{full}\n{}", printable(&panel.place.path));
        if let Some(problem) = &panel.problem {
            hint = format!("{hint}\n{}", printable(problem));
        }
        let response = response.on_hover_text(hint).on_hover_cursor(CursorIcon::PointingHand);
        if close && closable {
            actions.push(Action::CloseTab(self.side, index));
        } else if response.clicked() {
            actions.push(Action::ShowTab(self.side, index));
        }
        response.context_menu(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if menu_item(ui, Icon::Copy, &t!("app.duplicate_tab"), "") {
                actions.push(Action::NewTab(self.side, panel.place.clone()));
            }
            if closable && menu_item(ui, Icon::X, &t!("app.close_tab"), Do::CloseTab.keys()) {
                actions.push(Action::CloseTab(self.side, index));
            }
        });
    }

    /// Computers that can be opened in a new tab.
    fn choose(&mut self, ui: &mut Ui, profiles: &[Profile], actions: &mut Vec<Action>) {
        ui.set_width(300.0);
        let field = ui.add(input(&mut self.site_filter).hint_text(t!("app.search")).desired_width(f32::INFINITY));
        let field = named(field, &t!("app.search"));
        if !field.has_focus() && ui.memory(|m| m.focused().is_none()) {
            field.request_focus();
        }
        let mut chosen = None;
        ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if self.site_filter.is_empty() && menu_item(ui, Icon::Monitor, &t!("app.this_computer"), "") {
                chosen = Some(Location { profile: None, path: String::new() });
            }
            for p in profiles.iter().filter(|p| p.matches(&self.site_filter, None)) {
                if menu_item(ui, Icon::Server, &printable(&full_name(p)), &p.environment.label()) {
                    chosen = Some(Location { profile: Some(p.id), path: p.remote_root.clone() });
                }
            }
        });
        if let Some(place) = chosen {
            self.site_filter.clear();
            actions.push(Action::NewTab(self.side, place));
            ui.close();
        }
    }
}

/// Exchanges both sides together with their tabs.
pub fn swap(sides: &mut [Tabs; 2]) {
    sides.swap(0, 1);
    for (side, tabs) in sides.iter_mut().enumerate() {
        tabs.side = side;
        tabs.all().for_each(|panel| panel.side = side);
    }
}

#[cfg(test)]
mod tests {
    use plikret_core::model::EntryKind;

    use super::*;

    fn place(profile: Option<Uuid>, path: &str) -> Location {
        Location { profile, path: path.into() }
    }

    fn number(command: Command) -> u64 {
        let Command::List { number, .. } = command else { panic!("not a listing") };
        number
    }

    fn file(name: &str) -> Entry {
        Entry { name: name.into(), kind: EntryKind::File, size: 1, modified: None, mode: None, version: None }
    }

    #[test]
    fn content_appears_after_a_repeated_attempt() {
        let mut tabs = Tabs::new(1);
        let first = number(tabs.open(place(Some(Uuid::new_v4()), "/")));
        tabs.failed(first, "unknown host");
        assert!(tabs.problem.is_some());
        // The interrupted command itself is sent again after the question.
        tabs.listed(first, "/", &mut vec![file("a.txt")]);
        assert!(tabs.problem.is_none());
        assert_eq!(tabs.entries().len(), 1);
    }

    #[test]
    fn servers_keep_their_content_in_separate_tabs() {
        let (a, b) = (Some(Uuid::new_v4()), Some(Uuid::new_v4()));
        let mut tabs = Tabs::new(1);
        tabs.add();
        let first = number(tabs.open(place(a, "/a")));
        assert_eq!(tabs.list.len(), 1, "an unused tab is taken over");
        tabs.listed(first, "/a", &mut vec![file("a.txt")]);
        assert!(!tabs.find(b));
        tabs.add();
        let second = number(tabs.open(place(b, "/b")));
        // An answer reaches its own tab, also when another one is visible.
        assert!(tabs.find(a));
        tabs.listed(second, "/b", &mut vec![file("b.txt"), file("c.txt")]);
        assert_eq!((tabs.place.path.as_str(), tabs.entries().len()), ("/a", 1));
        assert!(tabs.wanted().is_none(), "a loaded tab is not read again");
        tabs.step(true);
        assert_eq!((tabs.place.path.as_str(), tabs.entries().len()), ("/b", 2));
        tabs.close(0);
        assert_eq!((tabs.list.len(), tabs.place.path.as_str()), (1, "/b"));
        tabs.close(0);
        assert_eq!((tabs.list.len(), tabs.place.profile), (1, None));
        assert!(tabs.wanted().is_some());
    }
}
