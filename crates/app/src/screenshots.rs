//! Pictures of the main views, available only with the feature `screenshots`.
//!
//! Usage: `plikret-app --screenshots <directory>`. The data directory and the
//! local directory come from `PLIKRET_DATA` and `PLIKRET_DEMO`, so real
//! profiles never appear in the pictures.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use egui::accesskit::Action as Known;
use egui::{Context, ThemePreference, ViewportCommand};
use plikret_core::i18n::{self, Language};
use plikret_core::model::{Environment, Location};
use plikret_core::store::TrustedHost;
use plikret_net::local;

use crate::commands::Do;
use crate::dialogs::Dialog;
use crate::ending::Ending;
use crate::engine::Command;
use crate::terminal::Terminals;
use crate::tools::{Task, Tool};
use crate::transfers::Tab;
use crate::{Action, App, View};

/// Frames drawn before a picture, so that directories and animations settle.
const SETTLE: u32 = 60;

const PAUSE: Duration = Duration::from_secs(3);

type Setup = fn(&mut App, &Context);

const STEPS: &[(&str, Setup)] = &[
    ("01-files", open),
    ("02-files-open", trust),
    ("03-plan", |app, _| {
        app.dialogs.clear();
        let (source, target) = (app.panels[0].place.clone(), app.panels[1].place.clone());
        // A large directory is opened only to measure memory.
        if app.panels[0].all_names().len() > 1_000 {
            return;
        }
        let inside = app.profiles.iter().any(|p| Some(p.id) == target.profile && p.remote_root == target.path);
        if inside {
            let names = app.panels[0].all_names();
            app.engine.send(Command::Copy { source, target, names, ask: true });
        }
    }),
    ("03-plan-done", approve),
    ("04-compared", |app, ctx| {
        app.dialogs.clear();
        app.act(vec![Action::Do(Do::Compare), Action::Do(Do::Bookmark)], ctx);
        app.transfers.tab = Tab::Finished;
    }),
    ("04-sync", |app, ctx| app.act(vec![Action::Do(Do::Sync)], ctx)),
    ("04-search", |app, ctx| {
        app.dialogs.clear();
        app.act(vec![Action::Do(Do::Palette)], ctx);
    }),
    ("04-terminal", |app, ctx| {
        app.act(vec![Action::Do(Do::Palette), Action::Do(Do::Shell)], ctx);
    }),
    ("04-terminal-used", |app, _| {
        // The shell needs a moment to start before it accepts commands.
        std::thread::sleep(PAUSE);
        app.terminals
            .type_text("ls -la --color=always; printf '\\e[1;32m\\u017c\\u00f3\\u0142ty \\e[7mok\\e[0m \\e[38;5;208m256\\e[0m\\n'\r");
    }),
    ("04-terminal-light", |_, ctx| {
        std::thread::sleep(PAUSE);
        ctx.set_theme(ThemePreference::Light);
    }),
    ("04-editor", |app, ctx| {
        ctx.set_theme(ThemePreference::Dark);
        let (place, name) = (app.panels[1].place.clone(), "index.html".to_owned());
        app.dialogs.push(Dialog::Editor { place, name, program: String::new(), automatic: false });
        app.transfers.tab = Tab::Edited;
    }),
    ("04-sites", |app, _| {
        app.dialogs.clear();
        // An open session would hold the window at the end.
        app.terminals = Terminals::default();
        app.view = View::Sites;
    }),
    ("05-site", |app, _| {
        if let Some(p) = app.profiles.iter().find(|p| p.environment == Environment::Test).cloned() {
            app.sites.edit(p, &app.engine);
        }
    }),
    ("06-projects", |app, ctx| {
        for mut project in app.engine.store.projects().unwrap_or_default() {
            if let Some(target) = project.targets.values_mut().next() {
                target.steps.before = vec!["php artisan down".into()];
                target.steps.after = vec!["php artisan migrate --force".into(), "php artisan up".into()];
            }
            let _ = app.engine.store.save_project(&project);
        }
        app.act(vec![Action::Reload], ctx);
        app.view = View::Projects;
        app.projects.select_first();
    }),
    ("06-tasks", |app, ctx| {
        app.view = View::Tasks;
        app.tasks.save_example(&app.engine.store, app.profiles.first().map(|p| p.id));
        app.act(vec![Action::Reload], ctx);
    }),
    ("06-task", |app, _| app.tasks.show_example(app.profiles.first().map(|p| p.id))),
    ("06-find", |app, _| {
        app.view = View::Files;
        app.dialogs.push(Dialog::Tool(Box::new(Tool::find(app.panels[1].place.clone()))));
    }),
    ("06-modes", |app, _| {
        let (parent, names) = (app.panels[1].place.clone(), vec!["app".to_owned(), "artisan".to_owned()]);
        tool(app, Tool::modes(parent, names, 0o755, true));
    }),
    ("06-tunnels", |app, _| {
        let profile = app.panels[1].place.profile;
        tool(app, Tool::Tunnels { profile, address: "3307:127.0.0.1:3306".into() });
    }),
    ("06-preview", |app, _| {
        app.dialogs.clear();
        let mut place = app.panels[1].place.clone();
        place.path = format!("{}/composer.json", place.path);
        app.engine.send(Command::Tool(Box::new(Task::Preview { place })));
    }),
    ("06-difference", |app, _| {
        app.dialogs.clear();
        let text = plikret_core::text::unified("a: 1\nb: 2\nc: 3\n", "a: 1\nb: 5\nc: 3\nd: 4\n", "server", "local");
        app.dialogs.push(Dialog::Difference { path: "config/app.yaml".into(), text });
    }),
    ("06-countdown", |app, _| {
        app.dialogs.clear();
        let until = std::time::Instant::now() + Duration::from_secs(60);
        app.dialogs.push(Dialog::Countdown { ending: Ending::Sleep, until });
    }),
    ("06-copies", |app, ctx| {
        app.dialogs.clear();
        app.act(vec![Action::Copies], ctx);
    }),
    ("07-consents", |app, _| app.view = View::Consents),
    ("08-history", |app, _| app.view = View::History),
    ("09-settings", |app, _| app.view = View::Settings),
    ("09-network", |app, _| app.settings.network.show_example()),
    ("09-about", |app, _| app.dialogs.push(Dialog::About)),
    ("10-files-light", |app, ctx| {
        app.dialogs.clear();
        ctx.set_theme(ThemePreference::Light);
        app.view = View::Files;
    }),
    ("10-journal-light", |app, _| app.transfers.tab = Tab::Journal),
    ("11-files-english", |app, _| {
        i18n::set(Language::En);
        app.view = View::Files;
    }),
    ("11-settings-english", |app, _| {
        app.view = View::Settings;
    }),
];

