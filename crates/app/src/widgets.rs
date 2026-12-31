//! Controls of the window, drawn with egui primitives.

use chrono::{DateTime, Local, Utc};
use egui::epaint::StrokeKind;
use egui::{
    self, Color32, CornerRadius, FontId, Frame, Margin, Pos2, Rect, Response, RichText, Role, Sense, Shape, Stroke,
    TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use plikret_core::i18n::{self, Language};

use crate::icons::Icon;
use crate::theme::{Palette, bold, palette, semibold};

pub const RADIUS: CornerRadius = CornerRadius::same(6);
/// Height of ordinary buttons.
const BUTTON: f32 = 32.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Secondary,
    Ghost,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Ok,
    Info,
    Warn,
    Danger,
    Quiet,
}

impl Tone {
    pub fn colors(self, p: &Palette) -> (Color32, Color32) {
        match self {
            Self::Ok => (p.accent, p.accent_bg),
            Self::Info => (p.info, p.info_bg),
            Self::Warn => (p.warn, p.warn_bg),
            Self::Danger => (p.danger, p.danger_bg),
            Self::Quiet => (p.muted, p.raised),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Ok => Icon::CircleCheck,
            Self::Info | Self::Quiet => Icon::Info,
            Self::Warn | Self::Danger => Icon::TriangleAlert,
        }
    }
}

/// Date and time in the order used by the language of the window.
pub fn local_time(time: DateTime<Utc>) -> String {
    let format = if i18n::current() == Language::Pl { "%d.%m.%Y %H:%M" } else { "%Y-%m-%d %H:%M" };
    time.with_timezone(&Local).format(format).to_string()
}

/// Draws an icon with the given side around `center`.
pub fn icon(painter: &egui::Painter, icon: Icon, center: Pos2, side: f32, color: Color32) {
    let stroke = Stroke::new((side * 0.075).max(1.2), color);
    let corner = center - vec2(side, side) / 2.0;
    for line in icon.lines() {
        let points: Vec<Pos2> =
            line.iter().map(|&(x, y)| corner + vec2(f32::from(x), f32::from(y)) * (side / 240.0)).collect();
        match points.as_slice() {
            [a, b] if a.distance(*b) < 0.2 => {
                painter.circle_filled(*a, stroke.width * 0.7, color);
            }
            [first, middle @ .., last] if first == last && !middle.is_empty() => {
                painter.add(Shape::closed_line(points[..points.len() - 1].to_vec(), stroke));
            }
            _ => {
                painter.add(Shape::line(points, stroke));
            }
        }
    }
}

/// Outline shown only for an element chosen with the keyboard.
pub fn focus_ring(ui: &Ui, response: &Response, rect: Rect) {
    if response.has_focus() {
        let stroke = Stroke::new(1.5, palette(ui.ctx()).accent);
        ui.painter().rect_stroke(rect, RADIUS, stroke, StrokeKind::Inside);
    }
}

pub fn button(ui: &mut Ui, text: &str, kind: Kind) -> Response {
    draw_button(ui, true, None, text, kind, BUTTON)
}

pub fn button_if(ui: &mut Ui, enabled: bool, text: &str, kind: Kind) -> Response {
    draw_button(ui, enabled, None, text, kind, BUTTON)
}

/// Button with an icon in its own colour before the text.
pub fn icon_text(
    ui: &mut Ui,
    enabled: bool,
    icon: (Icon, Option<Color32>),
    text: &str,
    kind: Kind,
    height: f32,
) -> Response {
    draw_button(ui, enabled, Some(icon), text, kind, height)
}

