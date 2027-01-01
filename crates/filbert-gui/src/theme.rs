//! Filbert v3 Design System — Obsidian Matte (Spotifast) + Studio Blue (gnifski) tokens.
//!
//! Strict visual discipline:
//! - 3 tonal surface layers (rail, canvas, inspector/surface) instead of borders everywhere
//! - Single primary accent: Studio Blue (`#2e7cf6` dark / `#2563eb` light)
//! - Semantic emerald (`#22c55e`) reserved strictly for live watcher dots & match badges
//! - Bundled Inter static weights (Regular, Medium, SemiBold, Bold)

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, Visuals};
use filbert_core::config::{AccentColor, ThemePreference};

pub const FONT_MEDIUM: &str = "InterMedium";
pub const FONT_SEMIBOLD: &str = "InterSemiBold";
pub const FONT_BOLD: &str = "InterBold";

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub rail_bg: Color32,
    pub canvas_bg: Color32,
    pub inspector_bg: Color32,
    pub bottom_bar_bg: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub input_bg: Color32,
    pub border_subtle: Color32,
    pub border_strong: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub accent_soft: Color32,
    pub accent_fg: Color32,
    pub pill_active_bg: Color32,
    pub pill_active_fg: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub warn: Color32,
    pub warn_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub toggle_off: Color32,
}

/// Primary swatch color used for theme picker dots in Preferences / header.
pub fn accent_swatch(accent: AccentColor, is_dark: bool) -> Color32 {
    match (accent, is_dark) {
        (AccentColor::Purple, true) => Color32::from_rgb(195, 178, 255),   // #c3b2ff
        (AccentColor::Purple, false) => Color32::from_rgb(91, 65, 196),    // #5b41c4
        (AccentColor::Blue, true) => Color32::from_rgb(107, 164, 255),     // #6ba4ff
        (AccentColor::Blue, false) => Color32::from_rgb(30, 99, 214),      // #1e63d6
        (AccentColor::Emerald, true) => Color32::from_rgb(88, 220, 160),   // #58dca0
        (AccentColor::Emerald, false) => Color32::from_rgb(13, 124, 82),   // #0d7c52
        (AccentColor::Amber, true) => Color32::from_rgb(246, 189, 89),     // #f6bd59
        (AccentColor::Amber, false) => Color32::from_rgb(161, 92, 0),      // #a15c00
    }
}