/// Replaces the open dialog with a tool.
fn tool(app: &mut App, tool: Tool) {
    app.dialogs.clear();
    app.dialogs.push(Dialog::Tool(Box::new(tool)));
}

fn open(app: &mut App, ctx: &Context) {
    ctx.set_theme(ThemePreference::Dark);
    app.view = View::Files;
    let path = std::env::var_os("PLIKRET_DEMO").map(|d| local::from_native(&PathBuf::from(d))).unwrap_or_default();
    let left = app.panels[0].open(Location { profile: None, path });
    app.engine.send(left);
    // Opened as by the user, so the panel starts in the directory of the profile.
    let demo = app.profiles.iter().find(|p| p.environment == Environment::Test).map(|p| p.id);
    app.act(vec![Action::Open(1, demo)], ctx);
}

fn trust(app: &mut App, _: &Context) {
    // The demo server is generated for the pictures, so its key is trusted here.
    for dialog in std::mem::take(&mut app.dialogs) {
        if let Dialog::Trust { host, key, fingerprint, .. } = dialog {
            let _ = app.engine.store.trust_host(&TrustedHost { host, key, fingerprint });
        }
    }
    let right = app.panels[1].refresh();
    app.engine.send(right);
    app.reload();
    if std::env::var_os("PLIKRET_DOCS").is_none() {
        app.panels[0].command(Do::SelectAll, &mut Vec::new());
    }
}

fn approve(app: &mut App, _: &Context) {
    for dialog in std::mem::take(&mut app.dialogs) {
        if let Dialog::Review(review) = dialog
            && let Ok(Some(command)) = review.approve(&app.engine)
        {
            app.engine.send(command);
        }
    }
}

