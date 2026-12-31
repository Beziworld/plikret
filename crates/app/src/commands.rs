//! Commands available in menus, on the toolbar, by keys and by searching.

use egui::{self, Align2, Area, FontId, Id, Key, Modal, Modifiers, Order, Role, ScrollArea, Sense, WidgetInfo};
use egui::{Color32, Ui, pos2, vec2};
use plikret_core::manner::TransferType;
use plikret_core::model::{Location, Profile, Project};
use plikret_core::t;
use plikret_core::text::printable;

use crate::View;
use crate::icons::Icon;
use crate::sites::full_name;
use crate::theme::palette;
use crate::widgets::{RADIUS, cell, cell_with, icon, input, named};

const SHELL_KEYS: &str = "Ctrl+`";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Do {
    NewSite,
    Import,
    Export,
    NewProject,
    Quit,
    SelectAll,
    /// Opens the selected files in the chosen editor.
    Edit,
    Rename,
    Mode,
    Delete,
    NewDir,
    /// Searches in the opened directory and everything below it.
    Find,
    Preview,
    Sizes,
    Pack,
    Unpack,
    /// Creates a temporary link to a file in S3.
    PublicLink,
    Tunnels,
    CloseTab,
    NextTab,
    PreviousTab,
    Filter,
    EditPath,
    Bookmark,
    Refresh,
    Back,
    Forward,
    Up,
    /// Copies to the right panel.
    Right,
    /// Copies to the left panel.
    Left,
    Sync,
    Compare,
    Differences,
    Link,
    Swap,
    /// Shows the terminal of the opened server.
    Shell,
    /// Chooses the type of FTP transfers.
    Type(TransferType),
    Pause,
    Resume,
    Clear,
    Show(View),
    Sidebar,
    Dock,
    Theme,
    Palette,
    Lock,
    Keys,
    About,
    /// Looks for a new version.
    Update,
    Restart,
}

impl Do {
    /// Commands offered by the search, most common first.
    pub const ALL: [Self; 57] = [
        Self::NewSite,
        Self::Right,
        Self::Left,
        Self::Sync,
        Self::Compare,
        Self::Differences,
        Self::Edit,
        Self::NewDir,
        Self::Rename,
        Self::Mode,
        Self::Delete,
        Self::SelectAll,
        Self::Filter,
        Self::EditPath,
        Self::Refresh,
        Self::Back,
        Self::Forward,
        Self::Up,
        Self::Bookmark,
        Self::CloseTab,
        Self::NextTab,
        Self::PreviousTab,
        Self::Swap,
        Self::Link,
        Self::Shell,
        Self::Find,
        Self::Preview,
        Self::Sizes,
        Self::Pack,
        Self::Unpack,
        Self::PublicLink,
        Self::Tunnels,
        Self::Pause,
        Self::Resume,
        Self::Clear,
        Self::Type(TransferType::Auto),
        Self::Type(TransferType::Ascii),
        Self::Type(TransferType::Binary),
        Self::NewProject,
        Self::Import,
        Self::Export,
        Self::Show(View::Files),
        Self::Show(View::Sites),
        Self::Show(View::Projects),
        Self::Show(View::Tasks),
        Self::Show(View::Consents),
        Self::Show(View::History),
        Self::Show(View::Settings),
        Self::Sidebar,
        Self::Dock,
        Self::Theme,
        Self::Lock,
        Self::Keys,
        Self::About,
        Self::Update,
        Self::Restart,
        Self::Quit,
    ];