impl Palette {
    pub fn dark(accent_seed: AccentColor) -> Self {
        match accent_seed {
            AccentColor::Purple => Self {
                is_dark: true,
                // Iris Violet M3 tonal hierarchy
                rail_bg: Color32::from_rgb(21, 19, 30),         // #15131e surfaceLow
                canvas_bg: Color32::from_rgb(14, 12, 20),       // #0e0c14 surfaceLowest
                inspector_bg: Color32::from_rgb(21, 19, 30),    // #15131e surfaceLow
                bottom_bar_bg: Color32::from_rgb(18, 16, 26),
                surface: Color32::from_rgb(25, 22, 36),         // #191624 surface
                surface_hover: Color32::from_rgb(34, 31, 48),   // #221f30 surfaceHigh
                surface_active: Color32::from_rgb(45, 40, 61),  // #2d283d surfaceHighest
                input_bg: Color32::from_rgb(34, 31, 48),
                border_subtle: Color32::from_rgb(48, 42, 66),   // #302a42 outlineVariant
                border_strong: Color32::from_rgb(81, 74, 102),  // #514a66 outline
                text_primary: Color32::from_rgb(235, 231, 245), // #ebe7f5 onSurface
                text_secondary: Color32::from_rgb(163, 157, 181), // #a39db5 onSurfaceVariant
                text_muted: Color32::from_rgb(122, 115, 142),
                accent: Color32::from_rgb(195, 178, 255),       // #c3b2ff
                accent_hover: Color32::from_rgb(211, 198, 255),
                accent_soft: Color32::from_rgb(65, 42, 138),    // #412a8a primaryContainer
                accent_fg: Color32::from_rgb(42, 18, 110),      // #2a126e onPrimary
                pill_active_bg: Color32::from_rgb(65, 42, 138),
                pill_active_fg: Color32::from_rgb(233, 226, 255),
                ok: Color32::from_rgb(89, 217, 153),
                ok_soft: Color32::from_rgb(20, 55, 40),
                warn: Color32::from_rgb(251, 191, 36),
                warn_soft: Color32::from_rgba_unmultiplied(251, 191, 36, 32),
                danger: Color32::from_rgb(248, 113, 113),
                danger_soft: Color32::from_rgb(74, 28, 30),
                toggle_off: Color32::from_rgb(56, 50, 74),
            },
            AccentColor::Blue => Self {
                is_dark: true,
                rail_bg: Color32::from_rgb(19, 23, 31),
                canvas_bg: Color32::from_rgb(12, 15, 20),
                inspector_bg: Color32::from_rgb(19, 23, 31),
                bottom_bar_bg: Color32::from_rgb(15, 19, 26),
                surface: Color32::from_rgb(23, 28, 38),
                surface_hover: Color32::from_rgb(30, 36, 48),
                surface_active: Color32::from_rgb(40, 48, 64),
                input_bg: Color32::from_rgb(30, 36, 48),
                border_subtle: Color32::from_rgb(42, 51, 66),
                border_strong: Color32::from_rgb(73, 83, 103),
                text_primary: Color32::from_rgb(230, 235, 244),
                text_secondary: Color32::from_rgb(153, 164, 184),
                text_muted: Color32::from_rgb(108, 119, 138),
                accent: Color32::from_rgb(107, 164, 255),
                accent_hover: Color32::from_rgb(134, 182, 255),
                accent_soft: Color32::from_rgb(26, 60, 116),
                accent_fg: Color32::from_rgb(6, 33, 76),
                pill_active_bg: Color32::from_rgb(26, 60, 116),
                pill_active_fg: Color32::from_rgb(214, 229, 255),
                ok: Color32::from_rgb(89, 217, 153),
                ok_soft: Color32::from_rgb(20, 55, 40),
                warn: Color32::from_rgb(251, 191, 36),
                warn_soft: Color32::from_rgba_unmultiplied(251, 191, 36, 32),
                danger: Color32::from_rgb(248, 113, 113),
                danger_soft: Color32::from_rgb(74, 28, 30),
                toggle_off: Color32::from_rgb(52, 60, 76),
            },
            AccentColor::Emerald => Self {
                is_dark: true,
                rail_bg: Color32::from_rgb(17, 24, 21),
                canvas_bg: Color32::from_rgb(11, 16, 14),
                inspector_bg: Color32::from_rgb(17, 24, 21),
                bottom_bar_bg: Color32::from_rgb(14, 20, 17),
                surface: Color32::from_rgb(21, 29, 25),
                surface_hover: Color32::from_rgb(28, 38, 33),
                surface_active: Color32::from_rgb(38, 50, 44),
                input_bg: Color32::from_rgb(28, 38, 33),
                border_subtle: Color32::from_rgb(40, 54, 47),
                border_strong: Color32::from_rgb(70, 88, 79),
                text_primary: Color32::from_rgb(227, 237, 231),
                text_secondary: Color32::from_rgb(149, 168, 158),
                text_muted: Color32::from_rgb(108, 126, 117),
                accent: Color32::from_rgb(88, 220, 160),
                accent_hover: Color32::from_rgb(116, 232, 178),
                accent_soft: Color32::from_rgb(15, 78, 53),
                accent_fg: Color32::from_rgb(0, 56, 34),
                pill_active_bg: Color32::from_rgb(15, 78, 53),
                pill_active_fg: Color32::from_rgb(183, 247, 216),
                ok: Color32::from_rgb(88, 220, 160),
                ok_soft: Color32::from_rgb(18, 59, 42),
                warn: Color32::from_rgb(251, 191, 36),
                warn_soft: Color32::from_rgba_unmultiplied(251, 191, 36, 32),
                danger: Color32::from_rgb(248, 113, 113),
                danger_soft: Color32::from_rgb(74, 28, 30),
                toggle_off: Color32::from_rgb(48, 62, 55),
            },
            AccentColor::Amber => Self {
                is_dark: true,
                rail_bg: Color32::from_rgb(25, 21, 16),
                canvas_bg: Color32::from_rgb(17, 14, 10),
                inspector_bg: Color32::from_rgb(25, 21, 16),
                bottom_bar_bg: Color32::from_rgb(21, 17, 13),
                surface: Color32::from_rgb(31, 26, 20),
                surface_hover: Color32::from_rgb(40, 34, 27),
                surface_active: Color32::from_rgb(51, 44, 35),
                input_bg: Color32::from_rgb(40, 34, 27),
                border_subtle: Color32::from_rgb(54, 46, 36),
                border_strong: Color32::from_rgb(92, 80, 66),
                text_primary: Color32::from_rgb(240, 233, 223),
                text_secondary: Color32::from_rgb(176, 163, 146),
                text_muted: Color32::from_rgb(128, 116, 100),
                accent: Color32::from_rgb(246, 189, 89),
                accent_hover: Color32::from_rgb(252, 205, 118),
                accent_soft: Color32::from_rgb(94, 62, 0),
                accent_fg: Color32::from_rgb(66, 42, 0),
                pill_active_bg: Color32::from_rgb(94, 62, 0),
                pill_active_fg: Color32::from_rgb(255, 223, 168),
                ok: Color32::from_rgb(107, 214, 155),
                ok_soft: Color32::from_rgb(24, 56, 37),
                warn: Color32::from_rgb(251, 191, 36),
                warn_soft: Color32::from_rgba_unmultiplied(251, 191, 36, 32),
                danger: Color32::from_rgb(248, 113, 113),
                danger_soft: Color32::from_rgb(74, 28, 30),
                toggle_off: Color32::from_rgb(64, 55, 45),
            },
        }
    }

