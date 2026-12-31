//! Title bar, menus, edges and status bar of the window.

use std::sync::atomic::Ordering;

use egui::epaint::StrokeKind;
use egui::{
    self, Align, Color32, CornerRadius, CursorIcon, FontId, Id, Layout, PointerButton, Rect, ResizeDirection, RichText,
    Role, Sense, Stroke, TextureHandle, Ui, ViewportCommand, WidgetInfo, pos2, vec2,
};
use plikret_core::manner::TransferType;
use plikret_core::t;

use crate::View;
use crate::commands::Do;
use crate::engine::Engine;
use crate::icons::Icon;
use crate::theme::{bold, palette};
use crate::widgets::{RADIUS, Tone, badge, focus_ring, hint, icon, icon_button, menu_item};

pub const TITLE: f32 = 46.0;
const CONTROL: f32 = 44.0;
/// Width of the edge that resizes a window without a system frame.
const EDGE: f32 = 5.0;

/// Reads a bundled picture: its size and colours.
pub fn picture(bytes: &[u8]) -> Option<([u32; 2], Vec<u8>)> {
    let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png).ok()?.into_rgba8();
    Some((image.dimensions().into(), image.into_raw()))
}

pub fn logo(ctx: &egui::Context) -> Option<TextureHandle> {
    let (size, rgba) = picture(include_bytes!("../assets/logo-small.png"))?;
    let pixels = egui::ColorImage::from_rgba_unmultiplied(size.map(|s| s as usize), &rgba);
    Some(ctx.load_texture("logo", pixels, egui::TextureOptions::LINEAR))
}

/// Draws the title bar and returns the chosen command.
pub fn title_bar(ui: &mut Ui, logo: Option<&TextureHandle>, types: TransferType) -> Option<Do> {
    let p = palette(ui.ctx());
    let area = ui.max_rect();
    // Widgets added later lie above the area that moves the window.
    let handle = ui.interact(area, Id::unique("title-bar"), Sense::CLICK | Sense::DRAG);
    if handle.drag_started_by(PointerButton::Primary) {
        ui.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    if handle.double_clicked() {
        ui.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
    }

    let mut chosen = None;
    ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(12.0);
        if let Some(logo) = logo {
            ui.add(egui::Image::new((logo.id(), vec2(26.0, 26.0))));
            ui.add_space(8.0);
        }
        ui.add(egui::Label::new(RichText::new("Plikret").family(bold()).size(15.0).color(p.strong)).selectable(false));
        ui.add_space(14.0);
        chosen = menus(ui, types);

        // The search stays in the middle unless the menus need the space.
        let controls = CONTROL * 3.0 + 84.0;
        let (left, right) = (ui.cursor().left() + 16.0, area.right() - controls - 16.0);
        let width = (right - left).min(400.0);
        if width > 150.0 {
            let center = area.center().x.clamp(left + width / 2.0, right - width / 2.0);
            let rect = Rect::from_center_size(pos2(center, area.center().y), vec2(width, 31.0));
            if search_field(ui, rect) {
                chosen = Some(Do::Palette);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if control(ui, Icon::X, &t!("app.close"), true) {
                ui.send_viewport_cmd(ViewportCommand::Close);
            }
            let (sign, name) =
                if maximized { (Icon::Copy, t!("app.restore_window")) } else { (Icon::Square, t!("app.maximize")) };
            if control(ui, sign, &name, false) {
                ui.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            if control(ui, Icon::Minus, &t!("app.minimize"), false) {
                ui.send_viewport_cmd(ViewportCommand::Minimized(true));
            }
            ui.add_space(10.0);
            if icon_button(ui, Icon::Settings, 32.0, true, &t!("app.settings_view")).clicked() {
                chosen = Some(Do::Show(View::Settings));
            }
            let sun = if ui.visuals().dark_mode { Icon::Sun } else { Icon::Moon };
            if icon_button(ui, sun, 32.0, true, &t!("app.change_theme")).clicked() {
                chosen = Some(Do::Theme);
            }
        });
    });
    ui.painter().hline(area.x_range(), area.bottom() - 0.5, Stroke::new(1.0, p.line));
    chosen
}

