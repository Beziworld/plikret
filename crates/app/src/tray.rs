//! Icon next to the clock, present while the program may work without a window.

use std::sync::mpsc::Sender;

use eframe::egui;
use plikret_core::i18n::{self, Language};
use plikret_core::system::Signal;

use crate::commands::Do;

/// Wishes that arrive from outside the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wish {
    /// Shows the window and brings it to the front.
    Show,
    Do(Do),
    /// Ends the program without questions, as asked by the installer.
    Quit,
}

impl From<Signal> for Wish {
    fn from(signal: Signal) -> Self {
        match signal {
            Signal::Show => Self::Show,
            Signal::Quit => Self::Quit,
        }
    }
}

pub struct Tray {
    language: Language,
    tooltip: String,
    #[cfg(windows)]
    icon: tray_icon::TrayIcon,
}

impl Tray {
    /// Has to be called on the thread of the window.
    #[cfg(windows)]
    pub fn new(ctx: &egui::Context, wishes: &Sender<Wish>) -> Result<Self, String> {
        use plikret_core::t;
        use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
        use tray_icon::{Icon, MouseButton, TrayIconBuilder, TrayIconEvent};

        const ITEMS: [(&str, Wish); 6] = [
            ("show", Wish::Show),
            ("pause", Wish::Do(Do::Pause)),
            ("resume", Wish::Do(Do::Resume)),
            ("update", Wish::Do(Do::Update)),
            ("restart", Wish::Do(Do::Restart)),
            ("quit", Wish::Do(Do::Quit)),
        ];
        let failed = |e: &dyn std::fmt::Display| e.to_string();
        let menu = Menu::new();
        for (id, wish) in ITEMS {
            if matches!(id, "pause" | "update") {
                menu.append(&PredefinedMenuItem::separator()).map_err(|e| failed(&e))?;
            }
            let text = match wish {
                Wish::Do(command) => command.label(),
                Wish::Show | Wish::Quit => t!("app.tray_open"),
            };
            menu.append(&MenuItem::with_id(id, text, true, None)).map_err(|e| failed(&e))?;
        }

        let (sender, waker) = (wishes.clone(), ctx.clone());
        MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: MenuEvent| {
            if let Some((_, wish)) = ITEMS.iter().find(|(id, _)| e.id == *id) {
                let _ = sender.send(*wish);
                waker.request_repaint();
            }
        })));
        let (sender, waker) = (wishes.clone(), ctx.clone());
        TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
            let opened = match e {
                TrayIconEvent::Click { button, button_state, .. } => {
                    button == MouseButton::Left && button_state == tray_icon::MouseButtonState::Up
                }
                _ => false,
            };
            if opened {
                let _ = sender.send(Wish::Show);
                waker.request_repaint();
            }
        }));

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let side = (16.0 * ctx.pixels_per_point()).round() as u32;
        let picture = Icon::from_resource(1, Some((side, side))).map_err(|e| failed(&e))?;
        let icon = TrayIconBuilder::new()
            .with_icon(picture)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()
            .map_err(|e| failed(&e))?;
        Ok(Self { language: i18n::current(), tooltip: String::new(), icon })
    }

    #[cfg(not(windows))]
    pub fn new(_: &egui::Context, _: &Sender<Wish>) -> Result<Self, String> {
        Ok(Self { language: i18n::current(), tooltip: String::new() })
    }

    /// Texts of the menu follow the language of the program.
    pub fn is_outdated(&self) -> bool {
        self.language != i18n::current()
    }

    pub fn describe(&mut self, text: &str) {
        if self.tooltip != text {
            text.clone_into(&mut self.tooltip);
            #[cfg(windows)]
            let _ = self.icon.set_tooltip(Some(text));
        }
    }
}
