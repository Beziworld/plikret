//! Colours, fonts and spacing of the window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Shadow, Stroke, TextStyle, Theme,
    Visuals,
};

/// Colour tokens of one theme.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// Background between panels.
    pub bg: Color32,
    /// Title and status bars.
    pub top: Color32,
    /// Side bar.
    pub side: Color32,
    /// Panels and dialogs.
    pub surface: Color32,
    /// Table headers and groups inside a panel.
    pub sub: Color32,
    /// Text fields.
    pub field: Color32,
    /// Buttons.
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    /// Separators inside a panel.
    pub soft: Color32,
    /// Titles and chosen items.
    pub strong: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub faint: Color32,
    /// Selection, main actions and sending.
    pub accent: Color32,
    pub accent_bg: Color32,
    pub select: Color32,
    pub accent_ink: Color32,
    /// Receiving and neutral states.
    pub info: Color32,
    pub info_bg: Color32,
    pub danger: Color32,
    pub danger_bg: Color32,
    pub warn: Color32,
    pub warn_bg: Color32,
    pub violet: Color32,
    pub folder: Color32,
    pub folder_back: Color32,
    pub shadow: Shadow,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const DARK: Palette = Palette {
    bg: rgb(0x101318),
    top: rgb(0x171a20),
    side: rgb(0x15191f),
    surface: rgb(0x1a1f26),
    sub: rgb(0x1d232b),
    field: rgb(0x12161c),
    raised: rgb(0x232933),
    hover: rgb(0x262e37),
    line: rgb(0x303640),
    soft: rgb(0x282e36),
    strong: rgb(0xeef2f7),
    ink: rgb(0xd6dbe4),
    muted: rgb(0xa0a9b8),
    faint: rgb(0x8894a5),
    accent: rgb(0x57dfb6),
    accent_bg: rgb(0x193a34),
    select: rgb(0x1c403b),
    accent_ink: rgb(0x082c26),
    info: rgb(0x77afff),
    info_bg: rgb(0x1a304a),
    danger: rgb(0xff8688),
    danger_bg: rgb(0x46282f),
    warn: rgb(0xeeb364),
    warn_bg: rgb(0x402f1d),
    violet: rgb(0xba9af5),
    folder: rgb(0xf5b95c),
    folder_back: rgb(0xc98236),
    shadow: Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(110) },
};

pub const LIGHT: Palette = Palette {
    bg: rgb(0xedf1f4),
    top: rgb(0xffffff),
    side: rgb(0xf7f9fb),
    surface: rgb(0xffffff),
    sub: rgb(0xf8fafc),
    field: rgb(0xf2f5f7),
    raised: rgb(0xeef2f5),
    hover: rgb(0xe8eef3),
    line: rgb(0xd8e0e6),
    soft: rgb(0xe6ebef),
    strong: rgb(0x142131),
    ink: rgb(0x253543),
    muted: rgb(0x52647a),
    faint: rgb(0x5e6f80),
    accent: rgb(0x08775f),
    accent_bg: rgb(0xdbf5e9),
    select: rgb(0xd7f4e9),
    accent_ink: rgb(0xffffff),
    info: rgb(0x2367b5),
    info_bg: rgb(0xe3efff),
    danger: rgb(0xb22f44),
    danger_bg: rgb(0xffe6e6),
    warn: rgb(0x8f5203),
    warn_bg: rgb(0xfff0d9),
    violet: rgb(0x7652b1),
    folder: rgb(0xe6a33c),
    folder_back: rgb(0xc07d23),
    shadow: Shadow { offset: [0, 10], blur: 32, spread: 0, color: Color32::from_black_alpha(38) },
};

/// Palette matching the currently active egui theme.
pub fn palette(ctx: &egui::Context) -> &'static Palette {
    if ctx.theme() == Theme::Dark { &DARK } else { &LIGHT }
}

/// Font family for bold headings.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

/// Font family for semibold labels and buttons.
pub fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

/// Maps a font of the system for as long as the program runs.
///
/// Pages of a mapped file are shared with other programs and are read only
/// when needed, while a copy would belong to this program alone.
fn map(path: &Path) -> Option<&'static [u8]> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: fonts of the system are replaced as whole files, never changed in place.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    Some(Box::leak(Box::new(map)))
}