/// Commands of the menus; `None` is a separator.
fn menus(ui: &mut Ui, types: TransferType) -> Option<Do> {
    let menus: [(String, &[Option<Do>]); 6] = [
        (
            t!("app.menu_file"),
            &[
                Some(Do::NewSite),
                Some(Do::NewProject),
                None,
                Some(Do::Import),
                Some(Do::Export),
                None,
                Some(Do::Show(View::Settings)),
                None,
                Some(Do::Restart),
                Some(Do::Quit),
            ],
        ),
        (
            t!("app.menu_edit"),
            &[
                Some(Do::SelectAll),
                Some(Do::Filter),
                Some(Do::EditPath),
                None,
                Some(Do::NewDir),
                Some(Do::Preview),
                Some(Do::Edit),
                Some(Do::Rename),
                Some(Do::Mode),
                Some(Do::Delete),
            ],
        ),
        (
            t!("app.menu_view"),
            &[
                Some(Do::Show(View::Files)),
                Some(Do::Show(View::Sites)),
                Some(Do::Show(View::Projects)),
                Some(Do::Show(View::Tasks)),
                Some(Do::Show(View::Consents)),
                Some(Do::Show(View::History)),
                None,
                Some(Do::Sidebar),
                Some(Do::Dock),
                Some(Do::Theme),
                None,
                Some(Do::NextTab),
                Some(Do::PreviousTab),
                Some(Do::CloseTab),
            ],
        ),
        (
            t!("app.menu_transfer"),
            &[
                Some(Do::Right),
                Some(Do::Left),
                None,
                Some(Do::Compare),
                Some(Do::Differences),
                Some(Do::Sync),
                None,
                Some(Do::Type(TransferType::Auto)),
                Some(Do::Type(TransferType::Ascii)),
                Some(Do::Type(TransferType::Binary)),
                None,
                Some(Do::Pause),
                Some(Do::Resume),
                Some(Do::Clear),
            ],
        ),
        (
            t!("app.menu_tools"),
            &[
                Some(Do::Palette),
                Some(Do::Bookmark),
                Some(Do::Swap),
                Some(Do::Link),
                None,
                Some(Do::Find),
                Some(Do::Sizes),
                Some(Do::Pack),
                Some(Do::Unpack),
                Some(Do::PublicLink),
                None,
                Some(Do::Shell),
                Some(Do::Tunnels),
                None,
                Some(Do::Lock),
            ],
        ),
        (t!("app.menu_help"), &[Some(Do::Keys), Some(Do::Update), Some(Do::About)]),
    ];
    let mut chosen = None;
    ui.scope(|ui| {
        let p = palette(ui.ctx());
        let w = &mut ui.visuals_mut().widgets;
        w.inactive.weak_bg_fill = Color32::TRANSPARENT;
        for state in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            state.bg_stroke = Stroke::NONE;
        }
        ui.spacing_mut().button_padding = vec2(9.0, 5.0);
        ui.spacing_mut().interact_size.y = 28.0;
        for (name, items) in menus {
            ui.menu_button(RichText::new(name).color(p.ink), |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for item in items {
                    match item {
                        Some(command) => {
                            let current = *command == Do::Type(types);
                            let sign = if current { Icon::Check } else { command.icon() };
                            if menu_item(ui, sign, &command.label(), command.keys()) {
                                chosen = Some(*command);
                            }
                        }
                        None => {
                            ui.add_space(3.0);
                            ui.separator();
                            ui.add_space(3.0);
                        }
                    }
                }
            });
        }
    });
    chosen
}

