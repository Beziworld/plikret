//! Tools for files on servers: searching, permissions, archives, previews,
//! links, tunnels and saved commands.

use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use egui::{self, ColorImage, RichText, ScrollArea, Sense, TextureHandle, TextureOptions, Ui, vec2};
use image::{ImageReader, Limits};
use plikret_core::find::Query;
use plikret_core::model::{Location, Profile};
use plikret_core::rename::{self, Step};
use plikret_core::text::{parse_size, printable, size};
use plikret_core::{Error, Result, msg, path as paths, t};
use plikret_net::Backend;
use plikret_net::explore::{self, Search};
use plikret_net::hub::{Access, Hub};
use plikret_net::{ops, tunnel};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::Action;
use crate::dialogs::{Confirmed, Dialog, decide};
use crate::engine::{Command, Engine, Event};
use crate::icons::Icon;
use crate::sites::full_name;
use crate::terminal;
use crate::theme::{mono, palette};
use crate::widgets::{
    Kind, Tone, badge, button, button_if, cell, choice, field, hint, icon_button, local_time, notice, switch, title,
};

const TUNNELS: &str = "tunnels";
const SNIPPETS: &str = "snippets";
/// Largest picture read for a preview.
const PICTURE: u64 = 40 * 1024 * 1024;
/// Memory a decoder may use for one picture.
const DECODED: u64 = 256 * 1024 * 1024;
/// Largest side of a shown picture.
const SIDE: u32 = 1200;
const PICTURES: [&str; 7] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico"];
const ROW: f32 = 28.0;

/// Work carried out in the background.
#[derive(Clone)]
pub enum Task {
    Search { place: Location, query: Query },
    Sizes { place: Location, names: Vec<String> },
    Modes { parent: Location, names: Vec<String>, files: Option<u32>, dirs: Option<u32> },
    RenameMany { parent: Location, pairs: Vec<(String, String)> },
    Pack { parent: Location, names: Vec<String>, archive: String },
    Unpack { parent: Location, archive: String, into: String },
    Preview { place: Location },
    Link { place: Location, hours: u64 },
    Tunnel { profile: Uuid, address: String },
}

impl Task {
    pub fn label(&self) -> String {
        match self {
            Self::Search { place, .. } => t!("tools.op_search", path = place.path),
            Self::Sizes { place, .. } => t!("tools.op_sizes", path = place.path),
            Self::Modes { .. } => t!("app.permissions"),
            Self::RenameMany { .. } => t!("app.rename"),
            Self::Pack { archive, .. } | Self::Unpack { archive, .. } => archive.clone(),
            Self::Preview { place } => t!("app.op_download", name = paths::file_name(&place.path)),
            Self::Link { .. } => t!("tools.link"),
            Self::Tunnel { address, .. } => address.clone(),
        }
    }

    /// Directory changed by the task.
    pub fn changes(&self) -> Option<&Location> {
        match self {
            Self::Modes { parent, .. }
            | Self::RenameMany { parent, .. }
            | Self::Pack { parent, .. }
            | Self::Unpack { parent, .. } => Some(parent),
            _ => None,
        }
    }

    pub async fn run(
        self,
        hub: &Arc<Hub>,
        cancel: &CancellationToken,
        progress: &(dyn Fn(usize) + Sync),
    ) -> Result<Event> {
        let changed = self.changes().cloned();
        let show = |tool| Ok(Event::Tool(Box::new(tool)));
        match self {
            Self::Search { place, query } => {
                let result = explore::search(hub, &place, &query, cancel, progress).await?;
                return show(Tool::Found { place, result });
            }
            Self::Sizes { place, names } => {
                let sizes = explore::sizes(hub, &place, &names, cancel, progress).await?;
                // Many servers do not tell how much space is left.
                let space = explore::space(hub, &place, cancel).await.ok();
                return show(Tool::Sizes { sizes, space: space.map(|s| (s.free, s.total)) });
            }
            Self::Preview { place } => {
                let contents = tokio::select! {
                    result = preview(hub, &place) => result?,
                    () = cancel.cancelled() => return Err(Error::Cancelled),
                };
                return show(Tool::Preview { name: paths::file_name(&place.path).to_owned(), contents });
            }
            Self::Link { place, hours } => {
                let valid = Duration::from_secs(hours.saturating_mul(3600));
                return show(Tool::Link { url: ops::link(hub, &place, valid).await?, hours });
            }
            Self::Tunnel { profile, address } => {
                let (local, host, port) = tunnel::parse(&address)?;
                let opened = hub.tunnel(profile, local, &host, port).await?;
                return Ok(Event::Tunnel(address, opened));
            }
            Self::Modes { parent, names, files, dirs } => {
                explore::set_modes(hub, &parent, &names, (files, dirs), cancel, progress).await?;
            }
            Self::RenameMany { parent, pairs } => ops::rename_many(hub, &parent, &pairs).await?,
            Self::Pack { parent, names, archive } => explore::pack(hub, &parent, &names, &archive, cancel).await?,
            Self::Unpack { parent, archive, into } => explore::unpack(hub, &parent, &archive, &into, cancel).await?,
        }
        Ok(changed.map_or(Event::Nothing, Event::Changed))
    }
}