    pub fn light(accent_seed: AccentColor) -> Self {
        match accent_seed {
            AccentColor::Purple => Self {
                is_dark: false,
                rail_bg: Color32::from_rgb(240, 237, 246),      // #f0edf6
                canvas_bg: Color32::from_rgb(247, 245, 251),    // #f7f5fb
                inspector_bg: Color32::from_rgb(240, 237, 246),
                bottom_bar_bg: Color32::from_rgb(233, 228, 242),
                surface: Color32::WHITE,
                surface_hover: Color32::from_rgb(233, 228, 242),
                surface_active: Color32::from_rgb(223, 216, 236),
                input_bg: Color32::from_rgb(233, 228, 242),
                border_subtle: Color32::from_rgb(212, 205, 227),
                border_strong: Color32::from_rgb(126, 118, 148),
                text_primary: Color32::from_rgb(23, 20, 33),
                text_secondary: Color32::from_rgb(88, 81, 107),
                text_muted: Color32::from_rgb(122, 115, 140),
                accent: Color32::from_rgb(91, 65, 196),         // #5b41c4
                accent_hover: Color32::from_rgb(74, 50, 168),
                accent_soft: Color32::from_rgb(232, 225, 255),  // #e8e1ff
                accent_fg: Color32::WHITE,
                pill_active_bg: Color32::from_rgb(232, 225, 255),
                pill_active_fg: Color32::from_rgb(33, 14, 105),
                ok: Color32::from_rgb(15, 138, 85),
                ok_soft: Color32::from_rgb(211, 245, 228),
                warn: Color32::from_rgb(180, 83, 9),
                warn_soft: Color32::from_rgba_unmultiplied(245, 158, 11, 28),
                danger: Color32::from_rgb(220, 38, 38),
                danger_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
                toggle_off: Color32::from_rgb(198, 191, 214),
            },
            AccentColor::Blue => Self {
                is_dark: false,
                rail_bg: Color32::from_rgb(238, 242, 248),
                canvas_bg: Color32::from_rgb(245, 247, 251),
                inspector_bg: Color32::from_rgb(238, 242, 248),
                bottom_bar_bg: Color32::from_rgb(231, 236, 244),
                surface: Color32::WHITE,
                surface_hover: Color32::from_rgb(231, 236, 244),
                surface_active: Color32::from_rgb(220, 227, 238),
                input_bg: Color32::from_rgb(231, 236, 244),
                border_subtle: Color32::from_rgb(208, 215, 227),
                border_strong: Color32::from_rgb(118, 129, 150),
                text_primary: Color32::from_rgb(20, 24, 33),
                text_secondary: Color32::from_rgb(80, 90, 108),
                text_muted: Color32::from_rgb(116, 126, 144),
                accent: Color32::from_rgb(30, 99, 214),
                accent_hover: Color32::from_rgb(24, 80, 178),
                accent_soft: Color32::from_rgb(216, 230, 255),
                accent_fg: Color32::WHITE,
                pill_active_bg: Color32::from_rgb(216, 230, 255),
                pill_active_fg: Color32::from_rgb(8, 41, 98),
                ok: Color32::from_rgb(15, 138, 85),
                ok_soft: Color32::from_rgb(211, 245, 228),
                warn: Color32::from_rgb(180, 83, 9),
                warn_soft: Color32::from_rgba_unmultiplied(245, 158, 11, 28),
                danger: Color32::from_rgb(220, 38, 38),
                danger_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
                toggle_off: Color32::from_rgb(196, 204, 218),
            },
            AccentColor::Emerald => Self {
                is_dark: false,
                rail_bg: Color32::from_rgb(235, 242, 238),
                canvas_bg: Color32::from_rgb(244, 248, 246),
                inspector_bg: Color32::from_rgb(235, 242, 238),
                bottom_bar_bg: Color32::from_rgb(226, 235, 230),
                surface: Color32::WHITE,
                surface_hover: Color32::from_rgb(226, 235, 230),
                surface_active: Color32::from_rgb(215, 227, 220),
                input_bg: Color32::from_rgb(226, 235, 230),
                border_subtle: Color32::from_rgb(203, 215, 208),
                border_strong: Color32::from_rgb(110, 130, 120),
                text_primary: Color32::from_rgb(18, 26, 22),
                text_secondary: Color32::from_rgb(74, 92, 83),
                text_muted: Color32::from_rgb(108, 126, 116),
                accent: Color32::from_rgb(13, 124, 82),
                accent_hover: Color32::from_rgb(9, 100, 66),
                accent_soft: Color32::from_rgb(200, 245, 223),
                accent_fg: Color32::WHITE,
                pill_active_bg: Color32::from_rgb(200, 245, 223),
                pill_active_fg: Color32::from_rgb(4, 51, 31),
                ok: Color32::from_rgb(13, 124, 82),
                ok_soft: Color32::from_rgb(200, 245, 223),
                warn: Color32::from_rgb(180, 83, 9),
                warn_soft: Color32::from_rgba_unmultiplied(245, 158, 11, 28),
                danger: Color32::from_rgb(220, 38, 38),
                danger_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
                toggle_off: Color32::from_rgb(190, 206, 197),
            },
            AccentColor::Amber => Self {
                is_dark: false,
                rail_bg: Color32::from_rgb(244, 238, 228),
                canvas_bg: Color32::from_rgb(250, 246, 240),
                inspector_bg: Color32::from_rgb(244, 238, 228),
                bottom_bar_bg: Color32::from_rgb(237, 229, 217),
                surface: Color32::WHITE,
                surface_hover: Color32::from_rgb(237, 229, 217),
                surface_active: Color32::from_rgb(228, 217, 202),
                input_bg: Color32::from_rgb(237, 229, 217),
                border_subtle: Color32::from_rgb(219, 208, 192),
                border_strong: Color32::from_rgb(135, 120, 101),
                text_primary: Color32::from_rgb(28, 22, 16),
                text_secondary: Color32::from_rgb(97, 84, 67),
                text_muted: Color32::from_rgb(130, 116, 98),
                accent: Color32::from_rgb(161, 92, 0),
                accent_hover: Color32::from_rgb(132, 74, 0),
                accent_soft: Color32::from_rgb(255, 223, 168),
                accent_fg: Color32::WHITE,
                pill_active_bg: Color32::from_rgb(255, 223, 168),
                pill_active_fg: Color32::from_rgb(56, 31, 0),
                ok: Color32::from_rgb(15, 138, 85),
                ok_soft: Color32::from_rgb(211, 245, 228),
                warn: Color32::from_rgb(180, 83, 9),
                warn_soft: Color32::from_rgba_unmultiplied(245, 158, 11, 28),
                danger: Color32::from_rgb(220, 38, 38),
                danger_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
                toggle_off: Color32::from_rgb(210, 198, 180),
            },
        }
    }

