//! Precision custom egui widgets matching the Obsidian + Studio Blue design language.

use crate::icons::{draw_icon, Icon};
use crate::theme::{font_medium, font_regular, font_semibold, Palette};
use egui::{Align2, Color32, CornerRadius, CursorIcon, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};

/// Sleek 34×19px animated pill toggle using Option A's Studio Blue when enabled.
pub fn slim_toggle(ui: &mut Ui, on: &mut bool, p: &Palette) -> Response {
    let desired = Vec2::new(34.0, 19.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(resp.id, *on);
        let bg = Color32::from_rgb(
            lerp_u8(p.toggle_off.r(), p.accent.r(), how_on),
            lerp_u8(p.toggle_off.g(), p.accent.g(), how_on),
            lerp_u8(p.toggle_off.b(), p.accent.b(), how_on),
        );
        let radius = rect.height() * 0.5;
        ui.painter()
            .rect_filled(rect, CornerRadius::same(radius as u8), bg);

        let knob_r = (rect.height() - 4.0) * 0.5;
        let cx = egui::lerp((rect.left() + 2.0 + knob_r)..=(rect.right() - 2.0 - knob_r), how_on);
        let center = Pos2::new(cx, rect.center().y);
        ui.painter().circle_filled(center, knob_r, Color32::WHITE);
    }

    resp
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t).round().clamp(0.0, 255.0) as u8
}

/// Spotifast-style high-contrast pill button (pure white in dark mode when active).
pub fn pill_button(ui: &mut Ui, label: &str, active: bool, p: &Palette) -> Response {
    let font = if active { font_semibold(12.0) } else { font_medium(12.0) };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, Color32::WHITE);
    let size = Vec2::new(galley.size().x + 22.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let (bg, fg) = if active {
            (p.pill_active_bg, p.pill_active_fg)
        } else if resp.hovered() {
            (p.surface_hover, p.text_primary)
        } else {
            (p.surface, p.text_secondary)
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(13), bg);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            if active { font_semibold(12.0) } else { font_medium(12.0) },
            fg,
        );
    }
    resp
}

/// Segmented pill tab inside the Inspector header (`Inspector` · `Preview` · `Advanced`).
pub fn seg_tab_button(ui: &mut Ui, label: &str, active: bool, width: f32, p: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let (bg, fg) = if active {
            (p.surface_active, p.text_primary)
        } else if resp.hovered() {
            (p.surface_hover, p.text_primary)
        } else {
            (Color32::TRANSPARENT, p.text_secondary)
        };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            if active { font_semibold(12.0) } else { font_medium(12.0) },
            fg,
        );
    }
    resp
}

/// Studio Blue primary action button (`+ New`, `Enable Automation`, `Save`).
pub fn primary_button(ui: &mut Ui, label: &str, p: &Palette) -> Response {
    let font = font_semibold(12.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), p.accent_fg);
    let size = Vec2::new((galley.size().x + 24.0).max(68.0), 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let bg = if resp.is_pointer_button_down_on() {
            p.accent
        } else if resp.hovered() {
            p.accent_hover
        } else {
            p.accent
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font,
            p.accent_fg,
        );
    }
    resp
}

/// Clean subtle surface button (`Run Now`, `Cancel`, `Choose File…`).
pub fn subtle_button(ui: &mut Ui, label: &str, p: &Palette) -> Response {
    let font = font_medium(12.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), p.text_primary);
    let size = Vec2::new((galley.size().x + 22.0).max(58.0), 29.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() { p.surface_hover } else { p.surface };
        ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(1.0, if resp.hovered() { p.border_strong } else { p.border_subtle }),
            StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font,
            p.text_primary,
        );
    }
    resp
}

/// Clean subtle surface button with a crisp vector icon (`Refine`, `Test AI`).
pub fn icon_subtle_button(ui: &mut Ui, icon: Icon, label: &str, p: &Palette) -> Response {
    let font = font_medium(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), p.text_primary);
    let icon_sz = 13.5;
    let gap = 6.0;
    let content_w = icon_sz + gap + galley.size().x;
    let size = Vec2::new((content_w + 22.0).max(74.0), 29.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() { p.surface_hover } else { p.surface };
        ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(8),
            Stroke::new(
                1.0,
                if resp.hovered() {
                    p.border_strong
                } else {
                    p.border_subtle
                },
            ),
            StrokeKind::Inside,
        );
        let start_x = rect.center().x - content_w * 0.5;
        let icon_rect = Rect::from_center_size(
            Pos2::new(start_x + icon_sz * 0.5, rect.center().y),
            Vec2::splat(icon_sz),
        );
        draw_icon(ui.painter(), icon_rect, icon, p.accent);
        ui.painter().text(
            Pos2::new(start_x + icon_sz + gap, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            p.text_primary,
        );
    }
    resp
}