pub enum Contents {
    Text(Vec<String>),
    /// A picture waits here until the window gives it a texture.
    Picture {
        image: Option<Arc<ColorImage>>,
        texture: Option<TextureHandle>,
        size: (u32, u32),
    },
}

async fn preview(hub: &Hub, place: &Location) -> Result<Contents> {
    let ending = paths::file_name(&place.path).rsplit_once('.').map(|(_, e)| e.to_lowercase());
    if !ending.is_some_and(|e| PICTURES.contains(&e.as_str())) {
        let text = ops::text(hub, place).await?.text;
        return Ok(Contents::Text(text.lines().map(printable).collect()));
    }
    let backend = hub.open(place.profile, Access::Read).await?;
    let too_large = || Error::invalid(msg!("tools.large_picture", size = size(PICTURE)));
    let mut bytes = Vec::new();
    let mut reader = backend.read(&place.path, 0).await?;
    while let Some(chunk) = reader.next().await? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 > PICTURE {
            return Err(too_large());
        }
    }
    tokio::task::spawn_blocking(move || decode(bytes)).await.map_err(|e| Error::Io(std::io::Error::other(e)))?
}

/// Decodes a picture that may have been prepared to exhaust the memory.
fn decode(bytes: Vec<u8>) -> Result<Contents> {
    let bad = |e: image::ImageError| Error::invalid(msg!("tools.bad_picture", error = e));
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_alloc = Some(DECODED);
    reader.limits(limits);
    let image = reader.decode().map_err(bad)?;
    let size = (image.width(), image.height());
    let image = if size.0.max(size.1) > SIDE { image.thumbnail(SIDE, SIDE) } else { image }.into_rgba8();
    let sides = [image.width() as usize, image.height() as usize];
    let image = ColorImage::from_rgba_unmultiplied(sides, image.as_raw());
    Ok(Contents::Picture { image: Some(Arc::new(image)), texture: None, size })
}

/// Way of changing many names at once.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Replace,
    Pattern,
    Prefix,
    Suffix,
    Counter,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub profile: Uuid,
    pub address: String,
}

/// Command inserted into a terminal on request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    pub command: String,
}

/// Window of one tool.
pub enum Tool {
    Find {
        place: Location,
        name: String,
        text: String,
        min: String,
        max: String,
        newer: String,
        older: String,
    },
    Found {
        place: Location,
        result: Search,
    },
    Sizes {
        sizes: Vec<(String, u64)>,
        space: Option<(u64, u64)>,
    },
    Modes {
        parent: Location,
        names: Vec<String>,
        tree: bool,
        deep: bool,
        files: String,
        dirs: String,
    },
    Rename {
        parent: Location,
        names: Vec<String>,
        way: Way,
        find: String,
        with: String,
    },
    Pack {
        parent: Location,
        names: Vec<String>,
        archive: String,
    },
    Unpack {
        parent: Location,
        archive: String,
        into: String,
    },
    Preview {
        name: String,
        contents: Contents,
    },
    AskLink {
        place: Location,
        hours: String,
    },
    Link {
        url: String,
        hours: u64,
    },
    Tunnels {
        profile: Option<Uuid>,
        address: String,
    },
    /// Saved commands for the given terminal.
    Snippets {
        terminal: Uuid,
        name: String,
        command: String,
    },
}