fn search_field(ui: &Ui, rect: Rect) -> bool {
    let p = palette(ui.ctx());
    let response = ui.interact(rect, Id::unique("open-search"), Sense::click());
    let name = t!("app.palette");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
    let line = if response.hovered() { p.faint } else { p.line };
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect(rect, RADIUS, p.field, Stroke::new(1.0, line), StrokeKind::Inside);
    icon(&painter, Icon::Search, pos2(rect.left() + 17.0, rect.center().y), 15.0, p.muted);
    let keys = painter.layout_no_wrap(Do::Palette.keys().into(), FontId::proportional(11.5), p.faint);
    let (keys_width, keys_at) = (keys.size().x, keys.size().y / 2.0);
    painter.galley(pos2(rect.right() - 11.0 - keys_width, rect.center().y - keys_at), keys, p.faint);
    let mut text = rect;
    text.min.x += 34.0;
    text.max.x -= keys_width + 20.0;
    crate::widgets::cell(ui, text, name, p.muted, false);
    focus_ring(ui, &response, rect);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

fn control(ui: &mut Ui, sign: Icon, name: &str, closes: bool) -> bool {
    let p = palette(ui.ctx());
    let (rect, response) = ui.allocate_exact_size(vec2(CONTROL, TITLE - 1.0), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let (fill, ink) = match (response.hovered(), closes) {
        (true, true) => (Color32::from_rgb(196, 43, 28), Color32::WHITE),
        (true, false) => (p.hover, p.strong),
        _ => (Color32::TRANSPARENT, p.muted),
    };
    ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    icon(ui.painter(), sign, rect.center(), if sign == Icon::X { 17.0 } else { 13.0 }, ink);
    focus_ring(ui, &response, rect);
    response.clicked()
}

/// Lets the user resize the window by its edges.
pub fn edges(ctx: &egui::Context) {
    use ResizeDirection::{East, North, NorthEast, NorthWest, South, SouthEast, SouthWest, West};
    let (fixed, pointer, pressed) = ctx.input(|i| {
        let v = i.viewport();
        let fixed = v.maximized.unwrap_or(false) || v.fullscreen.unwrap_or(false);
        (fixed, i.pointer.hover_pos(), i.pointer.button_pressed(PointerButton::Primary))
    });
    let (Some(at), false) = (pointer, fixed) else { return };
    let r = ctx.content_rect();
    // Corners are easier to catch than the thin edges.
    let near = |distance: f32, reach: f32| distance < reach;
    let corner = EDGE * 2.5;
    let (n, s) = (at.y - r.top(), r.bottom() - at.y);
    let (w, e) = (at.x - r.left(), r.right() - at.x);
    let direction = match () {
        () if near(n, corner) && near(w, corner) && (near(n, EDGE) || near(w, EDGE)) => NorthWest,
        () if near(n, corner) && near(e, corner) && (near(n, EDGE) || near(e, EDGE)) => NorthEast,
        () if near(s, corner) && near(w, corner) => SouthWest,
        () if near(s, corner) && near(e, corner) => SouthEast,
        () if near(n, EDGE) => North,
        () if near(s, EDGE) => South,
        () if near(w, EDGE) => West,
        () if near(e, EDGE) => East,
        () => return,
    };
    ctx.set_cursor_icon(match direction {
        North | South => CursorIcon::ResizeVertical,
        East | West => CursorIcon::ResizeHorizontal,
        NorthWest | SouthEast => CursorIcon::ResizeNwSe,
        NorthEast | SouthWest => CursorIcon::ResizeNeSw,
    });
    if pressed {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

pub fn status_bar(ui: &mut Ui, engine: &Engine, transfers: &str, waiting: usize, update: Option<&str>) -> Option<Do> {
    let mut chosen = None;
    ui.spacing_mut().interact_size.y = 20.0;
    ui.horizontal_centered(|ui| {
        hint(ui, transfers);
        if engine.vault().is_locked() {
            badge(ui, &t!("error.vault_locked"), Tone::Warn);
        }
        let p = palette(ui.ctx());
        let mut link = |text: String, color, command| {
            let label = egui::Label::new(RichText::new(text).size(12.0).color(color)).sense(Sense::click());
            if ui.add(label).on_hover_cursor(CursorIcon::PointingHand).clicked() {
                chosen = Some(command);
            }
        };
        if waiting > 0 {
            link(t!("app.consents_waiting", count = waiting), p.warn, Do::Show(View::Consents));
        }
        if let Some(version) = update {
            link(t!("app.update_found", version), p.accent, Do::Show(View::Settings));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            for operation in engine.operations().iter().take(3) {
                if icon_button(ui, Icon::X, 20.0, true, &t!("app.cancel")).clicked() {
                    operation.cancel.cancel();
                }
                let entries = operation.entries.load(Ordering::Relaxed);
                let [done, total] = [0, 1].map(|i: usize| operation.bytes[i].load(Ordering::Relaxed));
                let detail = match (done.min(total) * 100).checked_div(total) {
                    Some(percent) => format!(" ({percent}%)"),
                    None if entries > 0 => format!(" ({entries})"),
                    None => String::new(),
                };
                let text = format!("{}{detail}", operation.label);
                ui.add(egui::Label::new(RichText::new(text).size(12.0)).truncate());
                ui.add(egui::Spinner::new().size(12.0));
            }
        });
    });
    chosen
}
