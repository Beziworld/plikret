//! Terminal sessions with SSH servers.

use std::num::NonZeroU16;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use egui::text::{LayoutJob, TextFormat};
use egui::{
    self, Align, Color32, CornerRadius, CursorIcon, EventFilter, FontFamily, FontId, Id, Key, Layout, Modifiers, Pos2,
    Rect, Role, ScrollArea, Sense, Stroke, Ui, ViewportCommand, WidgetInfo, pos2, vec2,
};
use plikret_core::model::{Environment, Location, Profile, Protocol};
use plikret_core::t;
use plikret_net::shell::{self, Input, Shell};
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;
use vt100::{Callbacks, Color, Parser, Screen};

use crate::Action;
use crate::dialogs::{Confirmed, Dialog};
use crate::engine::{Command, Engine};
use crate::files::tone;
use crate::icons::Icon;
use crate::theme::{palette, semibold};
use crate::tools::{self, Tool};
use crate::widgets::{Kind, badge, button, focus_ring, hint, icon_button, menu_item};

/// Rows kept above the visible part.
const HISTORY: usize = 1000;
const STRIP: f32 = 34.0;
const FONT: f32 = 13.0;
/// Size used until the view is drawn for the first time.
pub const SIZE: shell::Size = (100, 24);
/// Silence after which the shell is assumed to wait for a command.
const READY: Duration = Duration::from_millis(400);
/// The picture changes at most this often while text is coming.
const PACE: Duration = Duration::from_millis(16);

/// Answers the questions that programs ask the terminal.
struct Answers(Vec<u8>);

impl Callbacks for Answers {
    fn unhandled_csi(&mut self, screen: &mut Screen, i1: Option<u8>, _: Option<u8>, params: &[&[u16]], c: char) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c, first) {
            (None, 'n', 5) => self.0.extend_from_slice(b"\x1b[0n"),
            (None, 'n', 6) => {
                let (row, column) = screen.cursor_position();
                self.0.extend_from_slice(format!("\x1b[{};{}R", row + 1, column + 1).as_bytes());
            }
            // A terminal of the VT220 family with colours.
            (None, 'c', 0) => self.0.extend_from_slice(b"\x1b[?62;22c"),
            _ => {}
        }
    }
}

struct State {
    parser: Parser<Answers>,
    ended: bool,
    /// Grows with every change of the contents.
    version: u64,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Column and row of a visible cell.
type Cell = (u16, u16);

struct Terminal {
    id: Uuid,
    profile: Uuid,
    name: String,
    environment: Environment,
    state: Arc<Mutex<State>>,
    input: UnboundedSender<Input>,
    size: shell::Size,
    /// Selected cells and the version of the contents they belong to.
    selected: Option<(Cell, Cell, u64)>,
    /// Part of a row left after turning the wheel.
    scrolled: f32,
}

#[derive(Default)]
pub struct Terminals {
    list: Vec<Terminal>,
    current: usize,
    /// The next frame gives the keyboard to the terminal.
    wants_focus: bool,
}

fn number(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap_or(NonZeroU16::MIN)
}

/// Whether a server can have a terminal at all.
pub fn is_possible(profile: &Profile) -> bool {
    profile.protocol == Protocol::Sftp
}

impl Terminals {
    fn id() -> Id {
        Id::unique("terminal")
    }

    pub fn count(&self) -> usize {
        self.list.len()
    }

    /// Whether any session still runs on a server.
    pub fn is_working(&self) -> bool {
        self.list.iter().any(|t| !lock(&t.state).ended)
    }

    pub fn has_focus(&self, ctx: &egui::Context) -> bool {
        ctx.memory(|m| m.has_focus(Self::id()))
    }

    /// Shows the running session of a server.
    pub fn find(&mut self, profile: Uuid) -> bool {
        let found = self.list.iter().rposition(|t| t.profile == profile && !lock(&t.state).ended);
        self.current = found.unwrap_or(self.current);
        self.wants_focus |= found.is_some();
        found.is_some()
    }