impl Tool {
    pub fn find(place: Location) -> Self {
        let empty = String::new;
        Self::Find { place, name: empty(), text: empty(), min: empty(), max: empty(), newer: empty(), older: empty() }
    }

    /// `tree` means that a directory is among the chosen entries.
    pub fn modes(parent: Location, names: Vec<String>, mode: u32, tree: bool) -> Self {
        let mode = format!("{:03o}", mode & 0o7777);
        let (files, dirs) = if tree { ("644".into(), mode) } else { (mode, "755".into()) };
        Self::Modes { parent, names, tree, deep: false, files, dirs }
    }

    pub fn rename(parent: Location, names: Vec<String>) -> Self {
        Self::Rename { parent, names, way: Way::Replace, find: String::new(), with: String::new() }
    }

    pub fn width(&self) -> f32 {
        match self {
            Self::Found { .. } | Self::Preview { .. } => 860.0,
            Self::Rename { .. } | Self::Tunnels { .. } | Self::Snippets { .. } => 640.0,
            _ => 480.0,
        }
    }

    /// Returns `true` when the window should disappear.
    pub fn show(&mut self, ui: &mut Ui, engine: &Engine, profiles: &[Profile], actions: &mut Vec<Action>) -> bool {
        let send = |task| Action::Send(Command::Tool(Box::new(task)));
        match self {
            Self::Find { place, name, text, min, max, newer, older } => {
                title(ui, t!("tools.find").trim_end_matches('…'));
                hint(ui, &printable(&place.path));
                field(ui, &t!("tools.find_name"), name, false);
                field(ui, &t!("tools.find_text"), text, false);
                hint(ui, &t!("tools.find_text_hint"));
                ui.columns(2, |c| {
                    field(&mut c[0], &t!("tools.find_min"), min, false);
                    field(&mut c[1], &t!("tools.find_max"), max, false);
                    field(&mut c[0], &t!("tools.find_newer"), newer, false);
                    field(&mut c[1], &t!("tools.find_older"), older, false);
                });
                let query = query(name, text, [min, max], [newer, older]);
                let answer = decide(ui, &t!("tools.search"), query.is_some(), Kind::Primary);
                if let (Some(true), Some(query)) = (answer, query) {
                    actions.push(send(Task::Search { place: place.clone(), query }));
                }
                answer.is_some()
            }
            Self::Found { place, result } => found(ui, place, result, actions),
            Self::Sizes { sizes, space } => {
                title(ui, t!("tools.sizes").trim_end_matches('…'));
                ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (name, bytes) in sizes.iter() {
                        ui.horizontal(|ui| {
                            ui.add_sized([110.0, 20.0], egui::Label::new(RichText::new(size(*bytes)).strong()));
                            ui.label(printable(name));
                        });
                    }
                });
                ui.label(RichText::new(t!("tools.sum", size = size(sizes.iter().map(|s| s.1).sum()))).strong());
                if let Some((free, total)) = space {
                    hint(ui, &t!("tools.space", free = size(*free), total = size(*total)));
                }
                close(ui)
            }
            Self::Modes { parent, names, tree, deep, files, dirs } => {
                title(ui, &t!("app.permissions"));
                hint(ui, &t!("app.files", count = names.len()));
                if *tree {
                    switch(ui, deep, &t!("tools.deep"));
                }
                let mode = |text: &str| match text.trim() {
                    "" => Some(None),
                    text => u32::from_str_radix(text, 8).ok().filter(|m| *m <= 0o7777).map(Some),
                };
                if *deep {
                    field(ui, &t!("tools.file_mode"), files, false);
                    field(ui, &t!("tools.dir_mode"), dirs, false);
                    hint(ui, &t!("tools.mode_hint"));
                } else {
                    field(ui, &t!("app.octal"), if *tree { dirs } else { files }, false);
                }
                let (f, d) = (mode(files), mode(dirs));
                let single = if *tree { d } else { f }.flatten();
                let both = f.zip(d).filter(|(f, d)| f.is_some() || d.is_some());
                let ready = if *deep { both.is_some() } else { single.is_some() };
                let answer = decide(ui, &t!("app.save"), ready, Kind::Primary);
                if answer == Some(true) {
                    let (parent, names) = (parent.clone(), names.clone());
                    actions.push(match (*deep, both, single) {
                        (true, Some((files, dirs)), _) => send(Task::Modes { parent, names, files, dirs }),
                        (_, _, Some(mode)) => Action::Send(Command::SetMode { parent, names, mode }),
                        _ => Action::Nothing,
                    });
                }
                answer.is_some()
            }
            Self::Rename { parent, names, way, find, with } => {
                title(ui, t!("tools.rename_many").trim_end_matches('…'));
                let ways = [
                    (Way::Replace, t!("tools.way_replace")),
                    (Way::Pattern, t!("tools.way_pattern")),
                    (Way::Prefix, t!("tools.way_prefix")),
                    (Way::Suffix, t!("tools.way_suffix")),
                    (Way::Counter, t!("tools.way_counter")),
                ];
                choice(ui, &t!("tools.way"), way, &ways);
                if matches!(way, Way::Replace | Way::Pattern) {
                    field(ui, &t!("tools.rename_find"), find, false);
                }
                let label = if *way == Way::Counter { t!("tools.rename_start") } else { t!("tools.rename_with") };
                field(ui, &label, with, false);
                let pairs = pairs(names, *way, find, with);
                let ready = names_table(ui, &pairs);
                let answer = decide(ui, &t!("app.rename"), ready, Kind::Primary);
                if let (Some(true), Ok(pairs)) = (answer, pairs) {
                    actions.push(send(Task::RenameMany { parent: parent.clone(), pairs }));
                }
                answer.is_some()
            }
            Self::Pack { parent, names, archive } => {
                title(ui, t!("tools.pack").trim_end_matches('…'));
                field(ui, &t!("tools.archive_name"), archive, false);
                hint(ui, &t!("tools.pack_hint"));
                let answer = decide(ui, &t!("tools.pack"), !archive.trim().is_empty(), Kind::Primary);
                if answer == Some(true) {
                    let (parent, names, archive) = (parent.clone(), names.clone(), archive.trim().to_owned());
                    actions.push(send(Task::Pack { parent, names, archive }));
                }
                answer.is_some()
            }
            Self::Unpack { parent, archive, into } => {
                title(ui, t!("tools.unpack").trim_end_matches('…'));
                hint(ui, &printable(archive));
                field(ui, &t!("tools.new_directory"), into, false);
                hint(ui, &t!("tools.unpack_hint"));
                let answer = decide(ui, &t!("tools.unpack"), !into.trim().is_empty(), Kind::Primary);
                if answer == Some(true) {
                    let (parent, archive, into) = (parent.clone(), archive.clone(), into.trim().to_owned());
                    actions.push(send(Task::Unpack { parent, archive, into }));
                }
                answer.is_some()
            }
            Self::Preview { name, contents } => {
                title(ui, &printable(name));
                show_contents(ui, name, contents);
                close(ui)
            }
            Self::AskLink { place, hours } => {
                title(ui, t!("tools.link").trim_end_matches('…'));
                hint(ui, &printable(&place.path));
                field(ui, &t!("tools.link_hours"), hours, false);
                notice(ui, &t!("tools.link_hint"), Tone::Warn);
                let count = hours.trim().parse().ok().filter(|h| (1..=ops::LINK_DAYS * 24).contains(h));
                let answer = decide(ui, &t!("app.create"), count.is_some(), Kind::Primary);
                if let (Some(true), Some(hours)) = (answer, count) {
                    actions.push(send(Task::Link { place: place.clone(), hours }));
                }
                answer.is_some()
            }
            Self::Link { url, hours } => {
                title(ui, t!("tools.link").trim_end_matches('…'));
                hint(ui, &t!("tools.link_valid", count = *hours));
                ScrollArea::vertical().max_height(120.0).show(ui, |ui| ui.label(mono(url)));
                if button(ui, &t!("tools.copy"), Kind::Secondary).clicked() {
                    ui.copy_text(url.clone());
                    actions.push(Action::Toast(t!("tools.copied"), Tone::Ok));
                }
                close(ui)
            }
            Self::Tunnels { profile, address } => tunnels(ui, engine, profiles, profile, address, actions),
            Self::Snippets { terminal, name, command } => snippets(ui, engine, *terminal, name, command, actions),
        }
    }
}

