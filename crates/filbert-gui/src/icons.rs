//! Crisp Lucide-style thin-stroke vector icon painter (`1.65px` optical stroke)
//! plus the geometric Filbert blue folder-with-hazelnut brand emblem.
//!
//! All coordinates live on a clean 24×24 virtual grid scaled cleanly to any DPI.

use egui::{Color32, CornerRadius, Painter, Pos2, Rect, Shape, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Zap,
    Clock,
    Trash,
    Folder,
    Sparkles,
    Image,
    FileText,
    Settings,
    Plus,
    Check,
    X,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    ChevronLeft,
    Paperclip,
    ArrowDown,
    Shield,
    Copy,
    RefreshCw,
    Upload,
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
}

fn pt(rect: Rect, x: f32, y: f32) -> Pos2 {
    Pos2::new(
        rect.left() + (x / 24.0) * rect.width(),
        rect.top() + (y / 24.0) * rect.height(),
    )
}

fn poly(painter: &Painter, rect: Rect, coords: &[(f32, f32)], closed: bool, stroke: Stroke) {
    let pts: Vec<Pos2> = coords.iter().map(|&(x, y)| pt(rect, x, y)).collect();
    if closed {
        painter.add(Shape::closed_line(pts, stroke));
    } else {
        painter.add(Shape::line(pts, stroke));
    }
}

fn seg(painter: &Painter, rect: Rect, x1: f32, y1: f32, x2: f32, y2: f32, stroke: Stroke) {
    painter.line_segment([pt(rect, x1, y1), pt(rect, x2, y2)], stroke);
}

/// Draw the geometric Filbert app icon (accent folder with tonal hazelnut silhouette).
pub fn draw_filbert_logo(painter: &Painter, rect: Rect, accent: Color32) {
    let s = rect.width() / 24.0;
    // Folder tab
    let tab = Rect::from_min_max(pt(rect, 2.0, 4.0), pt(rect, 10.5, 9.0));
    painter.rect_filled(tab, CornerRadius::same((2.5 * s).round() as u8), accent);
    // Main folder body
    let body = Rect::from_min_max(pt(rect, 2.0, 7.0), pt(rect, 22.0, 20.5));
    painter.rect_filled(body, CornerRadius::same((3.5 * s).round() as u8), accent);
    // Subtle top sheen line
    seg(
        painter,
        rect,
        3.5,
        8.2,
        20.5,
        8.2,
        Stroke::new(1.0 * s, Color32::from_rgba_unmultiplied(255, 255, 255, 60)),
    );
    // Stylized tonal hazelnut body derived from active accent palette
    let tint = |white_weight: f32| -> Color32 {
        let r = (accent.r() as f32 * (1.0 - white_weight) + 255.0 * white_weight).round() as u8;
        let g = (accent.g() as f32 * (1.0 - white_weight) + 255.0 * white_weight).round() as u8;
        let b = (accent.b() as f32 * (1.0 - white_weight) + 255.0 * white_weight).round() as u8;
        Color32::from_rgb(r, g, b)
    };
    let nut_fill = tint(0.86);
    let cap_fill = tint(0.68);
    painter.circle_filled(pt(rect, 12.0, 14.3), 3.6 * s, nut_fill);
    let cap_pts = vec![
        pt(rect, 8.2, 13.0),
        pt(rect, 9.4, 10.8),
        pt(rect, 12.0, 10.2),
        pt(rect, 14.6, 10.8),
        pt(rect, 15.8, 13.0),
    ];
    painter.add(Shape::convex_polygon(cap_pts, cap_fill, Stroke::NONE));
    // Stem
    poly(
        painter,
        rect,
        &[(12.0, 10.2), (12.2, 9.0), (13.3, 8.4)],
        false,
        Stroke::new(1.3 * s, nut_fill),
    );
}