    pub fn label(self) -> String {
        match self {
            Self::NewSite => t!("app.new_connection"),
            Self::Import => t!("app.import"),
            Self::Export => t!("app.export_profiles"),
            Self::NewProject => t!("app.new_project"),
            Self::Quit => t!("app.quit"),
            Self::SelectAll => t!("app.select_all"),
            Self::Edit => t!("app.edit"),
            Self::CloseTab => t!("app.close_tab"),
            Self::NextTab => t!("app.next_tab"),
            Self::PreviousTab => t!("app.previous_tab"),
            Self::Rename => t!("app.rename"),
            Self::Mode => t!("app.permissions"),
            Self::Delete => t!("app.delete"),
            Self::NewDir => t!("app.new_dir"),
            Self::Filter => t!("app.filter"),
            Self::EditPath => t!("app.edit_path"),
            Self::Bookmark => t!("app.bookmark"),
            Self::Refresh => t!("app.refresh"),
            Self::Back => t!("app.back"),
            Self::Forward => t!("app.forward"),
            Self::Up => t!("app.up"),
            Self::Right => t!("app.copy_right"),
            Self::Left => t!("app.copy_left"),
            Self::Sync => t!("app.sync"),
            Self::Compare => t!("app.compare_panels"),
            Self::Differences => t!("app.only_differences"),
            Self::Link => t!("app.link"),
            Self::Swap => t!("app.swap"),
            Self::Shell => t!("app.shell"),
            Self::Find => t!("tools.find"),
            Self::Preview => t!("tools.preview"),
            Self::Sizes => t!("tools.sizes"),
            Self::Pack => t!("tools.pack"),
            Self::Unpack => t!("tools.unpack"),
            Self::PublicLink => t!("tools.link"),
            Self::Tunnels => t!("tools.tunnels"),
            Self::Type(mode) => t!("app.type_of", name = mode.label()),
            Self::Pause => t!("app.pause_all"),
            Self::Resume => t!("app.resume_all"),
            Self::Clear => t!("app.clear_finished"),
            Self::Show(view) => view.label(),
            Self::Sidebar => t!("app.sidebar"),
            Self::Dock => t!("app.dock"),
            Self::Theme => t!("app.change_theme"),
            Self::Palette => t!("app.palette"),
            Self::Lock => t!("app.lock_vault"),
            Self::Keys => t!("app.shortcuts"),
            Self::About => t!("app.about"),
            Self::Update => t!("app.update_check"),
            Self::Restart => t!("app.restart"),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::NewSite => Icon::Plus,
            Self::Import => Icon::ArrowDown,
            Self::Export => Icon::ArrowUp,
            Self::NewProject => Icon::Layers,
            Self::Quit => Icon::X,
            Self::SelectAll => Icon::Check,
            Self::Edit => Icon::Pencil,
            Self::CloseTab => Icon::X,
            Self::NextTab => Icon::ArrowRight,
            Self::PreviousTab => Icon::ArrowLeft,
            Self::Rename => Icon::TextCursorInput,
            Self::Mode => Icon::LockKeyhole,
            Self::Delete => Icon::Trash2,
            Self::NewDir => Icon::FolderPlus,
            Self::Filter => Icon::Filter,
            Self::EditPath => Icon::FolderOpen,
            Self::Bookmark => Icon::Star,
            Self::Refresh => Icon::RefreshCw,
            Self::Back => Icon::ArrowLeft,
            Self::Forward => Icon::ArrowRight,
            Self::Up => Icon::ArrowUp,
            Self::Right => Icon::ArrowRight,
            Self::Left => Icon::ArrowLeft,
            Self::Sync => Icon::RefreshCw,
            Self::Compare | Self::Differences => Icon::Columns2,
            Self::Link => Icon::Link2,
            Self::Swap => Icon::ArrowLeftRight,
            Self::Shell => Icon::SquareTerminal,
            Self::Find => Icon::Search,
            Self::Preview => Icon::Image,
            Self::Sizes => Icon::HardDrive,
            Self::Pack | Self::Unpack => Icon::FileArchive,
            Self::PublicLink => Icon::Link2,
            Self::Tunnels => Icon::ArrowLeftRight,
            Self::Type(TransferType::Auto) => Icon::File,
            Self::Type(TransferType::Ascii) => Icon::FileText,
            Self::Type(TransferType::Binary) => Icon::FileArchive,
            Self::Pause => Icon::Pause,
            Self::Resume => Icon::Play,
            Self::Clear => Icon::CircleCheck,
            Self::Show(view) => view.icon(),
            Self::Sidebar => Icon::PanelLeft,
            Self::Dock => Icon::ChevronDown,
            Self::Theme => Icon::Sun,
            Self::Palette => Icon::Search,
            Self::Lock => Icon::Lock,
            Self::Keys => Icon::Info,
            Self::About => Icon::Info,
            Self::Update => Icon::CircleArrowUp,
            Self::Restart => Icon::RotateCcw,
        }
    }