fn close(ui: &mut Ui) -> bool {
    ui.add_space(6.0);
    button(ui, &t!("app.close"), Kind::Primary).clicked()
}

/// Conditions of a search, unless a number is incorrect or nothing was given.
fn query(name: &str, text: &str, [min, max]: [&str; 2], [newer, older]: [&str; 2]) -> Option<Query> {
    let bytes = |text: &str| if text.trim().is_empty() { Some(None) } else { parse_size(text).map(Some) };
    let days = |text: &str| match text.trim() {
        "" => Some(None),
        text => {
            let days = chrono::Duration::try_days(text.parse().ok().filter(|d| *d >= 0)?)?;
            Utc::now().checked_sub_signed(days).map(Some)
        }
    };
    let query = Query {
        name: name.trim().into(),
        text: text.into(),
        min: bytes(min)?,
        max: bytes(max)?,
        after: days(newer)?,
        before: days(older)?,
    };
    (query != Query::default()).then_some(query)
}

fn found(ui: &mut Ui, place: &Location, result: &Search, actions: &mut Vec<Action>) -> bool {
    let p = palette(ui.ctx());
    title(ui, &t!("tools.results", count = result.found.len()));
    hint(ui, &printable(&place.path));
    if result.cut {
        notice(ui, &t!("tools.cut"), Tone::Info);
    }
    if result.skipped > 0 {
        notice(ui, &t!("tools.skipped", count = result.skipped), Tone::Warn);
    }
    let mut chosen = None;
    let height = ui.available_height().clamp(160.0, 460.0);
    let area = ScrollArea::vertical().max_height(height).auto_shrink([false, true]);
    area.show_rows(ui, ROW, result.found.len(), |ui, range| {
        for item in &result.found[range] {
            let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
            let text = printable(&item.path);
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &text));
            if response.hovered() || response.has_focus() {
                ui.painter().rect_filled(rect, 4.0, p.hover);
            }
            cell(ui, rect.with_max_x(rect.right() - 260.0), text, p.ink, false);
            let bytes = rect.with_min_x(rect.right() - 250.0).with_max_x(rect.right() - 150.0);
            cell(ui, bytes, size(item.entry.size), p.muted, true);
            let time = item.entry.modified.map(local_time).unwrap_or_default();
            cell(ui, rect.with_min_x(rect.right() - 140.0), time, p.muted, false);
            if response.clicked() {
                chosen = Some(item.path.clone());
            }
        }
    });
    hint(ui, &t!("tools.results_hint"));
    if let Some(path) = chosen.and_then(|c| paths::join(&place.path, &c).ok()) {
        actions.push(Action::Visit(Location { profile: place.profile, path: paths::parent(&path).to_owned() }));
        return true;
    }
    close(ui)
}

