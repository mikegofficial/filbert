//! FreeDesktop `org.kde.StatusNotifierItem` menu-bar / system tray indicator for `filbert-daemon`.
//!
//! Keeps Filbert visible in the top menu bar (like Hazel on macOS) whenever the background watcher
//! is running, even when the GUI window is closed. Degrades cleanly on headless/SSH systems without
//! a D-Bus session bus, and uses `assume_sni_available(true)` so it registers automatically even if
//! the desktop tray host (`StatusNotifierWatcher`) starts after `filbert-daemon`.

use crate::{execute_folder_sweep, DaemonContext, SHUTDOWN};
use filbert_core::actions::send_notification;
use filbert_core::store::ActivityEntry;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, MenuItem, StandardItem, Submenu};
use ksni::{Category, Icon, Status, ToolTip, Tray};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

/// Manages the lifecycle of the D-Bus `StatusNotifierItem` tray icon.
pub(crate) struct TrayManager {
    handle: Mutex<Option<Handle<FilbertTray>>>,
    spawn_failed_logged: AtomicBool,
}

impl TrayManager {
    pub(crate) fn new() -> Self {
        Self {
            handle: Mutex::new(None),
            spawn_failed_logged: AtomicBool::new(false),
        }
    }

    /// Spawn or tear down the menu-bar icon to match `config.settings.show_tray_icon`.
    pub(crate) fn sync(&self, ctx: &Arc<DaemonContext>) {
        let want_tray = ctx.shared.lock().unwrap().config.settings.show_tray_icon;
        let mut slot = self.handle.lock().unwrap();

        if want_tray {
            if slot.is_none() && !self.spawn_failed_logged.load(Ordering::SeqCst) {
                let tray = FilbertTray {
                    ctx: Arc::clone(ctx),
                };
                match tray.assume_sni_available(true).spawn() {
                    Ok(h) => {
                        *slot = Some(h);
                    }
                    Err(e) => {
                        self.spawn_failed_logged.store(true, Ordering::SeqCst);
                        eprintln!(
                            "filbert-daemon: menu-bar tray unavailable ({e}); continuing headless"
                        );
                    }
                }
            }
        } else if let Some(h) = slot.take() {
            // Reset failure latch so toggling the setting back on retries spawning.
            self.spawn_failed_logged.store(false, Ordering::SeqCst);
            let _ = h.shutdown();
        }
    }

    /// Push updated tooltip, status badge dot, and menu state to D-Bus.
    ///
    /// IMPORTANT: Must NEVER be called synchronously from inside a `ksni::Tray` method or menu
    /// callback (`ksni` auto-refreshes after every non-default callback and panics on re-entrant
    /// `Handle::update`).
    pub(crate) fn refresh(&self) {
        if let Some(h) = self.handle.lock().unwrap().as_ref() {
            let _ = h.update(|_| {});
        }
    }

    /// Unregister the tray icon cleanly on daemon exit.
    pub(crate) fn shutdown(&self) {
        if let Some(h) = self.handle.lock().unwrap().take() {
            let _ = h.shutdown();
        }
    }
}

pub(crate) struct FilbertTray {
    ctx: Arc<DaemonContext>,
}

struct TraySnapshot {
    paused: bool,
    watched_folders: usize,
    active_rules: usize,
    total_organized: u64,
    session_actions: u64,
    recent_activity: Vec<ActivityEntry>,
}

impl FilbertTray {
    fn snapshot(&self) -> TraySnapshot {
        let guard = self.ctx.shared.lock().unwrap();
        let watched_folders = guard.config.folders.iter().filter(|f| f.enabled).count();
        let active_rules = guard.config.active_rules_count();
        let total_organized: u64 = guard.state.rule_match_counts.values().copied().sum();
        let recent_activity = guard.state.activity.iter().take(5).cloned().collect();
        TraySnapshot {
            paused: guard.config.settings.paused,
            watched_folders,
            active_rules,
            total_organized,
            session_actions: guard.total_actions_session,
            recent_activity,
        }
    }
}