fn draw_button(
    ui: &mut Ui,
    enabled: bool,
    sign: Option<(Icon, Option<Color32>)>,
    text: &str,
    kind: Kind,
    height: f32,
) -> Response {
    let enabled = enabled && ui.is_enabled();
    let p = palette(ui.ctx());
    let size = if height < 28.0 { 12.0 } else { 13.0 };
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::new(size, semibold()), Color32::PLACEHOLDER);
    let before = if sign.is_some() { 24.0 } else { 0.0 };
    let padding = if kind == Kind::Ghost { 20.0 } else { 26.0 };
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + before + padding, height), sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();
    let painter = ui.painter();
    let line = Stroke::new(1.0, p.line);
    let ink = match kind {
        Kind::Primary if enabled => {
            let fill = if pressed {
                p.accent.lerp_to_gamma(Color32::BLACK, 0.12)
            } else if hovered {
                p.accent.lerp_to_gamma(Color32::WHITE, 0.14)
            } else {
                p.accent
            };
            painter.rect_filled(rect, RADIUS, fill);
            p.accent_ink
        }
        Kind::Primary | Kind::Secondary => {
            painter.rect(rect, RADIUS, if hovered { p.hover } else { p.raised }, line, StrokeKind::Inside);
            if hovered { p.strong } else { p.ink }
        }
        Kind::Ghost => {
            if hovered {
                painter.rect_filled(rect, RADIUS, p.hover);
            }
            if hovered { p.strong } else { p.ink }
        }
        Kind::Danger => {
            let line = Stroke::new(1.0, if hovered { p.danger } else { p.danger_bg });
            painter.rect(rect, RADIUS, p.danger_bg, line, StrokeKind::Inside);
            p.danger
        }
    };
    let dim = |c: Color32| if enabled { c } else { c.gamma_multiply(0.45) };
    let mut left = rect.left() + padding / 2.0;
    if let Some((sign, color)) = sign {
        icon(painter, sign, pos2(left + 8.0, rect.center().y), 16.0, dim(color.unwrap_or(ink)));
        left += before;
    }
    painter.galley(pos2(left, rect.center().y - galley.size().y / 2.0), galley, dim(ink));
    focus_ring(ui, &response, rect);
    if enabled { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
}

/// Square button with an icon and a description.
pub fn icon_button(ui: &mut Ui, sign: Icon, side: f32, enabled: bool, name: &str) -> Response {
    toggle_icon(ui, sign, side, enabled, false, name)
}

/// Square button that stays highlighted while its function is on.
pub fn toggle_icon(ui: &mut Ui, sign: Icon, side: f32, enabled: bool, on: bool, name: &str) -> Response {
    let p = palette(ui.ctx());
    let enabled = enabled && ui.is_enabled();
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(vec2(side, side), sense);
    response.widget_info(|| {
        if on {
            WidgetInfo::selected(Role::Button, enabled, on, name)
        } else {
            WidgetInfo::labeled(Role::Button, enabled, name)
        }
    });
    let hovered = enabled && response.hovered();
    if on || hovered {
        ui.painter().rect_filled(rect, RADIUS, if on { p.accent_bg } else { p.hover });
    }
    let ink = if on {
        p.accent
    } else if hovered {
        p.strong
    } else {
        p.muted
    };
    let ink = if enabled { ink } else { ink.gamma_multiply(0.4) };
    icon(ui.painter(), sign, rect.center(), (side * 0.52).clamp(13.0, 17.0), ink);
    focus_ring(ui, &response, rect);
    response.on_hover_text(name)
}

/// Row of a menu with an icon and an optional shortcut.
pub fn menu_item(ui: &mut Ui, sign: Icon, text: &str, keys: &str) -> bool {
    let p = palette(ui.ctx());
    let measure = |text: &str, size: f32| {
        ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(size), Color32::PLACEHOLDER)
    };
    let (label, shortcut) = (measure(text, 13.0), measure(keys, 11.5));
    let width = (label.size().x + shortcut.size().x + 66.0).max(ui.available_width()).max(210.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, 31.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::MenuItem, true, text));
    let active = response.hovered() || response.has_focus();
    if active {
        ui.painter().rect_filled(rect, RADIUS, p.hover);
    }
    let y = rect.center().y;
    icon(ui.painter(), sign, pos2(rect.left() + 17.0, y), 15.0, p.muted);
    let ink = if active { p.strong } else { p.ink };
    ui.painter().galley(pos2(rect.left() + 34.0, y - label.size().y / 2.0), label, ink);
    let x = rect.right() - 10.0 - shortcut.size().x;
    ui.painter().galley(pos2(x, y - shortcut.size().y / 2.0), shortcut, p.faint);
    let clicked = response.clicked();
    if clicked {
        ui.close();
    }
    clicked
}

/// Thin vertical line between groups of buttons.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(13.0, 20.0), Sense::hover());
    ui.painter().vline(rect.center().x, rect.y_range(), Stroke::new(1.0, palette(ui.ctx()).line));
}

/// Switch with a description that is also clickable.
pub fn switch(ui: &mut Ui, on: &mut bool, text: &str) -> Response {
    let p = palette(ui.ctx());
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::proportional(13.0), p.ink);
    let (rect, mut response) = ui.allocate_exact_size(vec2(44.0 + galley.size().x, 26.0), Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, *on, text));
    let t = ui.ctx().animate_bool_responsive(response.id, *on);
    let track = Rect::from_center_size(pos2(rect.left() + 17.0, rect.center().y), vec2(34.0, 18.0));
    let painter = ui.painter();
    painter.rect_filled(track, CornerRadius::same(9), p.faint.lerp_to_gamma(p.accent, t));
    painter.circle_filled(pos2(track.left() + 9.0 + 16.0 * t, track.center().y), 6.5, p.surface);
    painter.galley(pos2(rect.left() + 44.0, rect.center().y - galley.size().y / 2.0), galley, p.ink);
    focus_ring(ui, &response, rect.expand(2.0));
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