    /// Takes over an opened session and enters the given directory.
    pub fn add(&mut self, engine: &Engine, profile: &Profile, path: &str, session: Shell) {
        let Shell { input, mut output } = session;
        let parser = Parser::new_with_callbacks(number(SIZE.1), number(SIZE.0), HISTORY, Answers(Vec::new()));
        let state = Arc::new(Mutex::new(State { parser, ended: false, version: 0 }));
        let (shared, ctx, answers) = (state.clone(), engine.context(), input.downgrade());
        let mut first = shell::enter(path);
        engine.spawn(async move {
            let mut started = false;
            loop {
                let data = if started && first.is_some() {
                    match tokio::time::timeout(READY, output.recv()).await {
                        Ok(data) => data,
                        Err(_) => {
                            if let (Some(command), Some(input)) = (first.take(), answers.upgrade()) {
                                let _ = input.send(Input::Data(command.into()));
                            }
                            continue;
                        }
                    }
                } else {
                    output.recv().await
                };
                let mut state = lock(&shared);
                state.version += 1;
                let Some(data) = data else {
                    state.ended = true;
                    break;
                };
                started = true;
                state.parser.process(&data);
                let answer = std::mem::take(&mut state.parser.callbacks_mut().0);
                drop(state);
                if let (false, Some(input)) = (answer.is_empty(), answers.upgrade()) {
                    let _ = input.send(Input::Data(answer.into()));
                }
                ctx.request_repaint_after(PACE);
            }
            ctx.request_repaint();
        });
        self.list.push(Terminal {
            id: Uuid::new_v4(),
            profile: profile.id,
            name: profile.name.clone(),
            environment: profile.environment,
            state,
            input,
            size: SIZE,
            selected: None,
            scrolled: 0.0,
        });
        self.current = self.list.len() - 1;
        self.wants_focus = true;
    }

    /// Types into the shown terminal, for the pictures.
    #[cfg(feature = "screenshots")]
    pub fn type_text(&self, text: &str) {
        if let Some(terminal) = self.list.get(self.current) {
            terminal.send(text);
        }
    }

    /// Gives the keyboard to the shown terminal.
    pub fn focus(&mut self) {
        self.wants_focus = true;
    }

    fn close(&mut self, index: usize) {
        self.list.remove(index);
        if self.current > index || self.current == self.list.len() {
            self.current = self.current.saturating_sub(1);
        }
    }

    /// Sends text accepted by the user.
    pub fn paste(&mut self, id: Uuid, text: &str) {
        if let Some(terminal) = self.list.iter().find(|t| t.id == id) {
            terminal.paste(text);
            self.wants_focus = true;
        }
    }

    /// `offer` is the server and the directory for a new session.
    pub fn show(&mut self, ui: &mut Ui, offer: Option<(&Profile, &Location)>, free: bool, actions: &mut Vec<Action>) {
        if self.list.is_empty() {
            empty(ui, offer, actions);
            return;
        }
        self.strip(ui, offer, actions);
        // The last session may have just been closed.
        let Some(terminal) = self.list.get_mut(self.current) else { return };
        terminal.show(ui, std::mem::take(&mut self.wants_focus), free, actions);
    }