/// Views shown in the documentation. `docs/pictures.ps1` prepares their data.
const DOCUMENTATION: &[(&str, Setup)] = &[
    ("start", |app, ctx| {
        if std::env::var("PLIKRET_DOCS").is_ok_and(|l| l == "en") {
            i18n::set(Language::En);
        }
        open(app, ctx);
    }),
    ("trusted", trust),
    ("plan", |app, _| {
        app.dialogs.clear();
        let (source, target) = (app.panels[0].place.clone(), app.panels[1].place.clone());
        // The rest stays different, so the comparison has something to show.
        let mut names = app.panels[0].all_names();
        names.retain(|n| !["config", "package.json", "routes"].contains(&n.as_str()));
        app.engine.send(Command::Copy { source, target, names, ask: true });
    }),
    ("done", approve),
    ("window-dark", |app, ctx| {
        app.dialogs.clear();
        app.toasts.clear();
        app.act(vec![Action::Do(Do::Compare)], ctx);
        app.transfers.tab = Tab::Finished;
    }),
    ("window-light", |_, ctx| ctx.set_theme(ThemePreference::Light)),
    ("shell", |app, ctx| {
        ctx.set_theme(ThemePreference::Dark);
        app.act(vec![Action::Do(Do::Shell)], ctx);
    }),
    ("terminal", |app, _| {
        std::thread::sleep(PAUSE);
        // The prompt of the test server contains the name of this computer.
        app.terminals.type_text("PS1='\\[\\e[32m\\]deploy@shop\\[\\e[0m\\]:\\w\\$ '; clear; history -c\r");
        std::thread::sleep(PAUSE);
        app.terminals.type_text("ls -go --color=always --time-style=long-iso\r");
    }),
    ("network", |app, _| {
        app.terminals = Terminals::default();
        app.view = View::Settings;
        app.settings.network.show_example();
    }),
];

pub struct Script {
    steps: &'static [(&'static str, Setup)],
    out: PathBuf,
    index: usize,
    frames: u32,
    waiting: Arc<AtomicBool>,
}

impl Script {
    pub fn from_arguments() -> Option<Self> {
        let mut arguments = std::env::args_os().skip_while(|a| a != "--screenshots");
        let out = PathBuf::from(arguments.nth(1)?);
        let steps = if std::env::var_os("PLIKRET_DOCS").is_some() { DOCUMENTATION } else { STEPS };
        Some(Self { steps, out, index: 0, frames: 0, waiting: Arc::default() })
    }
}

/// Prints every control in the order of the Tab key that a screen reader
/// could not name.
pub fn check_names(output: &egui::PlatformOutput) {
    let Some(tree) = &output.accesskit_update else { return };
    for (_, node) in &tree.nodes {
        let usable = node.supports_action(Known::Focus) && node.role() != egui::accesskit::Role::ScrollBar;
        let text = |text: Option<&str>| text.is_some_and(|t| !t.trim().is_empty());
        if usable && !text(node.label()) && node.labelled_by().is_empty() {
            println!("nameless {:?} {:?} {:?}", node.role(), node.bounds(), node.value());
        }
    }
}

/// Moves the script forward; called once per frame.
pub fn step(app: &mut App, ctx: &Context) {
    let Some(mut script) = app.script.take() else { return };
    ctx.request_repaint();
    if !script.waiting.load(Ordering::Acquire) {
        let Some((name, setup)) = script.steps.get(script.index) else {
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        };
        if script.frames == 0 {
            ctx.enable_accesskit();
            println!("view {name}");
            setup(app, ctx);
        }
        // The first frame sends commands, so the count starts again until they end.
        script.frames = if app.engine.is_working() { 1 } else { script.frames + 1 };
        if script.frames >= SETTLE {
            script.waiting.store(true, Ordering::Release);
            (script.frames, script.index) = (0, script.index + 1);
            let (waiting, path) = (script.waiting.clone(), script.out.join(format!("{name}.png")));
            ctx.request_screenshot(move |image| {
                let [w, h] = image.size;
                let pixels: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_srgba_unmultiplied()).collect();
                if let Err(e) = image::save_buffer(&path, &pixels, w as u32, h as u32, image::ColorType::Rgba8) {
                    eprintln!("{}: {e}", path.display());
                }
                waiting.store(false, Ordering::Release);
            });
        }
    }
    app.script = Some(script);
}
