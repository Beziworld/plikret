//! Side bar with favourites, projects, servers and the speed of transfers.

use std::collections::{BTreeSet, VecDeque};

use egui::{
    self, Color32, CursorIcon, FontId, Pos2, Rect, Response, Role, ScrollArea, Sense, Shape, Stroke, Ui, WidgetInfo,
    pos2, vec2,
};
use plikret_core::model::{Environment, Location, Profile, Project};
use plikret_core::t;
use plikret_core::text::{printable, size};

use crate::commands::Do;
use crate::files::tone;
use crate::icons::Icon;
use crate::theme::{palette, semibold};
use crate::transfers::Speed;
use crate::widgets::{Kind, RADIUS, cell, cell_with, focus_ring, icon, icon_button, icon_text, input, menu_item};
use crate::{Action, View};

const ROW: f32 = 29.0;

#[derive(Default)]
pub struct Sidebar {
    query: String,
    /// Closed groups; everything is open at first.
    closed: BTreeSet<String>,
}

/// Lists shown in the side bar.
pub struct Lists<'a> {
    pub profiles: &'a [Profile],
    pub projects: &'a [Project],
    pub bookmarks: &'a [(String, Location)],
    pub places: [&'a Location; 2],
    pub waiting: usize,
    pub view: View,
}

pub struct Row<'a> {
    pub icon: Icon,
    pub color: Option<Color32>,
    pub text: &'a str,
    pub indent: f32,
    pub active: bool,
    pub environment: Option<Environment>,
}

impl Lists<'_> {
    /// Whether a favourite or a project shows this directory, so that only the
    /// most exact row is highlighted.
    fn named(&self, place: &Location) -> bool {
        self.bookmarks.iter().any(|(_, b)| b == place)
            || self
                .projects
                .iter()
                .flat_map(|p| p.targets.values())
                .any(|t| place.profile == Some(t.profile) && place.path == t.root)
    }
}

