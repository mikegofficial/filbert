//! Filbert v3 Design System — Obsidian Matte (Spotifast) + Studio Blue (gnifski) tokens.
//!
//! Strict visual discipline:
//! - 3 tonal surface layers (rail, canvas, inspector/surface) instead of borders everywhere
//! - Single primary accent: Studio Blue (`#2e7cf6` dark / `#2563eb` light)
//! - Semantic emerald (`#22c55e`) reserved strictly for live watcher dots & match badges
//! - Bundled Inter static weights (Regular, Medium, SemiBold, Bold)

use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, Visuals};
use filbert_core::config::ThemePreference;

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

impl Palette {
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            rail_bg: Color32::from_rgb(13, 14, 17),       // #0d0e11
            canvas_bg: Color32::from_rgb(19, 21, 25),     // #131519
            inspector_bg: Color32::from_rgb(16, 18, 22),  // #101216
            bottom_bar_bg: Color32::from_rgb(10, 11, 14), // #0a0b0e
            surface: Color32::from_rgb(27, 30, 37),       // #1b1e25
            surface_hover: Color32::from_rgb(34, 38, 47), // #22262f
            surface_active: Color32::from_rgb(39, 44, 55),// #272c37
            input_bg: Color32::from_rgb(24, 27, 34),      // #181b22
            border_subtle: Color32::from_rgb(33, 37, 46),
            border_strong: Color32::from_rgb(52, 58, 71),
            text_primary: Color32::from_rgb(245, 247, 250),   // #f5f7fa
            text_secondary: Color32::from_rgb(152, 161, 178), // #98a1b2
            text_muted: Color32::from_rgb(102, 112, 128),     // #667080
            // Option A Studio Blue!
            accent: Color32::from_rgb(46, 124, 246),          // #2e7cf6
            accent_hover: Color32::from_rgb(72, 143, 255),    // #488fff
            accent_soft: Color32::from_rgba_unmultiplied(46, 124, 246, 38),
            accent_fg: Color32::WHITE,
            // Spotifast high-contrast active pill
            pill_active_bg: Color32::from_rgb(245, 247, 250),
            pill_active_fg: Color32::from_rgb(13, 14, 17),
            // Semantic accents (used sparingly: live dot, match badge, warnings)
            ok: Color32::from_rgb(52, 211, 153),
            ok_soft: Color32::from_rgba_unmultiplied(52, 211, 153, 32),
            warn: Color32::from_rgb(251, 191, 36),
            warn_soft: Color32::from_rgba_unmultiplied(251, 191, 36, 32),
            danger: Color32::from_rgb(244, 63, 94),
            danger_soft: Color32::from_rgba_unmultiplied(244, 63, 94, 34),
            toggle_off: Color32::from_rgb(48, 53, 64),
        }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            rail_bg: Color32::from_rgb(242, 243, 246),      // #f2f3f6
            canvas_bg: Color32::from_rgb(250, 250, 252),    // #fafafc
            inspector_bg: Color32::from_rgb(245, 246, 249), // #f5f6f9
            bottom_bar_bg: Color32::from_rgb(238, 240, 245),// #eef0f5
            surface: Color32::from_rgb(255, 255, 255),
            surface_hover: Color32::from_rgb(240, 242, 246),
            surface_active: Color32::from_rgb(234, 238, 246),
            input_bg: Color32::from_rgb(238, 240, 245),
            border_subtle: Color32::from_rgb(228, 231, 238),
            border_strong: Color32::from_rgb(203, 209, 222),
            text_primary: Color32::from_rgb(15, 17, 21),
            text_secondary: Color32::from_rgb(75, 85, 99),
            text_muted: Color32::from_rgb(118, 127, 142),
            accent: Color32::from_rgb(37, 99, 235),         // #2563eb
            accent_hover: Color32::from_rgb(29, 78, 216),
            accent_soft: Color32::from_rgba_unmultiplied(37, 99, 235, 26),
            accent_fg: Color32::WHITE,
            pill_active_bg: Color32::from_rgb(15, 17, 21),
            pill_active_fg: Color32::WHITE,
            ok: Color32::from_rgb(5, 150, 105),
            ok_soft: Color32::from_rgba_unmultiplied(5, 150, 105, 26),
            warn: Color32::from_rgb(180, 83, 9),
            warn_soft: Color32::from_rgba_unmultiplied(245, 158, 11, 28),
            danger: Color32::from_rgb(220, 38, 38),
            danger_soft: Color32::from_rgba_unmultiplied(220, 38, 38, 24),
            toggle_off: Color32::from_rgb(203, 213, 225),
        }
    }

    pub fn resolve(pref: ThemePreference, ctx: &egui::Context) -> Self {
        match pref {
            ThemePreference::Dark => Self::dark(),
            ThemePreference::Light => Self::light(),
            ThemePreference::System => {
                // Default to Obsidian Dark if OS portal doesn't advertise light mode.
                if ctx.system_theme() == Some(egui::Theme::Light) {
                    Self::light()
                } else {
                    Self::dark()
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