    fn strip(&mut self, ui: &mut Ui, offer: Option<(&Profile, &Location)>, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let bar = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), STRIP));
        ui.allocate_rect(bar, Sense::hover());
        ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, Stroke::new(1.0, p.soft));
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(Layout::right_to_left(Align::Center)));
        let ui = &mut inner;
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.add_space(6.0);
        let name = offer.map_or_else(|| t!("app.shell_choose"), |(p, _)| t!("app.shell_open", name = p.name));
        if icon_button(ui, Icon::Plus, 26.0, offer.is_some(), &name).clicked()
            && let Some((_, place)) = offer
        {
            actions.push(Action::Send(Command::Shell { place: place.clone() }));
        }
        let current = self.list.get(self.current).filter(|t| !lock(&t.state).ended).map(|t| t.id);
        if icon_button(ui, Icon::FileCode, 26.0, current.is_some(), &t!("tools.snippets")).clicked()
            && let Some(terminal) = current
        {
            actions.push(tools::ask(Tool::Snippets { terminal, name: String::new(), command: String::new() }));
        }
        let mut closed = None;
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            ui.add_space(6.0);
            ScrollArea::horizontal().id_salt("sessions").show(ui, |ui| {
                for (index, terminal) in self.list.iter().enumerate() {
                    let active = index == self.current;
                    let ended = lock(&terminal.state).ended;
                    let ink = if active { p.strong } else { p.muted };
                    let text = if ended { t!("app.shell_ended", name = terminal.name) } else { terminal.name.clone() };
                    let galley = ui.painter().layout_no_wrap(text.clone(), FontId::new(12.5, semibold()), ink);
                    let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(16.0, 10.0), Sense::click());
                    response.widget_info(|| WidgetInfo::selected(Role::Button, true, active, &text));
                    if active || response.hovered() {
                        let fill = if active { p.raised } else { p.hover };
                        ui.painter().rect_filled(rect, CornerRadius::same(6), fill);
                    }
                    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, ink);
                    focus_ring(ui, &response, rect);
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        self.current = index;
                        self.wants_focus = true;
                    }
                    badge(ui, &terminal.environment.label(), tone(terminal.environment));
                    if icon_button(ui, Icon::X, 22.0, true, &t!("app.shell_close")).clicked() {
                        closed = Some(index);
                    }
                    ui.add_space(6.0);
                }
            });
        });
        if let Some(index) = closed {
            self.close(index);
        }
    }
}

fn empty(ui: &mut Ui, offer: Option<(&Profile, &Location)>, actions: &mut Vec<Action>) {
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() / 2.0 - 30.0).max(8.0));
        let Some((profile, place)) = offer else {
            hint(ui, &t!("app.shell_choose"));
            return;
        };
        if button(ui, &t!("app.shell_open", name = profile.name), Kind::Secondary).clicked() {
            actions.push(Action::Send(Command::Shell { place: place.clone() }));
        }
        ui.add_space(8.0);
        hint(ui, &t!("app.shell_hint"));
    });
}

impl Terminal {
    fn send(&self, data: impl Into<Vec<u8>>) {
        let _ = self.input.send(Input::Data(data.into().into()));
    }

    fn paste(&self, text: &str) {
        let bracketed = lock(&self.state).parser.screen().bracketed_paste();
        self.send(pasted(text, bracketed));
    }