impl Sidebar {
    pub fn show(&mut self, ui: &mut Ui, lists: &Lists, speeds: &VecDeque<Speed>, actions: &mut Vec<Action>) {
        ui.spacing_mut().item_spacing.y = 6.0;
        let text = t!("app.new_connection");
        let p = palette(ui.ctx());
        let full = ui.available_width();
        ui.allocate_ui(vec2(full, 34.0), |ui| {
            ui.set_width(full);
            if wide_button(ui, &text).clicked() {
                actions.push(Action::Do(Do::NewSite));
            }
        });
        let filter = ui.add(input(&mut self.query).hint_text(t!("app.filter_sites")).desired_width(f32::INFINITY));
        filter.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, t!("app.filter_sites")));

        let charted = speeds.iter().any(|s| s.up + s.down > 0.0);
        let bottom = 4.0 * ROW + 12.0 + if charted { 84.0 } else { 0.0 };
        let height = (ui.available_height() - bottom).max(80.0);
        ScrollArea::vertical().id_salt("places").max_height(height).auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.add_space(2.0);
            self.bookmarks(ui, lists, actions);
            self.projects(ui, lists, actions);
            self.sites(ui, lists, actions);
        });

        ui.spacing_mut().item_spacing.y = 0.0;
        let line = ui.cursor().top() + 1.0;
        ui.painter().hline(ui.max_rect().x_range(), line, Stroke::new(1.0, p.line));
        ui.add_space(7.0);
        if charted {
            chart(ui, speeds);
        }
        for (view, count) in
            [(View::Tasks, 0), (View::Consents, lists.waiting), (View::History, 0), (View::Settings, 0)]
        {
            let name = view.label();
            let row = Row {
                icon: view.icon(),
                color: None,
                text: &name,
                indent: 0.0,
                active: lists.view == view,
                environment: None,
            };
            let response = place(ui, &row);
            if count > 0 {
                let at = response.rect.right_center() - vec2(16.0, 0.0);
                ui.painter().circle_filled(at, 9.0, p.warn_bg);
                let font = FontId::new(11.5, semibold());
                ui.painter().text(at, egui::Align2::CENTER_CENTER, count.to_string(), font, p.warn);
            }
            if response.clicked() {
                actions.push(Action::Do(Do::Show(view)));
            }
        }
    }

    fn matches(&self, text: &str) -> bool {
        self.query.is_empty() || text.to_lowercase().contains(&self.query.to_lowercase())
    }

    /// Whether the group shows its content; a filter opens every group.
    fn group(&mut self, ui: &mut Ui, key: &str, name: &str, indent: f32) -> bool {
        let p = palette(ui.ctx());
        let open = !self.closed.contains(key) || !self.query.is_empty();
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
        response.widget_info(|| WidgetInfo::selected(Role::Button, true, open, name));
        if response.hovered() {
            ui.painter().rect_filled(rect, RADIUS, p.hover);
        }
        let sign = if open { Icon::ChevronDown } else { Icon::ChevronRight };
        icon(ui.painter(), sign, pos2(rect.left() + indent + 11.0, rect.center().y), 13.0, p.faint);
        let mut text = rect;
        text.min.x += indent + 22.0;
        text.max.x -= 6.0;
        cell_with(ui, text, name.to_owned(), FontId::new(12.0, semibold()), p.muted, false);
        focus_ring(ui, &response, rect);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() && !self.closed.remove(key) {
            self.closed.insert(key.into());
        }
        open
    }

    fn bookmarks(&mut self, ui: &mut Ui, lists: &Lists, actions: &mut Vec<Action>) {
        let shown: Vec<_> = lists.bookmarks.iter().filter(|(name, _)| self.matches(name)).collect();
        if shown.is_empty() || !self.group(ui, "*", &t!("app.favourites"), 0.0) {
            return;
        }
        for (name, target) in shown {
            let color = Some(palette(ui.ctx()).folder);
            let text = printable(name);
            let row = Row {
                icon: Icon::Star,
                color,
                text: &text,
                indent: 12.0,
                active: lists.view == View::Files && lists.places.contains(&target),
                environment: None,
            };
            let response = place(ui, &row).on_hover_text(printable(&target.path));
            if response.clicked() {
                actions.push(Action::Visit(target.clone()));
            }
            response.context_menu(|ui| {
                if menu_item(ui, Icon::Trash2, &t!("app.remove"), "") {
                    actions.push(Action::Unbookmark(target.clone()));
                }
            });
        }
    }

    fn projects(&mut self, ui: &mut Ui, lists: &Lists, actions: &mut Vec<Action>) {
        let shown: Vec<_> = lists.projects.iter().filter(|p| self.matches(&p.name)).collect();
        if shown.is_empty() || !self.group(ui, "/", &t!("app.projects_view"), 0.0) {
            return;
        }
        for project in shown {
            if !self.group(ui, &project.id.to_string(), &printable(&project.name), 12.0) {
                continue;
            }
            for (name, target) in &project.targets {
                let site = lists.profiles.iter().find(|p| p.id == target.profile);
                let text = printable(name);
                let row = Row {
                    icon: Icon::Server,
                    color: None,
                    text: &text,
                    indent: 34.0,
                    active: lists.view == View::Files
                        && lists
                            .places
                            .iter()
                            .filter(|p| !lists.bookmarks.iter().any(|(_, b)| b == **p))
                            .any(|p| p.profile == Some(target.profile) && p.path == target.root),
                    environment: site.map(|p| p.environment),
                };
                if place(ui, &row).clicked() {
                    actions.push(Action::OpenTarget(project.id, name.clone()));
                }
            }
            let text = t!("app.manage_project");
            let row =
                Row { icon: Icon::Settings, color: None, text: &text, indent: 34.0, active: false, environment: None };
            if place(ui, &row).clicked() {
                actions.push(Action::EditProject(project.id));
            }
        }
    }

    fn sites(&mut self, ui: &mut Ui, lists: &Lists, actions: &mut Vec<Action>) {
        let open = self.group(ui, "@", &t!("app.servers"), 0.0);
        if !open {
            return;
        }
        let shown: Vec<_> = lists.profiles.iter().filter(|p| p.matches(&self.query, None)).collect();
        if shown.is_empty() {
            let text = if lists.profiles.is_empty() { t!("app.no_sites") } else { t!("app.nothing_found") };
            ui.horizontal_wrapped(|ui| {
                ui.add_space(22.0);
                crate::widgets::hint(ui, &text);
            });
            if lists.profiles.is_empty() {
                ui.add_space(8.0);
                let sign = (Icon::ArrowDown, None);
                if icon_text(ui, true, sign, &t!("app.import"), Kind::Secondary, 30.0).clicked() {
                    actions.push(Action::Do(Do::Import));
                }
            }
            return;
        }
        let mut folder: Option<(&str, bool)> = None;
        for site in shown {
            if folder.is_none_or(|(name, _)| name != site.folder) {
                let open = site.folder.is_empty()
                    || self.group(ui, &format!("@{}", site.folder), &printable(&site.folder), 12.0);
                folder = Some((&site.folder, open));
            }
            if folder.is_some_and(|(_, open)| !open) {
                continue;
            }
            self.site(ui, site, lists, actions);
        }
    }

    fn site(&self, ui: &mut Ui, site: &Profile, lists: &Lists, actions: &mut Vec<Action>) {
        let text = printable(&site.name);
        let row = Row {
            icon: Icon::Server,
            color: None,
            text: &text,
            indent: if site.folder.is_empty() { 12.0 } else { 24.0 },
            active: lists.view == View::Files
                && lists.places.iter().any(|p| p.profile == Some(site.id) && !lists.named(p)),
            environment: Some(site.environment).filter(|e| *e != Environment::Private),
        };
        let response = place(ui, &row);
        if response.clicked() {
            actions.push(Action::Open(1, Some(site.id)));
        }
        response.context_menu(|ui| {
            if menu_item(ui, Icon::ArrowLeft, &t!("app.open_left"), "") {
                actions.push(Action::Open(0, Some(site.id)));
            }
            if menu_item(ui, Icon::ArrowRight, &t!("app.open_right"), "") {
                actions.push(Action::Open(1, Some(site.id)));
            }
            if menu_item(ui, Icon::Settings, &t!("app.edit_site"), "") {
                actions.push(Action::EditSite(site.id));
            }
        });
    }
}