    pub fn keys(self) -> &'static str {
        match self {
            Self::NewSite => "Ctrl+N",
            Self::SelectAll => "Ctrl+A",
            Self::Edit => "F4",
            Self::CloseTab => "Ctrl+W",
            Self::NextTab => "Ctrl+Tab",
            Self::PreviousTab => "Ctrl+Shift+Tab",
            Self::Rename => "F2",
            Self::Delete => "Delete",
            Self::NewDir => "F7",
            Self::Find => "Ctrl+Shift+F",
            Self::Preview => "F3",
            Self::Filter => "Ctrl+F",
            Self::EditPath => "Ctrl+L",
            Self::Bookmark => "Ctrl+D",
            Self::Refresh => "F5",
            Self::Back => "Alt+Left",
            Self::Forward => "Alt+Right",
            Self::Up => "Backspace",
            Self::Right => "Ctrl+Right",
            Self::Left => "Ctrl+Left",
            Self::Sync => "F8",
            Self::Compare => "F9",
            Self::Swap => "Ctrl+U",
            Self::Shell => SHELL_KEYS,
            Self::Sidebar => "Ctrl+B",
            Self::Dock => "Ctrl+J",
            Self::Palette => "Ctrl+P",
            _ => "",
        }
    }

    /// Command of a key pressed in this frame.
    ///
    /// `free` means that no text field or dialog uses the keyboard.
    pub fn pressed(ctx: &egui::Context, free: bool) -> Option<Self> {
        let command = Modifiers::COMMAND;
        let always = [
            (command, Key::P, Self::Palette),
            (command, Key::N, Self::NewSite),
            (command, Key::B, Self::Sidebar),
            (command, Key::J, Self::Dock),
            // The longer combination comes first, because the shorter one also matches it.
            (command | Modifiers::SHIFT, Key::F, Self::Find),
            (command, Key::F, Self::Filter),
            (command, Key::L, Self::EditPath),
            (command, Key::Backtick, Self::Shell),
        ];
        let listing = [
            // The longer combination comes first, because the shorter one also matches it.
            (command | Modifiers::SHIFT, Key::Tab, Self::PreviousTab),
            (command, Key::Tab, Self::NextTab),
            (command, Key::W, Self::CloseTab),
            (Modifiers::NONE, Key::F3, Self::Preview),
            (Modifiers::NONE, Key::F4, Self::Edit),
            (command, Key::A, Self::SelectAll),
            (command, Key::D, Self::Bookmark),
            (command, Key::U, Self::Swap),
            (command, Key::ArrowRight, Self::Right),
            (command, Key::ArrowLeft, Self::Left),
            (Modifiers::ALT, Key::ArrowLeft, Self::Back),
            (Modifiers::ALT, Key::ArrowRight, Self::Forward),
            (Modifiers::NONE, Key::Backspace, Self::Up),
            (Modifiers::NONE, Key::F2, Self::Rename),
            (Modifiers::NONE, Key::F5, Self::Refresh),
            (Modifiers::NONE, Key::F7, Self::NewDir),
            (Modifiers::NONE, Key::F8, Self::Sync),
            (Modifiers::NONE, Key::F9, Self::Compare),
            (Modifiers::NONE, Key::Delete, Self::Delete),
        ];
        let listing: &[_] = if free { &listing } else { &[] };
        ctx.input_mut(|i| always.iter().chain(listing).find(|(keys, key, _)| i.consume_key(*keys, *key)).map(|c| c.2))
    }
}

/// What the user chose in the search.
pub enum Chosen {
    Do(Do),
    Site(uuid::Uuid),
    Target(uuid::Uuid, String),
    Place(Location),
}

struct Found {
    icon: Icon,
    text: String,
    detail: String,
    chosen: Chosen,
}

/// Search in commands, servers, projects and favourite directories.
#[derive(Default)]
pub struct Search {
    pub open: bool,
    query: String,
    current: usize,
}

const ROW: f32 = 34.0;
const RESULTS: usize = 60;

impl Search {
    pub fn toggle(&mut self) {
        *self = Self { open: !self.open, ..Self::default() };
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        profiles: &[Profile],
        projects: &[Project],
        bookmarks: &[(String, Location)],
    ) -> Option<Chosen> {
        if !self.open {
            return None;
        }
        let area = Area::new(Id::unique("search")).order(Order::Foreground).anchor(Align2::CENTER_TOP, vec2(0.0, 52.0));
        let p = palette(ctx);
        let frame = egui::Frame::new()
            .fill(p.surface)
            .stroke(egui::Stroke::new(1.0, p.line))
            .corner_radius(egui::CornerRadius::same(10))
            .shadow(p.shadow)
            .inner_margin(egui::Margin::same(8));
        let shown = Modal::new(Id::unique("search-modal")).area(area).frame(frame).show(ctx, |ui| {
            ui.set_width(600.0);
            self.contents(ui, profiles, projects, bookmarks)
        });
        let closes = shown.should_close();
        if closes || shown.inner.is_some() {
            self.open = false;
        }
        shown.inner
    }