/// Primary Studio Blue action button with a leading crisp vector icon.
pub fn icon_primary_button(ui: &mut Ui, icon: Icon, label: &str, p: &Palette) -> Response {
    let font = font_semibold(12.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), p.accent_fg);
    let icon_sz = 13.5;
    let gap = 6.0;
    let content_w = icon_sz + gap + galley.size().x;
    let size = Vec2::new((content_w + 26.0).max(86.0), 30.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() {
            p.accent_hover
        } else {
            p.accent
        };
        ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
        let start_x = rect.center().x - content_w * 0.5;
        let icon_rect = Rect::from_center_size(
            Pos2::new(start_x + icon_sz * 0.5, rect.center().y),
            Vec2::splat(icon_sz),
        );
        draw_icon(ui.painter(), icon_rect, icon, p.accent_fg);
        ui.painter().text(
            Pos2::new(start_x + icon_sz + gap, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            p.accent_fg,
        );
    }
    resp
}

/// Subtle destructive text/surface button (`Delete`).
pub fn danger_subtle_button(ui: &mut Ui, label: &str, p: &Palette) -> Response {
    let font = font_medium(12.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), p.danger);
    let size = Vec2::new(galley.size().x + 20.0, 29.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() { p.danger_soft } else { Color32::TRANSPARENT };
        if bg != Color32::TRANSPARENT {
            ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
        }
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            label,
            font,
            if resp.hovered() { p.danger } else { p.text_secondary },
        );
    }
    resp
}

/// Clean icon-only ghost button with subtle hover fill.
pub fn icon_button(
    ui: &mut Ui,
    icon: Icon,
    box_size: f32,
    icon_size: f32,
    tooltip: &str,
    p: &Palette,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(box_size), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(7), p.surface_hover);
        }
        let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_size));
        draw_icon(
            ui.painter(),
            icon_rect,
            icon,
            if resp.hovered() { p.text_primary } else { p.text_secondary },
        );
    }
    if !tooltip.is_empty() {
        resp.on_hover_text(tooltip)
    } else {
        resp
    }
}

/// Circular CSD window control button (`–`, `□`, `×`) matching Spotifast & GNOME Files.
pub fn window_control_button(
    ui: &mut Ui,
    icon: Icon,
    is_close: bool,
    tooltip: &str,
    p: &Palette,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if ui.is_rect_visible(rect) {
        let bg = if resp.hovered() {
            if is_close {
                p.danger
            } else {
                p.surface_active
            }
        } else {
            p.surface
        };
        let fg = if resp.hovered() && is_close {
            Color32::WHITE
        } else if resp.hovered() {
            p.text_primary
        } else {
            p.text_secondary
        };
        ui.painter()
            .circle_filled(rect.center(), rect.width() * 0.5, bg);
        let c = rect.center();
        let cx = c.x.round();
        let cy = c.y.round();
        let stroke = Stroke::new(1.35, fg);
        match icon {
            Icon::WindowMinimize => {
                ui.painter()
                    .line_segment([Pos2::new(cx - 4.0, cy), Pos2::new(cx + 4.0, cy)], stroke);
            }
            Icon::WindowMaximize => {
                let sq = Rect::from_min_max(
                    Pos2::new(cx - 4.0, cy - 4.0),
                    Pos2::new(cx + 4.0, cy + 4.0),
                );
                ui.painter()
                    .rect_stroke(sq, CornerRadius::same(1), stroke, StrokeKind::Inside);
            }
            Icon::WindowRestore => {
                let front = Rect::from_min_max(
                    Pos2::new(cx - 4.0, cy - 2.0),
                    Pos2::new(cx + 2.0, cy + 4.0),
                );
                ui.painter()
                    .rect_stroke(front, CornerRadius::same(1), stroke, StrokeKind::Inside);
                ui.painter().add(egui::Shape::line(
                    vec![
                        Pos2::new(cx - 2.0, cy - 2.0),
                        Pos2::new(cx - 2.0, cy - 4.0),
                        Pos2::new(cx + 4.0, cy - 4.0),
                        Pos2::new(cx + 4.0, cy + 2.0),
                        Pos2::new(cx + 2.0, cy + 2.0),
                    ],
                    stroke,
                ));
            }
            Icon::X => {
                ui.painter().line_segment(
                    [Pos2::new(cx - 3.5, cy - 3.5), Pos2::new(cx + 3.5, cy + 3.5)],
                    stroke,
                );
                ui.painter().line_segment(
                    [Pos2::new(cx + 3.5, cy - 3.5), Pos2::new(cx - 3.5, cy + 3.5)],
                    stroke,
                );
            }
            other => {
                let icon_rect = Rect::from_center_size(c, Vec2::splat(12.0));
                draw_icon(ui.painter(), icon_rect, other, fg);
            }
        }
    }
    resp.on_hover_text(tooltip)
}