/// New names, or the reason why they cannot be used.
fn pairs(names: &[String], way: Way, find: &str, with: &str) -> Result<Vec<(String, String)>> {
    let (find, text) = (find.to_owned(), with.to_owned());
    let step = match way {
        Way::Replace => Step::Replace { find, with: text },
        Way::Pattern => Step::Regex { pattern: find, with: text },
        Way::Prefix => Step::Prefix { text },
        Way::Suffix => Step::Suffix { text },
        Way::Counter => {
            let number = if text.trim().is_empty() { "1" } else { text.trim() };
            let start = number.parse().map_err(|_| Error::invalid(msg!("app.bad_number", text = number)))?;
            Step::Counter { start, step: 1, width: u8::try_from(number.len()).unwrap_or(1).min(9) }
        }
    };
    let pairs = rename::preview(names, &[step])?;
    rename::schedule(&pairs, &names.iter().cloned().collect())?;
    Ok(pairs)
}

/// Shows old and new names. Returns whether anything can be changed.
fn names_table(ui: &mut Ui, pairs: &Result<Vec<(String, String)>>) -> bool {
    let p = palette(ui.ctx());
    let pairs = match pairs {
        Ok(pairs) => pairs,
        Err(e) => {
            notice(ui, &e.message().to_string(), Tone::Danger);
            return false;
        }
    };
    ScrollArea::vertical().max_height(280.0).auto_shrink([false, true]).show_rows(
        ui,
        22.0,
        pairs.len(),
        |ui, range| {
            for (from, to) in &pairs[range] {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(printable(from)).color(p.muted));
                    ui.label("→");
                    ui.label(RichText::new(printable(to)).color(if from == to { p.muted } else { p.ink }));
                });
            }
        },
    );
    pairs.iter().any(|(a, b)| a != b)
}

