//! Files of servers opened in an external editor.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use egui::{
    self, Align, Color32, FontId, Layout, Rect, Role, ScrollArea, Sense, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use plikret_core::model::{Location, Profile};
use plikret_core::text::printable;
use plikret_core::{Error, Result, t};
use plikret_net::drafts::{self, Draft};
use uuid::Uuid;

use crate::Action;
use crate::editors::{self, EDITOR};
use crate::engine::{Command, Engine};
use crate::files::file_icon;
use crate::icons::Icon;
use crate::theme::palette;
use crate::widgets::{cell, cell_with, icon, icon_button};

const ROW: f32 = 30.0;
/// How often edited files are looked at.
pub const WATCH: Duration = Duration::from_secs(1);
const AUTOMATIC: &str = "editor-sends-saved";
const DOUBLE_CLICK: &str = "double-click-edits";

/// What the user does with a file that is being edited.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Deed {
    Open,
    Send,
    Compare,
    Discard,
}

#[derive(Clone, PartialEq, Eq)]
enum State {
    /// The server has the same content.
    Sent,
    Changed,
    Sending,
    Failed(String),
}

type Stamp = (u64, SystemTime);

struct Item {
    draft: Draft,
    state: State,
    /// State of the file at the last look.
    seen: Option<Stamp>,
    /// State of the file that was already handled.
    handled: Option<Stamp>,
}

pub struct Editing {
    items: Vec<Item>,
    looked: Instant,
    /// Path of the chosen editor, empty before the first choice.
    pub editor: String,
    /// Saved files are sent without a question where this is safe.
    pub automatic: bool,
    pub double_click: bool,
}

fn stamp(file: &Path) -> Option<Stamp> {
    let state = std::fs::metadata(file).ok()?;
    Some((state.len(), state.modified().ok()?))
}

impl Editing {
    pub fn load(engine: &Engine) -> Result<Self> {
        let store = &engine.store;
        let folder = engine.data.drafts();
        let items = drafts::load(store, &folder)?.into_iter().map(|draft| {
            let now = stamp(&draft.file(&folder));
            Item { draft, state: State::Changed, seen: now, handled: now }
        });
        Ok(Self {
            items: items.collect(),
            looked: Instant::now(),
            editor: store.setting(EDITOR)?.unwrap_or_default(),
            automatic: store.setting(AUTOMATIC)?.unwrap_or(false),
            double_click: store.setting(DOUBLE_CLICK)?.unwrap_or(false),
        })
    }

    pub fn save(&self, engine: &Engine) -> Result<()> {
        engine.store.set_setting(EDITOR, &self.editor)?;
        engine.store.set_setting(AUTOMATIC, &self.automatic)?;
        engine.store.set_setting(DOUBLE_CLICK, &self.double_click)
    }

    pub fn is_ready(&self) -> bool {
        !self.editor.is_empty() && Path::new(&self.editor).is_file()
    }

    pub fn count(&self) -> usize {
        self.items.len()
    }

    /// Number of files with changes that did not reach the server.
    pub fn unsent(&self) -> usize {
        self.items.iter().filter(|i| i.state != State::Sent).count()
    }

    fn find(&mut self, id: Uuid) -> Option<&mut Item> {
        self.items.iter_mut().find(|i| i.draft.id == id)
    }

    /// Opens a local file at once and downloads one that is on a server.
    pub fn open(&self, engine: &Engine, place: Location, name: String) -> Result<Option<Command>> {
        if place.profile.is_none() {
            let path = plikret_core::path::join(&place.path, &name)?;
            editors::open(&self.editor, &plikret_net::local::to_native(&path))?;
            return Ok(None);
        }
        let known = self.items.iter().find(|i| i.draft.place == place && i.draft.name == name);
        if let Some(item) = known.filter(|i| i.state != State::Sent) {
            editors::open(&self.editor, &item.draft.file(&engine.data.drafts()))?;
            return Ok(None);
        }
        let previous = known.map(|i| Box::new(i.draft.clone()));
        Ok(Some(Command::Edit { place, name, previous }))
    }

    pub fn fetched(&mut self, engine: &Engine, draft: Draft) -> Result<()> {
        let file = draft.file(&engine.data.drafts());
        let now = stamp(&file);
        self.items.retain(|i| i.draft.id != draft.id);
        self.items.push(Item { draft, state: State::Sent, seen: now, handled: now });
        editors::open(&self.editor, &file)
    }

    /// The server has the content of the draft.
    pub fn sent(&mut self, draft: Draft) {
        if let Some(item) = self.find(draft.id) {
            (item.draft, item.state) = (draft, State::Sent);
        }
    }

    pub fn failed(&mut self, id: Uuid, problem: String) {
        if let Some(item) = self.find(id) {
            item.state = State::Failed(problem);
        }
    }

    /// The plan is ready, so the decision belongs to the user.
    pub fn waits(&mut self, id: Uuid) {
        if let Some(item) = self.find(id) {
            item.state = State::Changed;
        }
    }

    /// Sends files that were saved in the editor since the last look.
    pub fn watch(&mut self, engine: &Engine) {
        if self.items.is_empty() || self.looked.elapsed() < WATCH {
            return;
        }
        self.looked = Instant::now();
        let folder = engine.data.drafts();
        for item in &mut self.items {
            // An editor may replace the file, which makes it disappear for a moment.
            let Some(now) = stamp(&item.draft.file(&folder)) else { continue };
            let settled = item.seen == Some(now);
            item.seen = Some(now);
            if settled && item.handled != Some(now) && item.state != State::Sending {
                item.handled = Some(now);
                item.state = State::Sending;
                engine.send(Command::Publish { draft: Box::new(item.draft.clone()) });
            }
        }
    }