impl Tray for FilbertTray {
    /// Behave like Hazel on macOS and native GNOME top-bar indicators: clicking the icon opens
    /// the status & quick-actions menu immediately.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "io.github.mikegofficial.Filbert".into()
    }

    fn title(&self) -> String {
        "Filbert".into()
    }

    fn category(&self) -> Category {
        Category::ApplicationStatus
    }

    fn status(&self) -> Status {
        Status::Active
    }

    fn icon_name(&self) -> String {
        // Keep empty so GNOME AppIndicator and KDE Plasma always render our dynamic `icon_pixmap`
        // with its live Emerald (Watching) / Amber (Paused) status dot instead of a static SVG.
        String::new()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let paused = self.ctx.shared.lock().unwrap().config.settings.paused;
        render_tray_icons(paused)
    }

    fn tool_tip(&self) -> ToolTip {
        let snap = self.snapshot();
        let title = if snap.paused {
            "Filbert — Paused".to_string()
        } else {
            "Filbert — Watching".to_string()
        };
        let description = format!(
            "{} watched folder{} · {} active rule{} · {} organized",
            snap.watched_folders,
            if snap.watched_folders == 1 { "" } else { "s" },
            snap.active_rules,
            if snap.active_rules == 1 { "" } else { "s" },
            snap.total_organized
        );
        ToolTip {
            icon_name: String::new(),
            icon_pixmap: Vec::new(),
            title,
            description,
        }
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32, xdg_token: Option<String>) {
        launch_filbert_gui(None, xdg_token);
    }

    fn menu_about_to_show(&mut self) {
        let mut guard = self.ctx.shared.lock().unwrap();
        guard.maybe_reload_if_changed();
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let snap = self.snapshot();

        let status_headline = if snap.paused {
            "Paused · Background watching suspended".to_string()
        } else {
            format!(
                "Watching · {} folder{} · {} active rule{}",
                snap.watched_folders,
                if snap.watched_folders == 1 { "" } else { "s" },
                snap.active_rules,
                if snap.active_rules == 1 { "" } else { "s" }
            )
        };
        let stats_line = format!(
            "{} file{} organized ({} this session)",
            snap.total_organized,
            if snap.total_organized == 1 { "" } else { "s" },
            snap.session_actions
        );

        let mut recent_items: Vec<MenuItem<Self>> = Vec::new();
        if snap.recent_activity.is_empty() {
            recent_items.push(
                StandardItem {
                    label: "No recent activity yet".into(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
        } else {
            for entry in &snap.recent_activity {
                let file_name = entry
                    .file_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| entry.file_path.display().to_string());
                let raw = format!(
                    "{} — {} ({})",
                    truncate_chars(&file_name, 34),
                    truncate_chars(&entry.rule_name, 26),
                    entry.status.label()
                );
                recent_items.push(
                    StandardItem {
                        label: escape_dbusmenu_label(&raw),
                        activate: Box::new(|_this, token| {
                            launch_filbert_gui(Some("activity"), token);
                        }),
                        ..Default::default()
                    }
                    .into(),
                );
            }
        }
        recent_items.push(MenuItem::Separator);
        recent_items.push(
            StandardItem {
                label: "Open Activity Log…".into(),
                activate: Box::new(|_this, token| {
                    launch_filbert_gui(Some("activity"), token);
                }),
                ..Default::default()
            }
            .into(),
        );

        vec![
            StandardItem {
                label: escape_dbusmenu_label(&status_headline),
                enabled: false,
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: escape_dbusmenu_label(&stats_line),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Open Filbert".into(),
                activate: Box::new(|_this, token| {
                    launch_filbert_gui(None, token);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Run Rules Now".into(),
                activate: Box::new(|this: &mut Self, _token| {
                    let ctx_c = Arc::clone(&this.ctx);
                    thread::spawn(move || {
                        let reports = execute_folder_sweep(&ctx_c, None, false);
                        let acted: usize = reports.iter().map(|r| r.actions_executed).sum();
                        ctx_c.tray.refresh();
                        let notify = ctx_c
                            .shared
                            .lock()
                            .unwrap()
                            .config
                            .settings
                            .notifications_enabled;
                        if notify {
                            let body = if acted == 0 {
                                "Checked all watched folders — everything is up to date."
                                    .to_string()
                            } else {
                                format!("Organized {acted} item(s) across watched folders.")
                            };
                            send_notification("Filbert Sweep Complete", &body);
                        }
                    });
                }),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Pause Watching".into(),
                checked: snap.paused,
                activate: Box::new(|this: &mut Self, _token| {
                    let mut guard = this.ctx.shared.lock().unwrap();
                    guard.config.settings.paused = !guard.config.settings.paused;
                    guard.save_config();
                    guard.last_config_mtime = fs::metadata(&guard.paths.config_file)
                        .and_then(|m| m.modified())
                        .ok();
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            Submenu {
                label: "Recent Activity".into(),
                submenu: recent_items,
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Cleanup & App Sweep…".into(),
                activate: Box::new(|_this, token| {
                    launch_filbert_gui(Some("cleanup"), token);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Preferences…".into(),
                activate: Box::new(|_this, token| {
                    launch_filbert_gui(Some("preferences"), token);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Stop Background Watcher".into(),
                activate: Box::new(|_this, _token| {
                    SHUTDOWN.store(true, Ordering::SeqCst);
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

/// DBusMenu treats single `_` characters as mnemonic access keys; doubling them renders literal `_`.
pub(crate) fn escape_dbusmenu_label(input: &str) -> String {
    input.replace('_', "__")
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        input.to_string()
    } else {
        let mut out: String = input.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn resolve_filbert_gui_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("filbert");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    if let Some(home) = dirs::home_dir() {
        let local_bin = home.join(".local/bin/filbert");
        if local_bin.is_file() {
            return local_bin;
        }
    }
    PathBuf::from("filbert")
}

fn launch_filbert_gui(view: Option<&str>, xdg_token: Option<String>) {
    let bin = resolve_filbert_gui_binary();
    let mut cmd = Command::new(bin);
    if let Some(v) = view {
        cmd.args(["--view", v]);
    }
    if let Some(tok) = xdg_token {
        if !tok.is_empty() {
            cmd.env("XDG_ACTIVATION_TOKEN", &tok);
            cmd.env("DESKTOP_STARTUP_ID", &tok);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    match cmd.spawn() {
        Ok(mut child) => {
            // Reap asynchronously so closing the GUI never leaves a zombie child under the daemon.
            thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => {
            eprintln!("filbert-daemon: failed to launch filbert GUI: {e}");
        }
    }
}

/// Render crisp 22×22 and 32×32 ARGB32 (network byte order `[A, R, G, B]`) Iris Violet
/// folder-with-hazelnut icons with a bottom-right status badge dot (Emerald = Watching, Amber = Paused).
pub(crate) fn render_tray_icons(paused: bool) -> Vec<Icon> {
    vec![
        rasterize_tray_icon(22, paused),
        rasterize_tray_icon(32, paused),
    ]
}

fn rasterize_tray_icon(size: u32, paused: bool) -> Icon {
    let mut data = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;
    let ss = 4u32; // 4×4 supersampling for crisp top-bar curves

    // Status badge dot in bottom-right corner on a normalized 24×24 grid.
    let badge_color: [f32; 3] = if paused {
        [251.0, 191.0, 36.0] // Amber #fbbf24
    } else {
        [52.0, 211.0, 153.0] // Emerald #34d399
    };
    let badge_ring: [f32; 3] = [17.0, 19.0, 26.0]; // Dark cutout halo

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
                    // Normalized coordinates on [0.0, 24.0]
                    let ux = ((x as f32 + (sx as f32 + 0.5) / ss as f32) / s) * 24.0;
                    let uy = ((y as f32 + (sy as f32 + 0.5) / ss as f32) / s) * 24.0;

                    // Check status badge dot first (centered at 19.2, 18.8)
                    let bdx = ux - 19.2;
                    let bdy = uy - 18.8;
                    let bdist2 = bdx * bdx + bdy * bdy;
                    if bdist2 <= 3.15 * 3.15 {
                        sum_a += 1.0;
                        sum_r += badge_color[0];
                        sum_g += badge_color[1];
                        sum_b += badge_color[2];
                        continue;
                    }
                    if bdist2 <= 4.35 * 4.35 {
                        sum_a += 1.0;
                        sum_r += badge_ring[0];
                        sum_g += badge_ring[1];
                        sum_b += badge_ring[2];
                        continue;
                    }

                    let in_tab = in_rounded_rect(ux, uy, 1.8, 3.6, 10.8, 9.2, 2.2);
                    let in_body = in_rounded_rect(ux, uy, 1.8, 6.6, 22.0, 20.6, 3.2);
                    if !(in_tab || in_body) {
                        continue;
                    }

                    // Iris Violet folder palette (#6848e8 tab, #7c5cff body, subtle top sheen)
                    let mut rgb = if in_tab && uy < 6.8 {
                        [104.0, 72.0, 232.0]
                    } else if uy < 7.9 {
                        [146.0, 118.0, 255.0]
                    } else {
                        [124.0, 92.0, 255.0]
                    };

                    // Centered pale lavender hazelnut silhouette
                    let nx = (ux - 11.6) / 3.85;
                    let ny = (uy - 13.9) / 4.15;
                    if nx * nx + ny * ny <= 1.0 {
                        rgb = if uy < 12.1 {
                            [210.0, 198.0, 255.0] // Hazelnut cap
                        } else {
                            [245.0, 242.0, 255.0] // Hazelnut body
                        };
                    }

                    sum_a += 1.0;
                    sum_r += rgb[0];
                    sum_g += rgb[1];
                    sum_b += rgb[2];
                }
            }

            if sum_a > 0.0 {
                let total_samples = (ss * ss) as f32;
                let alpha = (sum_a / total_samples).clamp(0.0, 1.0);
                // Average color of covered subpixels, premultiplied cleanly by coverage alpha
                let r = ((sum_r / sum_a) * alpha).round().clamp(0.0, 255.0) as u8;
                let g = ((sum_g / sum_a) * alpha).round().clamp(0.0, 255.0) as u8;
                let b = ((sum_b / sum_a) * alpha).round().clamp(0.0, 255.0) as u8;
                let a = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;

                let idx = ((y * size + x) * 4) as usize;
                // ARGB32 network byte order: [A, R, G, B]
                data[idx] = a;
                data[idx + 1] = r;
                data[idx + 2] = g;
                data[idx + 3] = b;
            }
        }
    }

    Icon {
        width: size as i32,
        height: size as i32,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_dbusmenu_underscores() {
        assert_eq!(
            escape_dbusmenu_label("IMG_5360_final.MOV — Move Movies (Done)"),
            "IMG__5360__final.MOV — Move Movies (Done)"
        );
    }

    #[test]
    fn renders_valid_argb32_tray_icons_with_distinct_status_dots() {
        let watching = render_tray_icons(false);
        let paused = render_tray_icons(true);
        assert_eq!(watching.len(), 2);
        assert_eq!(watching[0].width, 22);
        assert_eq!(watching[0].height, 22);
        assert_eq!(watching[0].data.len(), 22 * 22 * 4);
        assert_eq!(watching[1].width, 32);
        assert_eq!(watching[1].data.len(), 32 * 32 * 4);

        // Center pixel of 32×32 icon is opaque (A == 255)
        let center_idx = ((16 * 32 + 15) * 4) as usize;
        assert_eq!(watching[1].data[center_idx], 255);

        // Status badge pixel in bottom-right differs between Emerald (watching) and Amber (paused)
        let badge_x = ((19.2 / 24.0) * 32.0) as usize;
        let badge_y = ((18.8 / 24.0) * 32.0) as usize;
        let badge_idx = (badge_y * 32 + badge_x) * 4;
        assert_eq!(watching[1].data[badge_idx], 255);
        assert_eq!(paused[1].data[badge_idx], 255);
        assert_ne!(
            &watching[1].data[badge_idx..badge_idx + 4],
            &paused[1].data[badge_idx..badge_idx + 4]
        );
    }
}