/// Understated interactive token chip inside the Inspector (zero rainbow soup!).
pub fn token_chip(ui: &mut Ui, label: &str, accent: bool, p: &Palette) -> Response {
    let font = font_medium(12.0);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), p.text_primary);
    let size = Vec2::new(galley.size().x + 18.0, 26.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        let (bg, border, fg) = if accent {
            (
                p.accent_soft,
                Stroke::new(1.0, if resp.hovered() { p.accent } else { Color32::TRANSPARENT }),
                p.accent,
            )
        } else {
            (
                if resp.hovered() { p.surface_hover } else { p.surface },
                Stroke::new(1.0, if resp.hovered() { p.border_strong } else { p.border_subtle }),
                p.text_primary,
            )
        };
        ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
        if border.width > 0.0 && border.color != Color32::TRANSPARENT {
            ui.painter()
                .rect_stroke(rect, CornerRadius::same(7), border, StrokeKind::Inside);
        }
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    }
    resp
}

/// Quiet metadata badge (`10.5px`, subtle surface fill).
pub fn quiet_badge(ui: &mut Ui, label: &str, fg: Color32, bg: Color32) {
    let font = font_medium(10.5);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), fg);
    let size = Vec2::new(galley.size().x + 12.0, 19.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
        ui.painter()
            .text(rect.center(), Align2::CENTER_CENTER, label, font, fg);
    }
}

/// Uppercase muted section heading (`FOLDERS`, `LIVE FILE MATCH`, etc.).
pub fn section_heading(ui: &mut Ui, title: &str, p: &Palette) {
    ui.label(
        egui::RichText::new(title)
            .font(font_semibold(10.5))
            .color(p.text_muted),
    );
}

/// Draw a sleek left-rail top-level navigation row (`Automations`, `Activity`, `Cleanup`).
pub fn rail_nav_row(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    count: Option<usize>,
    active: bool,
    p: &Palette,
) -> Response {
    rail_row_impl(ui, icon, label, count, active, true, p)
}

/// Draw a quieter left-rail folder filter row (uses soft highlight + accent icon, no duplicate bar).
pub fn rail_folder_row(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    count: Option<usize>,
    active: bool,
    p: &Palette,
) -> Response {
    rail_row_impl(ui, icon, label, count, active, false, p)
}

fn rail_row_impl(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    count: Option<usize>,
    active: bool,
    show_accent_bar: bool,
    p: &Palette,
) -> Response {
    let avail_w = ui.available_width().max(120.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 31.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);

    if ui.is_rect_visible(rect) {
        if active {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.surface);
            if show_accent_bar {
                // Crisp Studio Blue 2.5px left accent indicator bar
                let bar = Rect::from_min_size(
                    Pos2::new(rect.left() + 1.0, rect.top() + 7.0),
                    Vec2::new(2.5, rect.height() - 14.0),
                );
                ui.painter()
                    .rect_filled(bar, CornerRadius::same(2), p.accent);
            }
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(8), p.surface_hover);
        }

        let icon_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 18.0, rect.center().y),
            Vec2::splat(15.0),
        );
        let icon_col = if active {
            if show_accent_bar {
                p.text_primary
            } else {
                p.accent
            }
        } else {
            p.text_secondary
        };
        draw_icon(ui.painter(), icon_rect, icon, icon_col);

        let text_col = if active { p.text_primary } else { p.text_secondary };
        let font = if active { font_semibold(13.0) } else { font_regular(13.0) };
        ui.painter().text(
            Pos2::new(rect.left() + 34.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font,
            text_col,
        );

        if let Some(n) = count {
            ui.painter().text(
                Pos2::new(rect.right() - 10.0, rect.center().y),
                Align2::RIGHT_CENTER,
                n.to_string(),
                font_regular(11.5),
                p.text_muted,
            );
        }
    }

    resp
}