fn wide_button(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, text));
    let fill = if response.hovered() { p.hover } else { p.raised };
    ui.painter().rect(rect, RADIUS, fill, Stroke::new(1.0, p.line), egui::StrokeKind::Inside);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::new(13.0, semibold()), p.strong);
    let left = rect.center().x - (galley.size().x + 24.0) / 2.0;
    icon(ui.painter(), Icon::Plus, pos2(left + 8.0, rect.center().y), 16.0, p.accent);
    ui.painter().galley(pos2(left + 24.0, rect.center().y - galley.size().y / 2.0), galley, p.strong);
    focus_ring(ui, &response, rect);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

pub fn place(ui: &mut Ui, row: &Row) -> Response {
    let p = palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, row.active, row.text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let fill = match (row.active, response.hovered()) {
        (true, _) => p.select,
        (_, true) => p.hover,
        _ => Color32::TRANSPARENT,
    };
    ui.painter().rect_filled(rect, RADIUS, fill);
    let ink = if row.active { p.accent } else { p.muted };
    let at = pos2(rect.left() + row.indent + 14.0, rect.center().y);
    icon(ui.painter(), row.icon, at, 15.0, row.color.unwrap_or(ink));
    let mut text = rect;
    text.min.x += row.indent + 29.0;
    text.max.x -= 8.0;
    if let Some(environment) = row.environment {
        let (ink, fill) = tone(environment).colors(p);
        let galley = ui.painter().layout_no_wrap(environment.label(), FontId::new(11.0, semibold()), ink);
        let size = vec2(galley.size().x + 10.0, 18.0);
        let pill = Rect::from_center_size(pos2(text.right() - size.x / 2.0, rect.center().y), size);
        ui.painter().rect_filled(pill, egui::CornerRadius::same(4), fill);
        ui.painter().galley(pill.center() - galley.size() / 2.0, galley, ink);
        text.max.x = pill.left() - 6.0;
    }
    cell(ui, text, row.text.to_owned(), if row.active { p.strong } else { p.ink }, false);
    focus_ring(ui, &response, rect);
    response.on_hover_cursor(CursorIcon::PointingHand)
}

/// Speed of the last minute; both lines share one scale.
fn chart(ui: &mut Ui, speeds: &VecDeque<Speed>) {
    let p = palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 78.0), Sense::hover());
    let now = speeds.back().copied().unwrap_or_default();
    let texts = [
        (Icon::ArrowUp, p.accent, now.up, t!("app.sending")),
        (Icon::ArrowDown, p.info, now.down, t!("app.receiving")),
    ];
    let half = rect.width() / 2.0;
    for (i, (sign, color, value, _)) in texts.iter().enumerate() {
        let left = rect.left() + half * i as f32;
        icon(ui.painter(), *sign, pos2(left + 12.0, rect.top() + 11.0), 13.0, *color);
        let area = Rect::from_min_size(pos2(left + 23.0, rect.top()), vec2(half - 24.0, 22.0));
        cell_with(ui, area, format!("{}/s", size(*value as u64)), FontId::proportional(12.0), p.ink, false);
    }
    let plot = Rect::from_min_max(rect.min + vec2(5.0, 26.0), rect.max - vec2(5.0, 10.0));
    let top = speeds.iter().map(|s| s.up.max(s.down)).fold(1.0, f64::max);
    ui.painter().hline(plot.x_range(), plot.bottom(), Stroke::new(1.0, p.line));
    let step = plot.width() / (Speed::KEPT - 1) as f32;
    let start = Speed::KEPT - speeds.len();
    for (color, value) in [(p.info, (|s| s.down) as fn(&Speed) -> f64), (p.accent, |s| s.up)] {
        let points: Vec<Pos2> = speeds
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let height = (value(s) / top) as f32 * plot.height();
                pos2(plot.left() + (start + i) as f32 * step, plot.bottom() - height)
            })
            .collect();
        ui.painter().add(Shape::line(points, Stroke::new(1.5, color)));
    }
    let text = texts.map(|(_, _, value, name)| format!("{name}: {}/s", size(value as u64))).join("\n");
    response.on_hover_text(text);
}

/// Button that hides the side bar or brings it back.
pub fn toggle(ui: &mut Ui, on: bool) -> bool {
    let name = if on { t!("app.hide_sidebar") } else { t!("app.show_sidebar") };
    icon_button(ui, Icon::PanelLeft, 32.0, true, &name).clicked()
}