    /// Text between two cells, in the order of reading.
    fn copied(&self, screen: &Screen) -> Option<String> {
        let (a, b, _) = self.selected?;
        let (start, end) = if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) };
        let text = screen.contents_between(start.1, start.0, end.1, end.0 + 1);
        (!text.is_empty()).then_some(text)
    }

    fn show(&mut self, ui: &mut Ui, wants_focus: bool, free: bool, actions: &mut Vec<Action>) {
        let p = palette(ui.ctx());
        let area = ui.available_rect_before_wrap();
        let response = ui.interact(area, Terminals::id(), Sense::click_and_drag());
        response.widget_info(|| WidgetInfo::labeled(Role::Terminal, true, t!("app.shell")));
        ui.painter().rect_filled(area, CornerRadius { sw: 8, se: 8, ..CornerRadius::ZERO }, p.field);
        if free && (wants_focus || response.clicked() || response.drag_started()) {
            response.request_focus();
        } else if !free {
            ui.memory_mut(|m| m.surrender_focus(Terminals::id()));
        }

        // Whole pixels keep the rows sharp and at equal distances.
        let font = FontId::new(FONT, FontFamily::Monospace);
        let scale = ui.pixels_per_point();
        let (width, height) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.row_height(&font)));
        let height = (height * scale).ceil() / scale;
        let inner = area.shrink2(vec2(10.0, 6.0));
        let count = |space: f32, one: f32| (space / one).floor().clamp(2.0, 1000.0) as u16;
        let size = (count(inner.width(), width), count(inner.height(), height));
        let state = self.state.clone();
        let mut state = lock(&state);
        // Changing the size at every step of a drag would make programs draw again each time.
        if size != self.size && !ui.input(|i| i.pointer.any_down()) {
            self.size = size;
            state.parser.set_size(number(size.1), number(size.0));
            state.version += 1;
            let _ = self.input.send(Input::Resize(size));
        }
        if self.selected.is_some_and(|(.., version)| version != state.version) {
            self.selected = None;
        }

        let focused = response.has_focus() && ui.input(|i| i.focused);
        if response.has_focus() {
            let filter = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            ui.memory_mut(|m| m.set_focus_lock_filter(Terminals::id(), filter));
            self.keys(ui, &mut state, actions);
        }
        self.wheel(ui, &response, &mut state, height);
        let cell = |at: Pos2| -> Cell {
            let place = |distance: f32, one: f32, count: u16| ((distance / one).max(0.0) as u16).min(count - 1);
            (place(at.x - inner.left(), width, self.size.0), place(at.y - inner.top(), height, self.size.1))
        };
        if let Some(at) = response.interact_pointer_pos() {
            if response.drag_started_by(egui::PointerButton::Primary) {
                let start = cell(ui.input(|i| i.pointer.press_origin()).unwrap_or(at));
                self.selected = Some((start, cell(at), state.version));
            } else if let (true, Some((start, ..))) = (response.dragged_by(egui::PointerButton::Primary), self.selected)
            {
                self.selected = Some((start, cell(at), state.version));
            } else if response.clicked() {
                self.selected = None;
            }
        }
        self.menu(&response, state.parser.screen(), actions);
        let grid = Grid { origin: inner.min, width, height, font };
        self.draw(ui, state.parser.screen(), &grid, focused && !state.ended);
        response.on_hover_cursor(CursorIcon::Text);
    }

    fn menu(&mut self, response: &egui::Response, screen: &Screen, actions: &mut Vec<Action>) {
        let copied = self.copied(screen);
        response.context_menu(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(text) = copied
                && menu_item(ui, Icon::Copy, &t!("app.copy"), "Ctrl+Shift+C")
            {
                ui.ctx().copy_text(text);
                self.selected = None;
            }
            if menu_item(ui, Icon::ArrowDown, &t!("app.paste"), "Ctrl+V") {
                actions.push(Action::FocusTerminal);
                ui.ctx().send_viewport_cmd(ViewportCommand::RequestPaste);
            }
        });
    }

    fn wheel(&mut self, ui: &Ui, response: &egui::Response, state: &mut State, height: f32) {
        if !response.hovered() {
            return;
        }
        self.scrolled += ui.input(|i| i.smooth_scroll_delta().y) / height;
        let rows = self.scrolled.trunc();
        self.scrolled -= rows;
        if rows == 0.0 {
            return;
        }
        let screen = state.parser.screen_mut();
        if screen.alternate_screen() {
            // Full-screen programs keep no history, so the wheel moves inside them.
            let key = if rows > 0.0 { Key::ArrowUp } else { Key::ArrowDown };
            let one = encode(key, Modifiers::NONE, screen.application_cursor()).unwrap_or_default();
            self.send(one.repeat(rows.abs() as usize));
        } else {
            screen.set_scrollback(screen.scrollback().saturating_add_signed(rows as isize));
            self.selected = None;
        }
    }

    fn keys(&mut self, ui: &Ui, state: &mut State, actions: &mut Vec<Action>) {
        let events = ui.input(|i| i.events.clone());
        let mut out = Vec::new();
        for event in events {
            match event {
                egui::Event::Text(text) if !ui.input(|i| i.modifiers.alt) => out.extend_from_slice(text.as_bytes()),
                egui::Event::Ime(egui::ImeEvent::Commit(text)) => out.extend_from_slice(text.as_bytes()),
                egui::Event::Copy => match self.copied(state.parser.screen()) {
                    Some(text) => {
                        ui.ctx().copy_text(text);
                        self.selected = None;
                    }
                    None => out.push(0x03),
                },
                egui::Event::Cut => out.push(0x18),
                egui::Event::Paste(text) => {
                    let bracketed = state.parser.screen().bracketed_paste();
                    let lines = text.trim_end().lines().count();
                    // Without the marks of a paste the shell runs every line at once.
                    if !bracketed && text.contains(['\n', '\r']) {
                        let question = t!("app.shell_paste", count = lines, name = self.name);
                        let change = Confirmed::Paste(self.id, text);
                        actions.push(Action::ask(Dialog::confirm(question, None, change)));
                    } else {
                        out.extend_from_slice(pasted(&text, bracketed).as_bytes());
                    }
                }
                egui::Event::Key { key: Key::C, pressed: true, modifiers, .. } if modifiers.ctrl && modifiers.shift => {
                    if let Some(text) = self.copied(state.parser.screen()) {
                        ui.ctx().copy_text(text);
                        self.selected = None;
                    }
                }
                egui::Event::Key { key: key @ (Key::PageUp | Key::PageDown), pressed: true, modifiers, .. }
                    if modifiers.shift && !state.parser.screen().alternate_screen() =>
                {
                    let page = isize::from(self.size.1 as i16 - 1);
                    let screen = state.parser.screen_mut();
                    let rows = if key == Key::PageUp { page } else { -page };
                    screen.set_scrollback(screen.scrollback().saturating_add_signed(rows));
                    self.selected = None;
                }
                egui::Event::Key { key, pressed: true, modifiers, .. } => {
                    if let Some(code) = encode(key, modifiers, state.parser.screen().application_cursor()) {
                        out.extend_from_slice(code.as_bytes());
                    }
                }
                _ => {}
            }
        }
        if !out.is_empty() {
            // Typing always leads back to the newest rows.
            state.parser.screen_mut().set_scrollback(0);
            self.send(out);
        }
    }

    fn draw(&self, ui: &Ui, screen: &Screen, grid: &Grid, focused: bool) {
        let p = palette(ui.ctx());
        let colors = Colors { dark: ui.visuals().dark_mode, ink: p.ink, back: p.field };
        let painter = ui.painter();
        let (columns, rows) = self.size;
        let chosen = self.selected.map(|(a, b, _)| {
            let (a, b) = ((a.1, a.0), (b.1, b.0));
            (a.min(b), a.max(b))
        });
        for row in 0..rows {
            let mut run = Run::default();
            for column in 0..columns {
                let Some(cell) = screen.cell(row, column) else { break };
                if cell.is_wide_continuation() {
                    continue;
                }
                let (mut ink, mut back) =
                    (colors.find(cell.fgcolor(), cell.bold(), true), colors.find(cell.bgcolor(), false, false));
                if cell.inverse() {
                    (ink, back) = (back, ink);
                }
                if cell.dim() {
                    ink = ink.lerp_to_gamma(back, 0.4);
                }
                if chosen.is_some_and(|(a, b)| (a..=b).contains(&(row, column))) {
                    (ink, back) = (p.strong, p.select);
                }
                let style = (ink, back, cell.underline(), cell.italic());
                // Signs from other fonts have other widths, so each gets its own place.
                let simple = cell.contents().is_ascii();
                if !simple || run.style != Some(style) {
                    run.paint(painter, grid, row, colors.back);
                    run = Run { style: Some(style), column, cells: 0, text: String::new() };
                }
                run.text.push_str(if cell.has_contents() { cell.contents() } else { " " });
                run.cells += if cell.is_wide() { 2 } else { 1 };
                if !simple {
                    run.paint(painter, grid, row, colors.back);
                    run = Run::default();
                }
            }
            run.paint(painter, grid, row, colors.back);
        }
        if !screen.hide_cursor() && screen.scrollback() == 0 {
            let (row, column) = screen.cursor_position();
            let rect = grid.cells(row, column.min(columns - 1), 1);
            if focused {
                painter.rect_filled(rect, 0, p.accent);
                if let Some(cell) = screen.cell(row, column).filter(|c| c.has_contents()) {
                    painter.text(rect.min, egui::Align2::LEFT_TOP, cell.contents(), grid.font.clone(), p.accent_ink);
                }
            } else {
                painter.rect_stroke(rect, 0, Stroke::new(1.0, p.muted), egui::StrokeKind::Inside);
            }
        }
        if screen.scrollback() > 0 {
            let text = t!("app.shell_history", count = screen.scrollback());
            let at = pos2(grid.origin.x + f32::from(columns) * grid.width, grid.origin.y);
            let galley = painter.layout_no_wrap(text, FontId::proportional(12.0), p.muted);
            let rect = Rect::from_min_size(at - vec2(galley.size().x + 12.0, 0.0), galley.size() + vec2(12.0, 6.0));
            painter.rect_filled(rect, CornerRadius::same(5), p.raised);
            painter.galley(rect.min + vec2(6.0, 3.0), galley, p.muted);
        }
    }
}