    pub fn deed(&mut self, engine: &Engine, id: Uuid, deed: Deed) -> Result<()> {
        let folder = engine.data.drafts();
        let editor = self.editor.clone();
        let Some(index) = self.items.iter().position(|i| i.draft.id == id) else { return Ok(()) };
        let item = &mut self.items[index];
        match deed {
            Deed::Open => editors::open(&editor, &item.draft.file(&folder))?,
            Deed::Send => {
                (item.handled, item.state) = (stamp(&item.draft.file(&folder)), State::Sending);
                engine.send(Command::Publish { draft: Box::new(item.draft.clone()) });
            }
            Deed::Compare => engine.send(Command::Theirs { draft: Box::new(item.draft.clone()) }),
            Deed::Discard => {
                drafts::discard(&engine.store, &folder, &item.draft)?;
                self.items.remove(index);
            }
        }
        Ok(())
    }

    /// Whether removing the draft would lose somebody's work.
    pub fn is_unsent(&self, id: Uuid) -> bool {
        self.items.iter().any(|i| i.draft.id == id && i.state != State::Sent)
    }

    pub fn name(&self, id: Uuid) -> String {
        self.items.iter().find(|i| i.draft.id == id).map(|i| printable(&i.draft.name)).unwrap_or_default()
    }

    /// Shows the version of the server next to the edited one.
    pub fn compare(&self, engine: &Engine, id: Uuid, theirs: &Path) -> Result<()> {
        let item = self.items.iter().find(|i| i.draft.id == id);
        let item = item.ok_or_else(|| Error::NotFound(theirs.display().to_string().into()))?;
        editors::compare(&self.editor, theirs, &item.draft.file(&engine.data.drafts()))
    }

    pub fn show(&self, ui: &mut Ui, profiles: &[Profile], actions: &mut Vec<Action>) {
        if self.items.is_empty() {
            ui.centered_and_justified(|ui| crate::widgets::hint(ui, &t!("app.edited_empty")));
            return;
        }
        ScrollArea::vertical().id_salt("edited").auto_shrink(false).show_rows(
            ui,
            ROW,
            self.items.len(),
            |ui, range| {
                for item in &self.items[range] {
                    row(ui, item, profiles, actions);
                }
            },
        );
    }
}

fn row(ui: &mut Ui, item: &Item, profiles: &[Profile], actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let draft = &item.draft;
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let (sign, color, text): (Icon, Color32, String) = match &item.state {
        State::Sent => (Icon::Check, p.accent, t!("app.edited_sent")),
        State::Changed => (Icon::CircleArrowUp, p.warn, t!("app.edited_changed")),
        State::Sending => (Icon::RefreshCw, p.info, t!("app.edited_sending")),
        State::Failed(problem) => (Icon::TriangleAlert, p.danger, printable(problem)),
    };
    let name = printable(&draft.name);
    response.widget_info(|| WidgetInfo::labeled(Role::ListItem, true, format!("{name} {text}")));
    if response.hovered() {
        ui.painter().rect_filled(rect, egui::CornerRadius::ZERO, p.hover);
    }
    let row = rect.shrink2(vec2(12.0, 0.0));
    let (kind, ink) = file_icon(&draft.name, p);
    icon(ui.painter(), kind, pos2(row.left() + 8.0, row.center().y), 15.0, ink);
    let buttons = row.with_min_x(row.right() - 112.0);
    let space = buttons.left() - row.left() - 24.0;
    let column = |from: f32, to: f32| {
        Rect::from_x_y_ranges(row.left() + 24.0 + space * from..=row.left() + 12.0 + space * to, row.y_range())
    };
    cell(ui, column(0.0, 0.28), name, p.ink, false);
    let site = profiles.iter().find(|p| Some(p.id) == draft.place.profile).map_or("", |p| p.name.as_str());
    let place = printable(&format!("{site}: {}", draft.place.path));
    cell_with(ui, column(0.28, 0.64), place.clone(), FontId::proportional(12.5), p.muted, false);
    let state = column(0.64, 1.0);
    icon(ui.painter(), sign, pos2(state.left() + 7.0, state.center().y), 14.0, color);
    cell_with(ui, state.with_min_x(state.left() + 20.0), text.clone(), FontId::proportional(12.5), p.muted, false);

    let mut part =
        ui.new_child(UiBuilder::new().id_salt(draft.id).max_rect(buttons).layout(Layout::right_to_left(Align::Center)));
    part.spacing_mut().item_spacing.x = 2.0;
    let unsent = !matches!(item.state, State::Sent | State::Sending);
    for (sign, ready, name, deed) in [
        (Icon::X, item.state != State::Sending, t!("app.edited_discard"), Deed::Discard),
        (Icon::Columns2, true, t!("app.edited_compare"), Deed::Compare),
        (Icon::Pencil, true, t!("app.edited_open"), Deed::Open),
        (Icon::ArrowUp, unsent, t!("app.send"), Deed::Send),
    ] {
        if icon_button(&mut part, sign, 25.0, ready, &name).clicked() {
            actions.push(Action::Draft(draft.id, deed));
        }
    }
    let response = response.on_hover_text(format!("{place}\n{text}"));
    if response.double_clicked() {
        actions.push(Action::Draft(draft.id, Deed::Open));
    }
}