fn show_contents(ui: &mut Ui, name: &str, contents: &mut Contents) {
    let height = ui.available_height().clamp(200.0, 560.0);
    match contents {
        Contents::Text(lines) => {
            if lines.is_empty() {
                hint(ui, &t!("tools.empty_file"));
            }
            ScrollArea::both().max_height(height).auto_shrink([false, true]).show_rows(
                ui,
                18.0,
                lines.len(),
                |ui, range| {
                    for line in &lines[range] {
                        ui.add(egui::Label::new(mono(line)).extend());
                    }
                },
            );
        }
        Contents::Picture { image, texture, size } => {
            hint(ui, &format!("{} × {}", size.0, size.1));
            if let Some(image) = image.take() {
                *texture = Some(ui.ctx().load_texture(name, image, TextureOptions::LINEAR));
            }
            if let Some(texture) = texture {
                let picture = egui::Image::new(&*texture).max_size(vec2(ui.available_width(), height)).alt_text(name);
                ui.vertical_centered(|ui| ui.add(picture));
            }
        }
    }
}

fn tunnels(
    ui: &mut Ui,
    engine: &Engine,
    profiles: &[Profile],
    profile: &mut Option<Uuid>,
    address: &mut String,
    actions: &mut Vec<Action>,
) -> bool {
    title(ui, t!("tools.tunnels").trim_end_matches('…'));
    hint(ui, &t!("tools.tunnels_hint"));
    let mut saved: Vec<Saved> = engine.store.setting(TUNNELS).ok().flatten().unwrap_or_default();
    let mut removed = None;
    for (index, item) in saved.iter().enumerate() {
        let Some(site) = profiles.iter().find(|p| p.id == item.profile) else { continue };
        let key = (item.profile, item.address.clone());
        let state = engine.tunnels().get(&key).map(|t| (t.address, t.active(), t.problem()));
        ui.horizontal(|ui| {
            ui.label(RichText::new(printable(&site.name)).strong());
            ui.label(mono(&printable(&item.address)));
            if let Some((local, active, _)) = &state {
                badge(ui, &local.to_string(), Tone::Ok);
                hint(ui, &t!("tools.connections", count = *active));
                if button(ui, &t!("app.close"), Kind::Ghost).clicked() {
                    engine.tunnels().remove(&key);
                }
            } else {
                if button(ui, &t!("tools.open"), Kind::Secondary).clicked() {
                    let task = Task::Tunnel { profile: item.profile, address: item.address.clone() };
                    actions.push(Action::Send(Command::Tool(Box::new(task))));
                }
                if icon_button(ui, Icon::Trash2, 24.0, true, &t!("app.remove")).clicked() {
                    removed = Some(index);
                }
            }
        });
        if let Some(problem) = state.and_then(|s| s.2) {
            notice(ui, &printable(&problem.to_string()), Tone::Warn);
        }
    }
    if let Some(index) = removed {
        saved.remove(index);
        actions.push(Action::check(engine.store.set_setting(TUNNELS, &saved)));
    }
    let items: Vec<_> =
        profiles.iter().filter(|p| terminal::is_possible(p)).map(|p| (Some(p.id), printable(&full_name(p)))).collect();
    ui.columns(2, |c| {
        choice(&mut c[0], &t!("app.site"), profile, &items);
        field(&mut c[1], &t!("tools.tunnel_address"), address, false);
    });
    hint(ui, &t!("tools.tunnel_hint"));
    ui.horizontal(|ui| {
        let ready = profile.is_some() && tunnel::parse(address).is_ok();
        if let (true, Some(id)) = (button_if(ui, ready, &t!("app.add"), Kind::Secondary).clicked(), *profile) {
            let item = Saved { profile: id, address: address.trim().to_owned() };
            if !saved.contains(&item) {
                saved.push(item);
            }
            address.clear();
            actions.push(Action::check(engine.store.set_setting(TUNNELS, &saved)));
        }
        button(ui, &t!("app.close"), Kind::Primary).clicked()
    })
    .inner
}