/// Position and size of the cells.
struct Grid {
    origin: Pos2,
    width: f32,
    height: f32,
    font: FontId,
}

impl Grid {
    fn cells(&self, row: u16, column: u16, count: u16) -> Rect {
        let at = self.origin + vec2(f32::from(column) * self.width, f32::from(row) * self.height);
        Rect::from_min_size(at, vec2(f32::from(count) * self.width, self.height))
    }
}

/// Neighbouring cells of one row with the same look.
#[derive(Default)]
struct Run {
    style: Option<(Color32, Color32, bool, bool)>,
    column: u16,
    cells: u16,
    text: String,
}

impl Run {
    fn paint(&self, painter: &egui::Painter, grid: &Grid, row: u16, plain: Color32) {
        let Some((ink, back, underline, italics)) = self.style else { return };
        let rect = grid.cells(row, self.column, self.cells);
        if back != plain {
            painter.rect_filled(rect, 0, back);
        }
        if self.text.trim_end().is_empty() && !underline {
            return;
        }
        let line = if underline { Stroke::new(1.0, ink) } else { Stroke::NONE };
        let format =
            TextFormat { font_id: grid.font.clone(), color: ink, italics, underline: line, ..Default::default() };
        let mut job = LayoutJob::single_section(self.text.clone(), format);
        job.wrap.max_width = f32::INFINITY;
        painter.galley(rect.min, painter.layout_job(job), ink);
    }
}