/// Draw a Lucide-style crisp vector icon inside `rect`.
pub fn draw_icon(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let w = (rect.width() / 16.0).clamp(0.85, 1.45) * 1.55;
    let stroke = Stroke::new(w, color);

    match icon {
        Icon::Zap => {
            poly(
                painter,
                rect,
                &[
                    (13.0, 2.0),
                    (4.0, 14.0),
                    (12.0, 14.0),
                    (11.0, 22.0),
                    (20.0, 10.0),
                    (12.0, 10.0),
                ],
                true,
                stroke,
            );
        }
        Icon::Clock => {
            painter.circle_stroke(pt(rect, 12.0, 12.0), rect.width() * (9.0 / 24.0), stroke);
            poly(painter, rect, &[(12.0, 7.0), (12.0, 12.0), (15.5, 14.0)], false, stroke);
        }
        Icon::Trash => {
            seg(painter, rect, 3.5, 6.0, 20.5, 6.0, stroke);
            poly(
                painter,
                rect,
                &[(8.5, 6.0), (8.5, 3.5), (15.5, 3.5), (15.5, 6.0)],
                false,
                stroke,
            );
            poly(
                painter,
                rect,
                &[(5.5, 6.0), (6.5, 20.0), (17.5, 20.0), (18.5, 6.0)],
                false,
                stroke,
            );
            seg(painter, rect, 10.0, 10.0, 10.0, 16.0, stroke);
            seg(painter, rect, 14.0, 10.0, 14.0, 16.0, stroke);
        }
        Icon::Folder => {
            poly(
                painter,
                rect,
                &[
                    (3.0, 6.0),
                    (3.0, 19.0),
                    (21.0, 19.0),
                    (21.0, 8.0),
                    (12.0, 8.0),
                    (9.5, 5.0),
                    (3.0, 5.0),
                ],
                true,
                stroke,
            );
        }
        Icon::Sparkles => {
            // Crisp 4-point star + small accent sparkle
            poly(
                painter,
                rect,
                &[
                    (11.5, 2.5),
                    (13.6, 8.8),
                    (20.0, 11.0),
                    (13.6, 13.2),
                    (11.5, 19.5),
                    (9.4, 13.2),
                    (3.0, 11.0),
                    (9.4, 8.8),
                ],
                true,
                stroke,
            );
            seg(painter, rect, 19.0, 4.0, 19.0, 7.0, stroke);
            seg(painter, rect, 17.5, 5.5, 20.5, 5.5, stroke);
        }
        Icon::Image => {
            let r = Rect::from_min_max(pt(rect, 3.0, 4.0), pt(rect, 21.0, 20.0));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.circle_stroke(pt(rect, 8.5, 9.5), rect.width() * (1.7 / 24.0), stroke);
            poly(
                painter,
                rect,
                &[(4.0, 19.0), (9.5, 13.5), (13.0, 16.5), (16.5, 12.0), (20.5, 17.0)],
                false,
                stroke,
            );
        }
        Icon::FileText => {
            poly(
                painter,
                rect,
                &[
                    (6.0, 3.0),
                    (14.5, 3.0),
                    (19.0, 7.5),
                    (19.0, 21.0),
                    (6.0, 21.0),
                ],
                true,
                stroke,
            );
            poly(painter, rect, &[(14.5, 3.0), (14.5, 7.5), (19.0, 7.5)], false, stroke);
            seg(painter, rect, 9.0, 12.0, 16.0, 12.0, stroke);
            seg(painter, rect, 9.0, 16.0, 14.5, 16.0, stroke);
        }
        Icon::Settings => {
            painter.circle_stroke(pt(rect, 12.0, 12.0), rect.width() * (3.2 / 24.0), stroke);
            painter.circle_stroke(pt(rect, 12.0, 12.0), rect.width() * (7.2 / 24.0), stroke);
            for deg in [0.0_f32, 45.0, 90.0, 135.0, 180.0, 225.0, 270.0, 315.0] {
                let rad = deg.to_radians();
                let x1 = 12.0 + 7.2 * rad.cos();
                let y1 = 12.0 + 7.2 * rad.sin();
                let x2 = 12.0 + 9.6 * rad.cos();
                let y2 = 12.0 + 9.6 * rad.sin();
                seg(painter, rect, x1, y1, x2, y2, stroke);
            }
        }
        Icon::Plus => {
            seg(painter, rect, 12.0, 5.0, 12.0, 19.0, stroke);
            seg(painter, rect, 5.0, 12.0, 19.0, 12.0, stroke);
        }
        Icon::Check => {
            poly(painter, rect, &[(4.5, 12.5), (9.5, 17.5), (19.5, 6.5)], false, stroke);
        }
        Icon::X => {
            seg(painter, rect, 6.0, 6.0, 18.0, 18.0, stroke);
            seg(painter, rect, 18.0, 6.0, 6.0, 18.0, stroke);
        }
        Icon::ChevronRight => {
            poly(painter, rect, &[(9.0, 6.0), (15.0, 12.0), (9.0, 18.0)], false, stroke);
        }
        Icon::ChevronDown => {
            poly(painter, rect, &[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)], false, stroke);
        }
        Icon::ChevronUp => {
            poly(painter, rect, &[(6.0, 15.0), (12.0, 9.0), (18.0, 15.0)], false, stroke);
        }
        Icon::ChevronLeft => {
            poly(painter, rect, &[(15.0, 6.0), (9.0, 12.0), (15.0, 18.0)], false, stroke);
        }
        Icon::Paperclip => {
            poly(
                painter,
                rect,
                &[
                    (19.0, 11.5),
                    (11.0, 19.5),
                    (8.0, 20.2),
                    (5.2, 18.0),
                    (5.2, 14.8),
                    (13.8, 6.2),
                    (16.2, 5.5),
                    (18.0, 7.2),
                    (17.5, 9.8),
                    (10.0, 17.3),
                    (8.4, 16.0),
                    (14.8, 9.6),
                ],
                false,
                stroke,
            );
        }
        Icon::ArrowDown => {
            seg(painter, rect, 12.0, 5.0, 12.0, 19.0, stroke);
            poly(painter, rect, &[(6.5, 13.0), (12.0, 19.0), (17.5, 13.0)], false, stroke);
        }
        Icon::Shield => {
            poly(
                painter,
                rect,
                &[
                    (12.0, 3.0),
                    (19.5, 6.0),
                    (19.5, 12.0),
                    (17.5, 17.0),
                    (12.0, 21.0),
                    (6.5, 17.0),
                    (4.5, 12.0),
                    (4.5, 6.0),
                ],
                true,
                stroke,
            );
        }
        Icon::Copy => {
            let front = Rect::from_min_max(pt(rect, 9.0, 9.0), pt(rect, 20.0, 20.0));
            painter.rect_stroke(front, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            poly(
                painter,
                rect,
                &[(6.0, 15.0), (4.0, 15.0), (4.0, 4.0), (15.0, 4.0), (15.0, 6.0)],
                false,
                stroke,
            );
        }
        Icon::RefreshCw => {
            let mut a1 = Vec::new();
            for step in 0..=10 {
                let deg = -165.0 + step as f32 * 15.0;
                let r = deg.to_radians();
                a1.push(pt(rect, 12.0 + 7.5 * r.cos(), 12.0 + 7.5 * r.sin()));
            }
            painter.add(Shape::line(a1, stroke));
            poly(painter, rect, &[(16.5, 6.0), (20.0, 10.0), (15.0, 10.5)], false, stroke);

            let mut a2 = Vec::new();
            for step in 0..=10 {
                let deg = 15.0 + step as f32 * 15.0;
                let r = deg.to_radians();
                a2.push(pt(rect, 12.0 + 7.5 * r.cos(), 12.0 + 7.5 * r.sin()));
            }
            painter.add(Shape::line(a2, stroke));
            poly(painter, rect, &[(7.5, 18.0), (4.0, 14.0), (9.0, 13.5)], false, stroke);
        }
        Icon::Upload => {
            seg(painter, rect, 12.0, 15.5, 12.0, 4.5, stroke);
            poly(painter, rect, &[(7.5, 9.0), (12.0, 4.5), (16.5, 9.0)], false, stroke);
            poly(
                painter,
                rect,
                &[(4.0, 15.0), (4.0, 19.5), (20.0, 19.5), (20.0, 15.0)],
                false,
                stroke,
            );
        }
        Icon::WindowMinimize => {
            seg(painter, rect, 5.0, 12.0, 19.0, 12.0, stroke);
        }
        Icon::WindowMaximize => {
            let r = Rect::from_min_max(pt(rect, 5.0, 5.0), pt(rect, 19.0, 19.0));
            painter.rect_stroke(r, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
        }
        Icon::WindowRestore => {
            let front = Rect::from_min_max(pt(rect, 4.5, 7.5), pt(rect, 16.0, 19.0));
            painter.rect_stroke(front, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
            poly(
                painter,
                rect,
                &[(8.5, 7.5), (8.5, 4.5), (19.5, 4.5), (19.5, 15.5), (16.0, 15.5)],
                false,
                stroke,
            );
        }
    }
}

/// Allocate an inline icon widget cleanly in any `egui::Ui`.
pub fn icon_widget(ui: &mut egui::Ui, icon: Icon, size: f32, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        draw_icon(ui.painter(), rect, icon, color);
    }
    resp
}

/// Generate a crisp 64×64 RGBA Iris Violet folder-with-hazelnut icon for the OS taskbar / dock.
pub fn filbert_window_icon() -> egui::IconData {
    let size = 64u32;
    let ss = 2u32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];

    let in_rounded_rect = |px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32| -> bool {
        if px < x0 || px > x1 || py < y0 || py > y1 {
            return false;
        }
        let cx = px.clamp(x0 + r, x1 - r);
        let cy = py.clamp(y0 + r, y1 - r);
        let dx = px - cx;
        let dy = py - cy;
        (dx * dx + dy * dy) <= r * r
    };

    for y in 0..size {
        for x in 0..size {
            let mut sum_a = 0.0f32;
            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;

            for sy in 0..ss {
                for sx in 0..ss {
                    let px = x as f32 + (sx as f32 + 0.5) / ss as f32;
                    let py = y as f32 + (sy as f32 + 0.5) / ss as f32;

                    let in_tab = in_rounded_rect(px, py, 6.0, 10.0, 29.0, 24.0, 6.0);
                    let in_body = in_rounded_rect(px, py, 6.0, 18.0, 58.0, 54.0, 8.0);
                    if !(in_tab || in_body) {
                        continue;
                    }

                    // Iris Violet #7c5cff with darker #6848e8 folder tab & subtle top sheen
                    let mut col = if in_tab && py < 19.0 {
                        [104.0, 72.0, 232.0]
                    } else if py < 20.5 {
                        [146.0, 118.0, 255.0]
                    } else {
                        [124.0, 92.0, 255.0]
                    };

                    // Centered pale lavender hazelnut silhouette
                    let nx = (px - 32.0) / 10.5;
                    let ny = (py - 37.5) / 11.5;
                    if nx * nx + ny * ny <= 1.0 {
                        col = if py < 32.5 {
                            [210.0, 198.0, 255.0]
                        } else {
                            [245.0, 242.0, 255.0]
                        };
                    }

                    sum_a += 1.0;
                    sum_r += col[0];
                    sum_g += col[1];
                    sum_b += col[2];
                }
            }

            if sum_a > 0.0 {
                let total = (ss * ss) as f32;
                let idx = ((y * size + x) * 4) as usize;
                rgba[idx] = (sum_r / sum_a).round() as u8;
                rgba[idx + 1] = (sum_g / sum_a).round() as u8;
                rgba[idx + 2] = (sum_b / sum_a).round() as u8;
                rgba[idx + 3] = ((sum_a / total) * 255.0).round() as u8;
            }
        }
    }

    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