    pub fn resolve(pref: ThemePreference, accent: AccentColor, ctx: &egui::Context) -> Self {
        match pref {
            ThemePreference::Dark => Self::dark(accent),
            ThemePreference::Light => Self::light(accent),
            ThemePreference::System => {
                // Default to Dark M3 tonal theme if OS portal doesn't advertise light mode.
                if ctx.system_theme() == Some(egui::Theme::Light) {
                    Self::light(accent)
                } else {
                    Self::dark(accent)
                }
            }
        }
    }
}

pub fn font_regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_MEDIUM.into()))
}

pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_SEMIBOLD.into()))
}

pub fn font_bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(FONT_BOLD.into()))
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Register bundled Inter fonts (`Regular`, `Medium`, `SemiBold`, `Bold`) once at startup.
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();

    fonts.font_data.insert(
        "InterRegular".to_owned(),
        FontData::from_static(include_bytes!("../../../data/fonts/Inter-Regular.otf")).into(),
    );
    fonts.font_data.insert(
        FONT_MEDIUM.to_owned(),
        FontData::from_static(include_bytes!("../../../data/fonts/Inter-Medium.otf")).into(),
    );
    fonts.font_data.insert(
        FONT_SEMIBOLD.to_owned(),
        FontData::from_static(include_bytes!("../../../data/fonts/Inter-SemiBold.otf")).into(),
    );
    fonts.font_data.insert(
        FONT_BOLD.to_owned(),
        FontData::from_static(include_bytes!("../../../data/fonts/Inter-Bold.otf")).into(),
    );

    // Prepend Inter-Regular to Proportional so default glyphs fallback cleanly (symbols/emoji).
    if let Some(prop) = fonts.families.get_mut(&FontFamily::Proportional) {
        prop.insert(0, "InterRegular".to_owned());
    }

    let fallback_tail: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    for name in [FONT_MEDIUM, FONT_SEMIBOLD, FONT_BOLD] {
        let mut chain = vec![name.to_owned()];
        chain.extend(fallback_tail.iter().cloned());
        fonts
            .families
            .insert(FontFamily::Name(name.into()), chain);
    }

    ctx.set_fonts(fonts);
}