    fn contents(
        &mut self,
        ui: &mut Ui,
        profiles: &[Profile],
        projects: &[Project],
        bookmarks: &[(String, Location)],
    ) -> Option<Chosen> {
        let step = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let (down, up) = (step(Key::ArrowDown), step(Key::ArrowUp));
        let field = ui.add(input(&mut self.query).hint_text(t!("app.palette")).desired_width(f32::INFINITY));
        let accepted = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        let field = named(field, &t!("app.palette"));
        field.request_focus();
        if field.changed() {
            self.current = 0;
        }
        let mut found = find(&self.query, profiles, projects, bookmarks);
        let last = found.len().saturating_sub(1);
        self.current = if down {
            (self.current + 1).min(last)
        } else if up {
            self.current.saturating_sub(1)
        } else {
            self.current.min(last)
        };
        ui.add_space(4.0);
        if found.is_empty() {
            crate::widgets::hint(ui, &t!("app.nothing_found"));
            return None;
        }
        let p = palette(ui.ctx());
        let mut clicked = accepted.then_some(self.current);
        ScrollArea::vertical().max_height(ROW * 10.0).auto_shrink([false, true]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (i, item) in found.iter().enumerate() {
                let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                let current = i == self.current;
                response.widget_info(|| WidgetInfo::selected(Role::ListItem, true, current, &item.text));
                if current && (down || up) {
                    response.scroll_to_me(None);
                }
                let fill = if current {
                    p.select
                } else if response.hovered() {
                    p.hover
                } else {
                    Color32::TRANSPARENT
                };
                ui.painter().rect_filled(rect, RADIUS, fill);
                let ink = if current { p.accent } else { p.muted };
                icon(ui.painter(), item.icon, pos2(rect.left() + 19.0, rect.center().y), 16.0, ink);
                let inner = rect.shrink2(vec2(12.0, 0.0));
                let (mut name, mut detail) = (inner, inner);
                name.min.x += 28.0;
                name.max.x = inner.left() + inner.width() * 0.68;
                detail.min.x = name.right() + 10.0;
                cell(ui, name, item.text.clone(), if current { p.strong } else { p.ink }, false);
                cell_with(ui, detail, item.detail.clone(), FontId::proportional(12.0), p.muted, true);
                if response.clicked() {
                    clicked = Some(i);
                }
            }
        });
        clicked.map(|i| found.swap_remove(i).chosen)
    }
}

fn find(query: &str, profiles: &[Profile], projects: &[Project], bookmarks: &[(String, Location)]) -> Vec<Found> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let matches = |text: &str| {
        let text = text.to_lowercase();
        words.iter().all(|w| text.contains(w))
    };
    let mut found = Vec::new();
    for (name, place) in bookmarks.iter().filter(|(name, place)| matches(&format!("{name} {}", place.path))) {
        let (text, detail) = (printable(name), printable(&place.path));
        found.push(Found { icon: Icon::Star, text, detail, chosen: Chosen::Place(place.clone()) });
    }
    for p in projects {
        for target in p.targets.keys().filter(|t| matches(&format!("{} {t}", p.name))) {
            let text = printable(&format!("{} / {target}", p.name));
            let chosen = Chosen::Target(p.id, target.clone());
            found.push(Found { icon: Icon::Layers, text, detail: t!("app.projects_view"), chosen });
        }
    }
    let sites = profiles.iter().filter(|p| !words.is_empty() && p.matches(query, None));
    found.extend(sites.map(|p| Found {
        icon: Icon::Server,
        text: printable(&full_name(p)),
        detail: p.environment.label(),
        chosen: Chosen::Site(p.id),
    }));
    found.extend(Do::ALL.into_iter().filter(|c| matches(&c.label())).map(|c| Found {
        icon: c.icon(),
        text: c.label(),
        detail: c.keys().into(),
        chosen: Chosen::Do(c),
    }));
    found.truncate(RESULTS);
    found
}

#[cfg(test)]
mod tests {
    use plikret_core::model::Protocol;

    use super::*;

    #[test]
    fn search_covers_servers_favourites_and_commands() {
        let profiles = [Profile::new("Hurtownia", Protocol::Sftp, "example.test")];
        let bookmarks = [("Motyw hurtowni".to_owned(), Location { profile: None, path: "/www".into() })];
        let found = find("hurtowni", &profiles, &[], &bookmarks);
        assert!(matches!(found[0].chosen, Chosen::Place(_)));
        assert!(matches!(found[1].chosen, Chosen::Site(_)));
        // Without a query servers would hide the commands.
        assert!(find("", &profiles, &[], &[]).iter().all(|f| matches!(f.chosen, Chosen::Do(_))));
        assert!(find("xyzxyz", &profiles, &[], &bookmarks).is_empty());
    }
}