fn snippets(
    ui: &mut Ui,
    engine: &Engine,
    terminal: Uuid,
    name: &mut String,
    command: &mut String,
    actions: &mut Vec<Action>,
) -> bool {
    title(ui, t!("tools.snippets").trim_end_matches('…'));
    hint(ui, &t!("tools.snippets_hint"));
    let mut saved: Vec<Snippet> = engine.store.setting(SNIPPETS).ok().flatten().unwrap_or_default();
    let (mut removed, mut inserted) = (None, false);
    ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
        for (index, item) in saved.iter().enumerate() {
            ui.horizontal(|ui| {
                if button(ui, &t!("tools.insert"), Kind::Secondary).clicked() {
                    actions.push(Action::Confirmed(Confirmed::Paste(terminal, item.command.clone())));
                    actions.push(Action::FocusTerminal);
                    inserted = true;
                }
                if icon_button(ui, Icon::Trash2, 24.0, true, &t!("app.remove")).clicked() {
                    removed = Some(index);
                }
                ui.label(RichText::new(printable(&item.name)).strong());
                ui.add(egui::Label::new(mono(&printable(&item.command))).truncate());
            });
        }
    });
    if let Some(index) = removed {
        saved.remove(index);
        actions.push(Action::check(engine.store.set_setting(SNIPPETS, &saved)));
    }
    ui.columns(2, |c| {
        field(&mut c[0], &t!("app.name"), name, false);
        field(&mut c[1], &t!("tools.command"), command, false);
    });
    ui.horizontal(|ui| {
        let ready = !name.trim().is_empty() && !command.trim().is_empty();
        if button_if(ui, ready, &t!("app.add"), Kind::Secondary).clicked() {
            saved.push(Snippet { name: name.trim().to_owned(), command: command.trim().to_owned() });
            actions.push(Action::check(engine.store.set_setting(SNIPPETS, &saved)));
            name.clear();
            command.clear();
        }
        inserted | button(ui, &t!("app.close"), Kind::Primary).clicked()
    })
    .inner
}

/// Opens the window of a tool.
pub fn ask(tool: Tool) -> Action {
    Action::ask(Dialog::Tool(Box::new(tool)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_needs_correct_conditions() {
        assert!(query("", "", ["", ""], ["", ""]).is_none());
        assert!(query("a", "", ["dużo", ""], ["", ""]).is_none());
        assert!(query("a", "", ["", ""], ["-1", ""]).is_none());
        let q = query(" *.php ", "", ["1K", "2 MB"], ["7", ""]).unwrap();
        assert_eq!((q.name.as_str(), q.min, q.max), ("*.php", Some(1024), Some(2 * 1024 * 1024)));
        assert!(q.after.unwrap() < Utc::now() && q.before.is_none());
    }

    #[test]
    fn new_names_are_checked_before_the_change() {
        let names = ["a.jpg".to_owned(), "b.jpg".to_owned()];
        let new =
            |way, find, with| pairs(&names, way, find, with).map(|p| p.into_iter().map(|x| x.1).collect::<Vec<_>>());
        assert_eq!(new(Way::Counter, "", "01").unwrap(), ["a01.jpg", "b02.jpg"]);
        assert_eq!(new(Way::Prefix, "", "x-").unwrap(), ["x-a.jpg", "x-b.jpg"]);
        assert!(new(Way::Pattern, "^[ab]", "c").is_err(), "both files would have one name");
        assert!(new(Way::Counter, "", "raz").is_err());
    }

    #[test]
    fn large_pictures_are_reduced_and_wrong_ones_refused() {
        let mut bytes = Vec::new();
        let image = image::RgbaImage::new(2400, 600);
        image.write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        let Contents::Picture { image: Some(image), size, .. } = decode(bytes).unwrap() else { panic!() };
        assert_eq!((image.size, size), ([1200, 300], (2400, 600)));
        assert!(decode(b"tekst".to_vec()).is_err());
    }
}