/// Apply our Obsidian/Light Studio Blue palette to egui's global visuals & spacing.
pub fn apply_egui_style(ctx: &egui::Context, p: &Palette) {
    let mut visuals = if p.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    visuals.panel_fill = p.canvas_bg;
    visuals.window_fill = p.surface;
    visuals.extreme_bg_color = p.input_bg;
    visuals.faint_bg_color = p.surface;
    visuals.override_text_color = Some(p.text_primary);
    visuals.selection.bg_fill = p.accent_soft;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.hyperlink_color = p.accent;
    visuals.warn_fg_color = p.warn;
    visuals.error_fg_color = p.danger;

    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0, p.border_strong);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [0, 8],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if p.is_dark { 110 } else { 32 }),
    };

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_secondary);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(8);

    visuals.widgets.inactive.bg_fill = p.surface;
    visuals.widgets.inactive.weak_bg_fill = p.surface;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, p.border_subtle);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(8);

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, p.border_strong);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(8);

    visuals.widgets.active.bg_fill = p.surface_active;
    visuals.widgets.active.weak_bg_fill = p.surface_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.active.corner_radius = CornerRadius::same(8);

    visuals.widgets.open.bg_fill = p.surface_hover;
    visuals.widgets.open.weak_bg_fill = p.surface_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.text_primary);
    visuals.widgets.open.corner_radius = CornerRadius::same(8);

    let mut style = (*ctx.global_style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style.spacing.window_margin = Margin::same(18);
    style.spacing.interact_size = egui::vec2(32.0, 28.0);
    style.spacing.scroll = egui::style::ScrollStyle::floating();
    style.interaction.tooltip_delay = 0.35;

    ctx.set_global_style(style);
}