struct Colors {
    dark: bool,
    ink: Color32,
    back: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The sixteen basic colours, readable on the background of each theme.
#[rustfmt::skip]
const DARK: [u32; 16] = [
    0x3a424e, 0xff8688, 0x57dfb6, 0xeeb364, 0x77afff, 0xba9af5, 0x62d3e6, 0xd6dbe4,
    0x8894a5, 0xffa3a4, 0x83ebcc, 0xf7ca8b, 0x9cc5ff, 0xcfb6fa, 0x91e2ef, 0xffffff,
];
#[rustfmt::skip]
const LIGHT: [u32; 16] = [
    0x253543, 0xb22f44, 0x08775f, 0x8f5203, 0x2367b5, 0x7652b1, 0x0a6f86, 0xc3ccd4,
    0x5e6f80, 0xc23a50, 0x0a7f66, 0x9a5a06, 0x2b70c2, 0x8160bd, 0x0c7790, 0x142131,
];

impl Colors {
    fn find(&self, color: Color, bold: bool, text: bool) -> Color32 {
        match color {
            Color::Default => {
                if text {
                    self.ink
                } else {
                    self.back
                }
            }
            Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
            Color::Idx(i @ 0..16) => {
                // Bold text traditionally uses the brighter half.
                let i = usize::from(i) + if bold && i < 8 { 8 } else { 0 };
                rgb(if self.dark { DARK[i] } else { LIGHT[i] })
            }
            Color::Idx(i @ 16..232) => {
                let level = |n: u8| if n == 0 { 0 } else { 55 + 40 * n };
                let i = i - 16;
                Color32::from_rgb(level(i / 36), level(i / 6 % 6), level(i % 6))
            }
            Color::Idx(i) => Color32::from_gray(8 + 10 * (i - 232)),
        }
    }
}

/// Prepares text for the server.
///
/// Control characters are removed, so the text cannot pretend that the paste
/// has ended and that the rest was typed by the user.
fn pasted(text: &str, bracketed: bool) -> String {
    let text: String =
        text.replace("\r\n", "\n").chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t')).collect();
    let text = text.replace('\n', "\r");
    if bracketed { format!("\x1b[200~{text}\x1b[201~") } else { text }
}

/// Code of a key as sent by xterm; `None` for keys that produce text.
fn encode(key: Key, modifiers: Modifiers, application: bool) -> Option<String> {
    let Modifiers { alt, ctrl, shift, .. } = modifiers;
    let extra = 1 + u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(ctrl);
    let letter = |c: char| match (extra, application) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{extra}{c}"),
    };
    let numbered = |n: u8| if extra == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{extra}~") };
    let function = |c: char| if extra == 1 { format!("\x1bO{c}") } else { format!("\x1b[1;{extra}{c}") };
    let escape = if alt { "\x1b" } else { "" };
    Some(match key {
        Key::Enter => format!("{escape}\r"),
        Key::Backspace => format!("{escape}{}", if ctrl { '\x08' } else { '\x7f' }),
        Key::Tab if shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Escape => "\x1b".into(),
        Key::ArrowUp => letter('A'),
        Key::ArrowDown => letter('B'),
        Key::ArrowRight => letter('C'),
        Key::ArrowLeft => letter('D'),
        Key::Home => letter('H'),
        Key::End => letter('F'),
        Key::Insert => numbered(2),
        Key::Delete => numbered(3),
        Key::PageUp => numbered(5),
        Key::PageDown => numbered(6),
        Key::F1 => function('P'),
        Key::F2 => function('Q'),
        Key::F3 => function('R'),
        Key::F4 => function('S'),
        Key::F5 => numbered(15),
        Key::F6 => numbered(17),
        Key::F7 => numbered(18),
        Key::F8 => numbered(19),
        Key::F9 => numbered(20),
        Key::F10 => numbered(21),
        Key::F11 => numbered(23),
        Key::F12 => numbered(24),
        Key::Space if ctrl => "\0".into(),
        _ if ctrl || alt => {
            let name = key.symbol_or_name();
            let mut signs = name.chars();
            let (Some(c), None) = (signs.next(), signs.next()) else { return None };
            if !ctrl {
                let c = if shift { c } else { c.to_ascii_lowercase() };
                return c.is_ascii().then(|| format!("\x1b{c}"));
            }
            let code = match c.to_ascii_uppercase() {
                c @ ('A'..='Z' | '[' | '\\' | ']' | '^' | '_') => c as u8 & 0x1f,
                '-' | '/' => 0x1f,
                _ => return None,
            };
            format!("{escape}{}", char::from(code))
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_have_codes_of_xterm() {
        let code = |key, modifiers| encode(key, modifiers, false);
        assert_eq!(code(Key::A, Modifiers::NONE), None);
        assert_eq!(code(Key::D, Modifiers::CTRL).as_deref(), Some("\x04"));
        assert_eq!(code(Key::OpenBracket, Modifiers::CTRL).as_deref(), Some("\x1b"));
        assert_eq!(code(Key::B, Modifiers::ALT).as_deref(), Some("\x1bb"));
        assert_eq!(code(Key::ArrowUp, Modifiers::NONE).as_deref(), Some("\x1b[A"));
        assert_eq!(encode(Key::ArrowUp, Modifiers::NONE, true).as_deref(), Some("\x1bOA"));
        assert_eq!(encode(Key::ArrowLeft, Modifiers::CTRL, true).as_deref(), Some("\x1b[1;5D"));
        assert_eq!(code(Key::Delete, Modifiers::NONE).as_deref(), Some("\x1b[3~"));
        assert_eq!(code(Key::Tab, Modifiers::SHIFT).as_deref(), Some("\x1b[Z"));
        assert_eq!(code(Key::F10, Modifiers::NONE).as_deref(), Some("\x1b[21~"));
    }

    /// Runs one frame of the window with a terminal and returns what was sent.
    fn frame(ctx: &egui::Context, terminal: &mut Terminal, events: Vec<egui::Event>) -> Vec<Action> {
        let mut actions = Vec::new();
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 500.0)));
        let input = egui::RawInput { screen_rect, events, focused: true, ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| terminal.show(ui, true, true, &mut actions));
        output.textures_delta.clear();
        actions
    }