pub fn card<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let p = palette(ui.ctx());
    Frame::new()
        .fill(p.sub)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 10.0;
            ui.set_width(ui.available_width());
            contents(ui)
        })
        .inner
}

pub fn title(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).family(bold()).size(15.5).color(palette(ui.ctx()).strong));
}

pub fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(palette(ui.ctx()).muted));
}

pub fn input(value: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(value).margin(Margin::symmetric(10, 7))
}

/// Gives a screen reader the name of a field that has no label next to it.
pub fn named(field: Response, name: &str) -> Response {
    field.widget_info(|| WidgetInfo::labeled(Role::TextInput, true, name));
    field
}

/// Text field with a label above it.
pub fn field(ui: &mut Ui, label: &str, value: &mut String, password: bool) -> Response {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let name = caption(ui, label);
        ui.add(input(value).password(password).desired_width(f32::INFINITY)).labelled_by(name.id)
    })
    .inner
}

pub fn caption(ui: &mut Ui, text: &str) -> Response {
    let p = palette(ui.ctx());
    ui.label(RichText::new(text).family(semibold()).size(12.5).color(p.muted))
}

/// Arrow of a closed list.
pub fn arrow(ui: &Ui, rect: Rect, _: &egui::style::WidgetVisuals, _: bool) {
    icon(ui.painter(), Icon::ChevronDown, rect.center(), 14.0, palette(ui.ctx()).muted);
}

/// List of choices with a label above it.
pub fn choice<T: Clone + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, items: &[(T, String)]) -> bool {
    let mut changed = false;
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        let name = caption(ui, label);
        let current = items.iter().find(|(v, _)| v == value).map(|(_, text)| text.clone()).unwrap_or_default();
        let list = egui::ComboBox::from_id_salt(label).width(ui.available_width()).selected_text(current).icon(arrow);
        let shown = list.show_ui(ui, |ui| {
            for (item, text) in items {
                changed |= ui.selectable_value(value, item.clone(), text).changed();
            }
        });
        shown.response.labelled_by(name.id);
    });
    changed
}

/// Short label, for example the environment of a server.
pub fn badge(ui: &mut Ui, text: &str, tone: Tone) -> Response {
    let (ink, fill) = tone.colors(palette(ui.ctx()));
    let galley = ui.painter().layout_no_wrap(text.to_owned(), FontId::new(11.0, semibold()), ink);
    let (rect, response) = ui.allocate_exact_size(vec2(galley.size().x + 12.0, 19.0), Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
    response
}

pub fn notice(ui: &mut Ui, text: &str, tone: Tone) {
    let (ink, fill) = tone.colors(palette(ui.ctx()));
    let frame = Frame::new().fill(fill).corner_radius(CornerRadius::same(7)).inner_margin(Margin::symmetric(12, 9));
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_top(|ui| {
            let (rect, _) = ui.allocate_exact_size(vec2(16.0, 17.0), Sense::hover());
            icon(ui.painter(), tone.icon(), rect.center(), 15.0, ink);
            ui.add(egui::Label::new(RichText::new(text).color(ink)).wrap());
        });
    });
}

pub fn progress(ui: &Ui, rect: Rect, fraction: f32, color: Color32) {
    let radius = CornerRadius::same(2);
    ui.painter().rect_filled(rect, radius, palette(ui.ctx()).line);
    let width = rect.width() * fraction.clamp(0.0, 1.0);
    if width > 1.0 {
        ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(width, rect.height())), radius, color);
    }
}

/// Paints text that is cut with an ellipsis when it does not fit.
pub fn cell(ui: &Ui, rect: Rect, text: String, color: Color32, right: bool) {
    cell_with(ui, rect, text, FontId::proportional(13.0), color, right);
}

pub fn cell_with(ui: &Ui, rect: Rect, text: String, font: FontId, color: Color32, right: bool) {
    let mut job = egui::text::LayoutJob::simple_singleline(text, font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let galley = ui.painter().layout_job(job);
    let x = if right { rect.right() - galley.size().x } else { rect.left() };
    ui.painter().galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, color);
}