/// Installs the bundled Inter; fonts of the system only fill missing signs.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
    let load = |file: &str| map(&PathBuf::from(format!(r"{windir}\Fonts\{file}")));
    let bundled: [(&str, &'static [u8]); 3] = [
        ("regular", include_bytes!("../assets/inter-regular.ttf")),
        ("semibold", include_bytes!("../assets/inter-semibold.ttf")),
        ("bold", include_bytes!("../assets/inter-bold.ttf")),
    ];
    let mut fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    // Names of files may use alphabets that Inter does not contain here.
    if let Some(bytes) = load("segoeui.ttf") {
        fonts.font_data.insert("system".into(), Arc::new(FontData::from_static(bytes)));
        fallback.insert(0, "system".into());
    }
    for ((name, bytes), family) in bundled.into_iter().zip([FontFamily::Proportional, semibold(), bold()]) {
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(bytes)));
        let list = std::iter::once(name.to_owned()).chain(fallback.iter().cloned()).collect();
        fonts.families.insert(family, list);
    }
    if let Some(bytes) = ["CascadiaMono.ttf", "consola.ttf"].iter().find_map(|f| load(f)) {
        fonts.font_data.insert("mono".into(), Arc::new(FontData::from_static(bytes)));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    ctx.set_fonts(fonts);
}

fn visuals(p: &Palette, dark: bool) -> Visuals {
    let mut v = if dark { Visuals::dark() } else { Visuals::light() };
    v.override_text_color = Some(p.ink);
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.line);
    v.window_corner_radius = CornerRadius::same(12);
    v.window_shadow = p.shadow;
    v.popup_shadow = p.shadow;
    v.menu_corner_radius = CornerRadius::same(9);
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.sub;
    v.code_bg_color = p.sub;
    v.hyperlink_color = p.info;
    v.selection.bg_fill = p.select;
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.warn_fg_color = p.warn;
    v.error_fg_color = p.danger;

    let w = &mut v.widgets;
    for (state, fill, line) in [
        (&mut w.noninteractive, p.surface, p.line),
        (&mut w.inactive, p.field, p.line),
        (&mut w.hovered, p.hover, p.faint),
        (&mut w.active, p.hover, p.accent),
        (&mut w.open, p.hover, p.accent),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, line);
        state.fg_stroke = Stroke::new(1.0, p.ink);
        state.corner_radius = CornerRadius::same(6);
        state.expansion = 0.0;
    }
    v
}

/// Applies colours, spacing and type scale to both egui themes.
pub fn apply(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_visuals_of(Theme::Dark, visuals(&DARK, true));
    ctx.set_visuals_of(Theme::Light, visuals(&LIGHT, false));
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::new(19.0, bold())),
            (TextStyle::Body, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Button, FontId::new(13.0, FontFamily::Proportional)),
            (TextStyle::Small, FontId::new(12.0, FontFamily::Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
        ]
        .into();
        let s = &mut style.spacing;
        s.item_spacing = egui::vec2(8.0, 8.0);
        s.button_padding = egui::vec2(10.0, 6.0);
        s.interact_size.y = 30.0;
        s.combo_height = 260.0;
        s.window_margin = egui::Margin::same(20);
        s.menu_margin = egui::Margin::same(5);
        style.interaction.selectable_labels = false;
    });
}

/// Text in the monospace font.
pub fn mono(text: &str) -> egui::RichText {
    egui::RichText::new(text).family(FontFamily::Monospace).size(12.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(c: Color32) -> f32 {
        let part = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
    }

    fn contrast(a: Color32, b: Color32) -> f32 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_on_every_background() {
        for (name, p) in [("dark", DARK), ("light", LIGHT)] {
            let plain = [p.bg, p.top, p.side, p.surface, p.sub, p.field];
            let texts = [p.strong, p.ink, p.muted, p.faint, p.accent, p.info, p.danger, p.warn];
            let mut pairs: Vec<_> = plain.iter().flat_map(|b| texts.map(|t| (t, *b))).collect();
            pairs
                .extend([p.hover, p.select, p.raised].iter().flat_map(|b| [p.strong, p.ink, p.muted].map(|t| (t, *b))));
            pairs.extend([
                (p.accent, p.accent_bg),
                (p.info, p.info_bg),
                (p.danger, p.danger_bg),
                (p.warn, p.warn_bg),
                (p.accent_ink, p.accent),
            ]);
            for (text, back) in pairs {
                let ratio = contrast(text, back);
                assert!(ratio >= 4.5, "{name}: {text:?} on {back:?} has contrast {ratio:.2}");
            }
        }
    }
}