    #[test]
    fn a_focused_terminal_receives_the_keyboard() {
        let ctx = egui::Context::default();
        let (input, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let parser = Parser::new_with_callbacks(number(24), number(80), HISTORY, Answers(Vec::new()));
        let mut terminal = Terminal {
            id: Uuid::new_v4(),
            profile: Uuid::new_v4(),
            name: "test".into(),
            environment: Environment::Test,
            state: Arc::new(Mutex::new(State { parser, ended: false, version: 0 })),
            input,
            size: (80, 24),
            selected: None,
            scrolled: 0.0,
        };
        frame(&ctx, &mut terminal, Vec::new());
        frame(&ctx, &mut terminal, Vec::new());
        assert!(matches!(sent.try_recv(), Ok(Input::Resize((columns, rows))) if columns > 80 && rows > 24));

        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let text = |text: &str| egui::Event::Text(text.into());
        let events = vec![text("\u{142}"), key(Key::Tab), key(Key::Escape), key(Key::ArrowUp), key(Key::Enter)];
        frame(&ctx, &mut terminal, events);
        let Ok(Input::Data(data)) = sent.try_recv() else { panic!("nothing was sent") };
        assert_eq!(data, "\u{142}\t\x1b\x1b[A\r".as_bytes());
        // The keys did not move the focus to another widget.
        assert!(ctx.memory(|m| m.has_focus(Terminals::id())));

        frame(&ctx, &mut terminal, vec![egui::Event::Copy]);
        assert!(matches!(sent.try_recv(), Ok(Input::Data(data)) if &data[..] == b"\x03"));
        // Several lines wait for the consent of the user.
        let asked = frame(&ctx, &mut terminal, vec![egui::Event::Paste("a\nb\n".into())]);
        assert!(!asked.is_empty() && sent.try_recv().is_err());
    }

    #[test]
    fn pasted_text_cannot_leave_the_paste() {
        assert_eq!(pasted("a\r\nb\n", false), "a\rb\r");
        assert_eq!(pasted("a\x1b[201~\nrm", true), "\x1b[200~a[201~\rrm\x1b[201~");
    }

    #[test]
    fn programs_get_answers_about_the_terminal() {
        let mut parser = Parser::new_with_callbacks(number(5), number(20), 0, Answers(Vec::new()));
        parser.process(b"ab\r\ncd\x1b[6n\x1b[c\x1b[5n");
        assert_eq!(parser.callbacks().0, b"\x1b[2;3R\x1b[?62;22c\x1b[0n");
    }
}
