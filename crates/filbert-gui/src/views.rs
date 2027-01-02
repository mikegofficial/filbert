//! Secondary views and audited modals for Filbert v3:
//! - Activity timeline with one-click Undo
//! - Cleanup (Trash Auto-Cleanup + Linux App Sweep)
//! - Preferences (Appearance, AI & Smart Match, Watched Folders, Watcher, MCP)
//! - Privacy-First AI Assistant Modal (Safety Explainer, Describe/Suggest, Cloud Payload Preview Gate)
//! - Full-window frosted Drag-and-Drop Overlay (hidden unless dragging a file over Filbert)

use crate::ai_client::{
    build_request_payload, list_anthropic_models, list_local_models, send_request_payload,
    test_cloud_key, AiPromptKind, AiRequestPayload, ANTHROPIC_PRESET_MODELS, GEMINI_PRESET_MODELS,
    OLLAMA_SUGGESTED_MODELS,
};
use crate::icons::{draw_icon, icon_widget, Icon};
use crate::inspector::draw_hairline;
use crate::secrets::{
    clear_api_key, is_anthropic_covered_model, load_api_key, save_api_key, validate_cloud_model_id,
    validate_loopback_url,
};
use crate::state::AppController;
use crate::theme::{
    accent_swatch, font_bold, font_medium, font_mono, font_regular, font_semibold, Palette,
};
use crate::widgets::{
    danger_subtle_button, icon_button, icon_primary_button, pill_button, primary_button,
    quiet_badge, section_heading, slim_toggle, subtle_button,
};
use egui::{Align2, Color32, CornerRadius, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use filbert_core::ai_privacy::{
    build_folder_summary, generic_folder_label, parse_and_sanitize_rules, SanitizedProposal,
};
use filbert_core::appsweep::AppSweepScanResult;
use filbert_core::config::{
    abbreviate_path, AccentColor, AiProviderKind, Rule, RuleScope, ThemePreference,
};
use filbert_core::metadata::format_bytes;
use filbert_core::store::{ActivityEntry, ActivityStatus};
use filbert_core::trash::TrashStats;
use jiff::tz::TimeZone;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

// ============================================================================
// ACTIVITY VIEW
// ============================================================================

pub fn render_activity_view(
    ui: &mut Ui,
    entries: &[ActivityEntry],
    status_filter: &mut Option<ActivityStatus>,
    p: &Palette,
) -> ActivityAction {
    let mut action = ActivityAction::None;

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                egui::RichText::new("Activity")
                    .font(font_bold(25.0))
                    .color(p.text_primary),
            );
            ui.label(
                egui::RichText::new("Every file move, rename, and trash action can be reverted in one click.")
                    .font(font_regular(12.5))
                    .color(p.text_secondary),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, Icon::RefreshCw, 30.0, 15.0, "Refresh activity", p).clicked() {
                action = ActivityAction::Refresh;
            }
        });
    });

    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (lbl, target) in [
            ("All", None),
            ("Done", Some(ActivityStatus::Success)),
            ("Errors", Some(ActivityStatus::Error)),
            ("Undone", Some(ActivityStatus::Undone)),
        ] {
            if pill_button(ui, lbl, *status_filter == target, p).clicked() {
                *status_filter = target;
            }
        }
    });

    ui.add_space(12.0);

    let filtered: Vec<&ActivityEntry> = entries
        .iter()
        .filter(|e| status_filter.is_none_or(|want| e.status == want))
        .collect();

    if filtered.is_empty() {
        egui::Frame::new()
            .fill(p.surface)
            .corner_radius(CornerRadius::same(10))
            .inner_margin(egui::Margin::same(18))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new("Nothing recorded yet")
                        .font(font_semibold(14.0))
                        .color(p.text_primary),
                );
                ui.add_space(3.0);
                ui.label(
                    egui::RichText::new("When Filbert organizes files, each action appears here with one-click Undo.")
                        .font(font_regular(12.5))
                        .color(p.text_secondary),
                );
            });
        return action;
    }

    let tz = TimeZone::system();
    egui::ScrollArea::vertical()
        .id_salt("activity_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            for entry in filtered {
                let fname = entry
                    .file_path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| entry.file_path.to_string_lossy().to_string());
                let ts = entry
                    .timestamp
                    .to_zoned_datetime(tz.clone())
                    .strftime("%b %d · %H:%M")
                    .to_string();

                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border_subtle))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(egui::Margin::symmetric(14, 11))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 3.0;
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(&fname)
                                            .font(font_semibold(13.5))
                                            .color(p.text_primary),
                                    );
                                    let (fg, bg) = match entry.status {
                                        ActivityStatus::Success => (p.ok, p.ok_soft),
                                        ActivityStatus::Error => (p.danger, p.danger_soft),
                                        ActivityStatus::Undone => (p.warn, p.warn_soft),
                                        _ => (p.text_secondary, p.surface_hover),
                                    };
                                    quiet_badge(ui, entry.status.label(), fg, bg);
                                });
                                let sub = if let Some(ref err) = entry.error {
                                    format!("{} ({}) — Error: {err}", entry.rule_name, entry.folder_name)
                                } else {
                                    format!("{} ({}) — {}", entry.rule_name, entry.folder_name, entry.summary)
                                };
                                ui.label(
                                    egui::RichText::new(sub)
                                        .font(font_regular(12.0))
                                        .color(p.text_secondary),
                                );
                            });

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if entry.can_undo() {
                                    if subtle_button(ui, "Undo", p).clicked() {
                                        action = ActivityAction::Undo(entry.id.clone());
                                    }
                                    ui.add_space(6.0);
                                }
                                ui.label(
                                    egui::RichText::new(ts)
                                        .font(font_regular(11.5))
                                        .color(p.text_muted),
                                );
                            });
                        });
                    });
                ui.add_space(6.0);
            }
        });

    action
}

pub enum ActivityAction {
    None,
    Refresh,
    Undo(String),
}

// ============================================================================
// CLEANUP VIEW (Trash Auto-Cleanup + App Sweep)
// ============================================================================

pub enum CleanupAction {
    None,
    ConfigChanged,
    PreviewTrash,
    SweepTrash,
    EmptyTrash,
    ScanAppSweep,
    TrashSelectedLeftovers,
}

pub fn render_cleanup_view(
    ui: &mut Ui,
    ctrl: &mut AppController,
    trash_stats: &TrashStats,
    last_sweep: Option<&AppSweepScanResult>,
    selected_sweep: &mut HashSet<PathBuf>,
    p: &Palette,
) -> CleanupAction {
    let mut action = CleanupAction::None;

    ui.label(
        egui::RichText::new("Cleanup")
            .font(font_bold(25.0))
            .color(p.text_primary),
    );
    ui.label(
        egui::RichText::new("Automatic XDG Trash hygiene and reviewable leftover sweep for uninstalled apps.")
            .font(font_regular(12.5))
            .color(p.text_secondary),
    );
    ui.add_space(16.0);

    egui::ScrollArea::vertical()
        .id_salt("cleanup_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Card 1: Trash Auto-Cleanup
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border_subtle))
                .corner_radius(CornerRadius::same(11))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                egui::RichText::new("Trash Auto-Cleanup")
                                    .font(font_semibold(15.0))
                                    .color(p.text_primary),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{} item{} currently in Trash ({})",
                                    trash_stats.item_count,
                                    if trash_stats.item_count == 1 { "" } else { "s" },
                                    format_bytes(trash_stats.total_bytes)
                                ))
                                .font(font_regular(12.0))
                                .color(p.text_secondary),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if slim_toggle(ui, &mut ctrl.config.trash.enabled, p).changed() {
                                action = CleanupAction::ConfigChanged;
                            }
                        });
                    });

                    ui.add_space(14.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new("Purge older than (days):")
                                .font(font_regular(12.5))
                                .color(p.text_secondary),
                        );
                        if ui
                            .add(egui::DragValue::new(&mut ctrl.config.trash.max_age_days).range(1..=365))
                            .changed()
                        {
                            action = CleanupAction::ConfigChanged;
                        }
                        ui.add_space(14.0);
                        ui.label(
                            egui::RichText::new("Max Trash size (MB):")
                                .font(font_regular(12.5))
                                .color(p.text_secondary),
                        );
                        if ui
                            .add(
                                egui::DragValue::new(&mut ctrl.config.trash.max_size_mb)
                                    .speed(100.0)
                                    .range(100..=100_000),
                            )
                            .changed()
                        {
                            action = CleanupAction::ConfigChanged;
                        }
                    });

                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if subtle_button(ui, "Preview Sweep", p).clicked() {
                            action = CleanupAction::PreviewTrash;
                        }
                        if primary_button(ui, "Sweep Now", p).clicked() {
                            action = CleanupAction::SweepTrash;
                        }
                        if danger_subtle_button(ui, "Empty Trash", p).clicked() {
                            action = CleanupAction::EmptyTrash;
                        }
                    });
                });

            ui.add_space(12.0);

            // Card 2: Linux App Sweep
            egui::Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border_subtle))
                .corner_radius(CornerRadius::same(11))
                .inner_margin(egui::Margin::same(18))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.label(
                                egui::RichText::new("App Sweep")
                                    .font(font_semibold(15.0))
                                    .color(p.text_primary),
                            );
                            ui.label(
                                egui::RichText::new("Detects orphaned config & cache folders from uninstalled Flatpaks, RPMs, and AppImages. Never auto-deletes.")
                                    .font(font_regular(12.0))
                                    .color(p.text_secondary),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if subtle_button(ui, "Scan Now", p).clicked() {
                                action = CleanupAction::ScanAppSweep;
                            }
                        });
                    });

                    if let Some(scan) = last_sweep {
                        ui.add_space(12.0);
                        draw_hairline(ui, p);
                        ui.add_space(10.0);
                        if scan.findings.is_empty() {
                            ui.label(
                                egui::RichText::new("All clean — no orphaned app leftovers detected.")
                                    .font(font_regular(12.5))
                                    .color(p.ok),
                            );
                        } else {
                            for finding in &scan.findings {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} ({}) — {} · {}",
                                        finding.app_id,
                                        finding.source,
                                        finding.reason,
                                        format_bytes(finding.total_bytes)
                                    ))
                                    .font(font_semibold(12.5))
                                    .color(p.text_primary),
                                );
                                for item in &finding.paths {
                                    let mut checked = selected_sweep.contains(&item.path);
                                    if ui
                                        .checkbox(
                                            &mut checked,
                                            format!(
                                                "{} ({})",
                                                abbreviate_path(&item.path),
                                                format_bytes(item.size_bytes)
                                            ),
                                        )
                                        .changed()
                                    {
                                        if checked {
                                            selected_sweep.insert(item.path.clone());
                                        } else {
                                            selected_sweep.remove(&item.path);
                                        }
                                    }
                                }
                                ui.add_space(6.0);
                            }
                            if primary_button(ui, "Move Selected to Trash", p).clicked() {
                                action = CleanupAction::TrashSelectedLeftovers;
                            }
                        }
                    }
                });
        });

    action
}

// ============================================================================
// PREFERENCES VIEW (In-Canvas Calm Settings — Appearance, AI, Folders, Watcher, MCP)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GnomeTraySupport {
    NotGnome,
    Enabled,
    InstalledDisabled,
    MissingExtension,
}

fn detect_gnome_tray_support() -> GnomeTraySupport {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    if !desktop.to_ascii_uppercase().contains("GNOME") {
        return GnomeTraySupport::NotGnome;
    }
    let has_indicator_ext = |text: &str| {
        text.lines().any(|line| {
            let trimmed = line.trim();
            trimmed == "appindicatorsupport@rgcjonas.gmail.com"
                || trimmed == "ubuntu-appindicators@ubuntu.com"
        })
    };
    if let Ok(out) = std::process::Command::new("gnome-extensions")
        .args(["list", "--enabled"])
        .output()
    {
        if out.status.success() && has_indicator_ext(&String::from_utf8_lossy(&out.stdout)) {
            return GnomeTraySupport::Enabled;
        }
    }
    if let Ok(out) = std::process::Command::new("gnome-extensions")
        .arg("list")
        .output()
    {
        if out.status.success() && has_indicator_ext(&String::from_utf8_lossy(&out.stdout)) {
            return GnomeTraySupport::InstalledDisabled;
        }
    }
    GnomeTraySupport::MissingExtension
}

#[derive(Default)]
pub struct PrefsUiState {
    pub local_url_buf: String,
    pub local_model_buf: String,
    pub cloud_model_buf: String,
    pub cloud_key_buf: String,
    pub status_msg: String,
    pub synced_provider: Option<AiProviderKind>,
    pub autostart_cached: Option<bool>,
    pub gnome_tray_cached: Option<GnomeTraySupport>,
}

impl PrefsUiState {
    pub fn sync_from_config(&mut self, ctrl: &AppController) {
        let prov = ctrl.config.ai.provider;
        if self.synced_provider == Some(prov) {
            return;
        }
        self.synced_provider = Some(prov);
        self.status_msg.clear();
        self.cloud_key_buf.clear();
        match prov {
            AiProviderKind::Ollama => {
                self.local_url_buf = ctrl.config.ai.ollama_url.clone();
                self.local_model_buf = ctrl.config.ai.ollama_model.clone();
            }
            AiProviderKind::OpenAiLocal => {
                self.local_url_buf = ctrl.config.ai.local_openai_url.clone();
                self.local_model_buf = ctrl.config.ai.local_openai_model.clone();
            }
            AiProviderKind::Gemini => {
                self.cloud_model_buf = ctrl.config.ai.gemini_model.clone();
            }
            AiProviderKind::Anthropic => {
                self.cloud_model_buf = ctrl.config.ai.anthropic_model.clone();
            }
        }
    }
}

pub enum PrefsAction {
    None,
    ConfigSaved,
    OpenAiAssistant { force_explainer: bool },
    ToggleDaemon,
    Toast(String),
}

pub fn render_preferences_view(
    ui: &mut Ui,
    ctrl: &mut AppController,
    prefs: &mut PrefsUiState,
    daemon_running: bool,
    p: &Palette,
) -> PrefsAction {
    let mut action = PrefsAction::None;
    prefs.sync_from_config(ctrl);
    if prefs.autostart_cached.is_none() {
        prefs.autostart_cached = Some(ctrl.is_autostart_enabled());
    }
    if prefs.gnome_tray_cached.is_none() {
        prefs.gnome_tray_cached = Some(detect_gnome_tray_support());
    }

    ui.label(
        egui::RichText::new("Preferences")
            .font(font_bold(25.0))
            .color(p.text_primary),
    );
    ui.label(
        egui::RichText::new("Appearance, local-first AI Smart Match, watched folders, and background watcher.")
            .font(font_regular(12.5))
            .color(p.text_secondary),
    );
    ui.add_space(16.0);

    egui::ScrollArea::vertical()
        .id_salt("prefs_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 1. Appearance
            prefs_card(ui, "APPEARANCE", p, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for &pref in ThemePreference::ALL {
                        if pill_button(ui, pref.label(), ctrl.config.settings.theme == pref, p)
                            .clicked()
                        {
                            ctrl.config.settings.theme = pref;
                            ctrl.save_config();
                            action = PrefsAction::ConfigSaved;
                        }
                    }
                });
                ui.add_space(12.0);
                ui.label(
                    egui::RichText::new("Material You Accent Palette")
                        .font(font_medium(12.0))
                        .color(p.text_secondary),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                    for &seed in AccentColor::ALL {
                        let active = ctrl.config.settings.accent == seed;
                        let swatch = accent_swatch(seed, p.is_dark);
                        let (bg, border, fg) = if active {
                            (p.accent_soft, p.accent, p.text_primary)
                        } else {
                            (p.surface_hover, p.border_subtle, p.text_secondary)
                        };
                        let resp = egui::Frame::new()
                            .fill(bg)
                            .stroke(Stroke::new(if active { 1.5 } else { 1.0 }, border))
                            .corner_radius(CornerRadius::same(16))
                            .inner_margin(egui::Margin::symmetric(11, 6))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    let (dot_rect, _) = ui.allocate_exact_size(
                                        Vec2::splat(11.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().circle_filled(dot_rect.center(), 5.5, swatch);
                                    ui.label(
                                        egui::RichText::new(seed.label())
                                            .font(if active {
                                                font_semibold(12.0)
                                            } else {
                                                font_medium(12.0)
                                            })
                                            .color(fg),
                                    );
                                });
                            })
                            .response
                            .interact(egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand);
                        if resp.clicked() {
                            ctrl.config.settings.accent = seed;
                            ctrl.save_config();
                            action = PrefsAction::ConfigSaved;
                        }
                    }
                });

                ui.add_space(12.0);
                draw_hairline(ui, p);
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Use system window titlebar (Wayland / GTK)")
                            .font(font_regular(12.5))
                            .color(p.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if slim_toggle(ui, &mut ctrl.config.settings.use_native_decorations, p)
                            .changed()
                        {
                            ctrl.save_config();
                            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Decorations(
                                ctrl.config.settings.use_native_decorations,
                            ));
                            action = PrefsAction::ConfigSaved;
                        }
                    });
                });
            });

            ui.add_space(12.0);

            // 2. AI & Smart Match (Local Ollama Default + Optional Cloud + Privacy Explainer)
            prefs_card(ui, "AI & SMART MATCH", p, |ui| {
                ui.label(
                    egui::RichText::new("Smart Match runs locally on Ollama by default (supporting page-1 PDF vision so shipping labels never leave your PC). Cloud APIs require explicit per-rule opt-in, scrub PII, and never receive raw images.")
                        .font(font_regular(12.0))
                        .color(p.text_secondary),
                );
                ui.add_space(10.0);

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Enable AI draft refinement")
                            .font(font_medium(13.0))
                            .color(p.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if slim_toggle(ui, &mut ctrl.config.ai.enabled, p).changed() {
                            ctrl.save_config();
                            action = PrefsAction::ConfigSaved;
                        }
                    });
                });

                ui.add_space(8.0);
                let cur_prov = ctrl.config.ai.provider;
                let mut next_prov = cur_prov;
                egui::ComboBox::from_id_salt("prefs_ai_provider")
                    .selected_text(cur_prov.label())
                    .width(280.0)
                    .show_ui(ui, |ui| {
                        for &prov in AiProviderKind::ALL {
                            ui.selectable_value(&mut next_prov, prov, prov.label());
                        }
                    });
                if next_prov != cur_prov {
                    ctrl.config.ai.provider = next_prov;
                    ctrl.save_config();
                    prefs.synced_provider = None;
                    prefs.sync_from_config(ctrl);
                    action = PrefsAction::ConfigSaved;
                }

                ui.add_space(8.0);
                let prov = ctrl.config.ai.provider;
                if !prov.is_cloud() {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [96.0, 22.0],
                            egui::Label::new(
                                egui::RichText::new("Loopback URL")
                                    .font(font_regular(12.0))
                                    .color(p.text_secondary),
                            ),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut prefs.local_url_buf)
                                .desired_width(250.0)
                                .hint_text("http://127.0.0.1:11434"),
                        );
                    });
                    ui.add_space(5.0);
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [96.0, 22.0],
                            egui::Label::new(
                                egui::RichText::new("Model")
                                    .font(font_regular(12.0))
                                    .color(p.text_secondary),
                            ),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut prefs.local_model_buf)
                                .desired_width(250.0)
                                .hint_text(OLLAMA_SUGGESTED_MODELS[0]),
                        );
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if subtle_button(ui, "Save Local Server", p).clicked() {
                            match validate_loopback_url(&prefs.local_url_buf) {
                                Ok(clean) => {
                                    if prov == AiProviderKind::Ollama {
                                        ctrl.config.ai.ollama_url = clean;
                                        ctrl.config.ai.ollama_model =
                                            prefs.local_model_buf.trim().to_string();
                                    } else {
                                        ctrl.config.ai.local_openai_url = clean;
                                        ctrl.config.ai.local_openai_model =
                                            prefs.local_model_buf.trim().to_string();
                                    }
                                    ctrl.save_config();
                                    prefs.status_msg = "Saved loopback server settings.".into();
                                    action = PrefsAction::ConfigSaved;
                                }
                                Err(e) => prefs.status_msg = e,
                            }
                        }
                        if subtle_button(ui, "Detect Models", p).clicked() {
                            match list_local_models(prov, &prefs.local_url_buf) {
                                Ok(models) if !models.is_empty() => {
                                    if prefs.local_model_buf.trim().is_empty() {
                                        prefs.local_model_buf = models[0].clone();
                                    }
                                    prefs.status_msg = format!(
                                        "Connected! Found: {}",
                                        models.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
                                    );
                                }
                                Ok(_) => prefs.status_msg = "Connected, but no models reported.".into(),
                                Err(e) => prefs.status_msg = e,
                            }
                        }
                    });
                } else {
                    let preset = if prov == AiProviderKind::Gemini {
                        GEMINI_PRESET_MODELS[0]
                    } else {
                        ANTHROPIC_PRESET_MODELS[0]
                    };
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("Model ID:")
                                .font(font_regular(12.0))
                                .color(p.text_secondary),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut prefs.cloud_model_buf)
                                .desired_width(240.0)
                                .hint_text(preset),
                        );
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("API Key:")
                                .font(font_regular(12.0))
                                .color(p.text_secondary),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut prefs.cloud_key_buf)
                                .password(true)
                                .desired_width(240.0)
                                .hint_text("Stored in Secret Service keyring…"),
                        );
                    });
                    let (_, backend) = load_api_key(prov, &ctrl.session_keys);
                    ui.label(
                        egui::RichText::new(backend.description(prov))
                            .font(font_regular(11.0))
                            .color(p.text_muted),
                    );
                    if prov == AiProviderKind::Anthropic
                        && is_anthropic_covered_model(&prefs.cloud_model_buf)
                    {
                        ui.label(
                            egui::RichText::new("Claude structured outputs use native output_config.format.")
                                .font(font_regular(11.0))
                                .color(p.text_muted),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if subtle_button(ui, "Save Key & Model", p).clicked() {
                            let m = prefs.cloud_model_buf.trim().to_string();
                            if let Err(e) = validate_cloud_model_id(&m) {
                                prefs.status_msg = e;
                            } else {
                                if prov == AiProviderKind::Gemini {
                                    ctrl.config.ai.gemini_model = m;
                                } else {
                                    ctrl.config.ai.anthropic_model = m;
                                }
                                ctrl.save_config();
                                if !prefs.cloud_key_buf.trim().is_empty() {
                                    match save_api_key(
                                        prov,
                                        &prefs.cloud_key_buf,
                                        &mut ctrl.session_keys,
                                    ) {
                                        Ok(b) => {
                                            prefs.cloud_key_buf.clear();
                                            prefs.status_msg = b.description(prov);
                                        }
                                        Err(e) => prefs.status_msg = e,
                                    }
                                } else {
                                    prefs.status_msg = "Saved model selection.".into();
                                }
                                action = PrefsAction::ConfigSaved;
                            }
                        }
                        if subtle_button(ui, "Test Key", p).clicked() {
                            let (k_opt, _) = load_api_key(prov, &ctrl.session_keys);
                            if let Some(key) = k_opt {
                                let res = if prov == AiProviderKind::Anthropic {
                                    list_anthropic_models(&key).map(|m| {
                                        format!("Key valid ({} models accessible).", m.len())
                                    })
                                } else {
                                    test_cloud_key(prov, &key)
                                };
                                prefs.status_msg = match res {
                                    Ok(msg) => msg,
                                    Err(e) => e,
                                };
                            } else {
                                prefs.status_msg = "Save an API key first.".into();
                            }
                        }
                        if danger_subtle_button(ui, "Clear Key", p).clicked() {
                            clear_api_key(prov, &mut ctrl.session_keys);
                            prefs.status_msg = "API key cleared.".into();
                        }
                    });
                }

                if !prefs.status_msg.is_empty() {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(&prefs.status_msg)
                            .font(font_regular(11.5))
                            .color(p.accent),
                    );
                }

                ui.add_space(10.0);
                draw_hairline(ui, p);
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if subtle_button(ui, "How AI Privacy Works…", p).clicked() {
                        action = PrefsAction::OpenAiAssistant {
                            force_explainer: true,
                        };
                    }
                    if icon_primary_button(
                        ui,
                        Icon::Sparkles,
                        "Folder Suggestions & Payload Preview…",
                        p,
                    )
                    .clicked()
                    {
                        action = PrefsAction::OpenAiAssistant {
                            force_explainer: false,
                        };
                    }
                });
            });

            ui.add_space(12.0);

            // 3. Watched Folders
            prefs_card(ui, "WATCHED FOLDERS", p, |ui| {
                let mut remove_fid: Option<String> = None;
                let mut changed = false;
                for folder in &mut ctrl.config.folders {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 1.0;
                            ui.label(
                                egui::RichText::new(&folder.name)
                                    .font(font_semibold(13.0))
                                    .color(p.text_primary),
                            );
                            ui.label(
                                egui::RichText::new(abbreviate_path(&folder.path))
                                    .font(font_regular(11.5))
                                    .color(p.text_muted),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icon_button(ui, Icon::Trash, 26.0, 14.0, "Stop watching", p)
                                .clicked()
                            {
                                remove_fid = Some(folder.id.clone());
                            }
                            ui.add_space(6.0);
                            if slim_toggle(ui, &mut folder.enabled, p).changed() {
                                changed = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
                if let Some(fid) = remove_fid {
                    ctrl.config.folders.retain(|f| f.id != fid);
                    changed = true;
                }
                if changed {
                    ctrl.save_config();
                    action = PrefsAction::ConfigSaved;
                }
                if subtle_button(ui, "+ Add Folder…", p).clicked() {
                    if let Some(dir) = rfd::FileDialog::new()
                        .set_title("Choose Folder to Watch")
                        .pick_folder()
                    {
                        ctrl.config.ensure_folder_watched(dir);
                        ctrl.save_config();
                        action = PrefsAction::ConfigSaved;
                    }
                }
            });

            ui.add_space(12.0);

            // 4. Background Watcher & Menu Bar
            prefs_card(ui, "BACKGROUND WATCHER & MENU BAR", p, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Show Filbert in top menu bar (system tray)")
                            .font(font_regular(12.5))
                            .color(p.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if slim_toggle(ui, &mut ctrl.config.settings.show_tray_icon, p).changed() {
                            ctrl.save_config();
                            action = PrefsAction::ConfigSaved;
                        }
                    });
                });

                if ctrl.config.settings.show_tray_icon {
                    match prefs.gnome_tray_cached.unwrap_or(GnomeTraySupport::NotGnome) {
                        GnomeTraySupport::InstalledDisabled => {
                            ui.add_space(6.0);
                            egui::Frame::new()
                                .fill(p.accent_soft)
                                .stroke(Stroke::new(1.0, p.accent))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new("GNOME AppIndicator is installed on your Fedora system but currently disabled.")
                                            .font(font_regular(11.5))
                                            .color(p.text_primary),
                                    );
                                    ui.add_space(5.0);
                                    if primary_button(ui, "Enable GNOME Top-Bar Icons", p).clicked()
                                    {
                                        let ok = std::process::Command::new("gnome-extensions")
                                            .args([
                                                "enable",
                                                "appindicatorsupport@rgcjonas.gmail.com",
                                            ])
                                            .status()
                                            .map(|s| s.success())
                                            .unwrap_or(false);
                                        prefs.gnome_tray_cached = Some(detect_gnome_tray_support());
                                        action = PrefsAction::Toast(if ok {
                                            "Enabled GNOME top-bar AppIndicator support.".into()
                                        } else {
                                            "Could not enable extension automatically — try logging out/in.".into()
                                        });
                                    }
                                });
                        }
                        GnomeTraySupport::MissingExtension => {
                            ui.add_space(6.0);
                            egui::Frame::new()
                                .fill(p.surface_hover)
                                .stroke(Stroke::new(1.0, p.border_subtle))
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new("Fedora GNOME hides menu-bar tray icons until gnome-shell-extension-appindicator is installed (log out/in once on Wayland if newly installed).")
                                            .font(font_regular(11.5))
                                            .color(p.text_secondary),
                                    );
                                    ui.add_space(5.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if subtle_button(ui, "Copy dnf Install Command", p)
                                            .clicked()
                                        {
                                            ui.ctx().copy_text(
                                                "sudo dnf install -y gnome-shell-extension-appindicator && gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com"
                                                    .into(),
                                            );
                                            action = PrefsAction::Toast(
                                                "Copied Fedora GNOME AppIndicator command to clipboard."
                                                    .into(),
                                            );
                                        }
                                        if subtle_button(ui, "Re-check", p).clicked() {
                                            prefs.gnome_tray_cached =
                                                Some(detect_gnome_tray_support());
                                        }
                                    });
                                });
                        }
                        GnomeTraySupport::NotGnome | GnomeTraySupport::Enabled => {}
                    }
                }

                ui.add_space(6.0);
                let mut autostart = prefs.autostart_cached.unwrap_or(false);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Start automatically at login (systemd --user)")
                            .font(font_regular(12.5))
                            .color(p.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if slim_toggle(ui, &mut autostart, p).changed() {
                            match ctrl.set_autostart_enabled(autostart) {
                                Ok(()) => {
                                    prefs.autostart_cached = Some(autostart);
                                }
                                Err(e) => {
                                    action = PrefsAction::Toast(e);
                                }
                            }
                        }
                    });
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Show desktop notifications")
                            .font(font_regular(12.5))
                            .color(p.text_primary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if slim_toggle(ui, &mut ctrl.config.settings.notifications_enabled, p)
                            .changed()
                        {
                            ctrl.save_config();
                            action = PrefsAction::ConfigSaved;
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(if daemon_running {
                            "Background watcher is running"
                        } else {
                            "Background watcher is stopped"
                        })
                        .font(font_regular(12.0))
                        .color(p.text_secondary),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let lbl = if daemon_running {
                            "Stop Watcher"
                        } else {
                            "Start Watcher"
                        };
                        if subtle_button(ui, lbl, p).clicked() {
                            action = PrefsAction::ToggleDaemon;
                        }
                    });
                });
            });

            ui.add_space(12.0);

            // 5. MCP Server Info
            prefs_card(ui, "AGENTIC IDE INTEGRATION (MCP)", p, |ui| {
                ui.label(
                    egui::RichText::new("Point Antigravity, Claude Code, or Cursor at the offline `filbert-mcp` stdio server to stage disabled automations safely.")
                        .font(font_regular(12.0))
                        .color(p.text_secondary),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new("Command: ~/.local/bin/filbert-mcp")
                        .font(font_mono(11.5))
                        .color(p.text_muted),
                );
            });
        });

    action
}

fn prefs_card(ui: &mut Ui, title: &str, p: &Palette, body: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border_subtle))
        .corner_radius(CornerRadius::same(11))
        .inner_margin(egui::Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            section_heading(ui, title, p);
            ui.add_space(8.0);
            body(ui);
        });
}

// ============================================================================
// PRIVACY-FIRST AI ASSISTANT MODAL (Explainer + Mandatory Cloud Payload Gate)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiModalPage {
    Explainer,
    Compose,
    PayloadPreview,
    Review,
}

pub struct AiAssistantModal {
    pub open: bool,
    pub page: AiModalPage,
    pub prompt: String,
    pub folder_idx: usize,
    pub pending_payload: Option<AiRequestPayload>,
    pub proposals: Vec<SanitizedProposal>,
    pub error: Option<String>,
    pub busy: bool,
    pub rx: Option<mpsc::Receiver<Result<Vec<SanitizedProposal>, String>>>,
}

impl Default for AiAssistantModal {
    fn default() -> Self {
        Self {
            open: false,
            page: AiModalPage::Explainer,
            prompt: String::new(),
            folder_idx: 0,
            pending_payload: None,
            proposals: Vec::new(),
            error: None,
            busy: false,
            rx: None,
        }
    }
}

impl AiAssistantModal {
    pub fn open_modal(&mut self, force_explainer: bool, ai_enabled: bool) {
        self.open = true;
        self.error = None;
        self.proposals.clear();
        self.pending_payload = None;
        self.page = if force_explainer || !ai_enabled {
            AiModalPage::Explainer
        } else {
            AiModalPage::Compose
        };
    }

    pub fn poll_worker(&mut self) {
        let Some(ref rx) = self.rx else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(props)) => {
                self.busy = false;
                self.rx = None;
                self.proposals = props;
                self.page = AiModalPage::Review;
            }
            Ok(Err(e)) => {
                self.busy = false;
                self.rx = None;
                self.error = Some(e);
            }
            Err(mpsc::TryRecvError::Empty) => {}
            Err(mpsc::TryRecvError::Disconnected) => {
                self.busy = false;
                self.rx = None;
            }
        }
    }
}

pub fn render_ai_assistant_modal(
    ctx: &egui::Context,
    modal: &mut AiAssistantModal,
    ctrl: &mut AppController,
    p: &Palette,
) -> Option<Rule> {
    if !modal.open {
        return None;
    }
    modal.poll_worker();
    let mut added_rule: Option<Rule> = None;
    let mut still_open = modal.open;

    // Soft translucent scrim behind the modal so it floats cleanly above the canvas
    let screen = ctx.content_rect();
    egui::Area::new(egui::Id::from(ctx.viewport_id()).with("ai_modal_scrim"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let resp = ui.allocate_rect(screen, egui::Sense::click());
            ui.painter().rect_filled(
                screen,
                CornerRadius::ZERO,
                Color32::from_black_alpha(if p.is_dark { 145 } else { 70 }),
            );
            if resp.clicked() {
                still_open = false;
            }
        });

    egui::Window::new("AI Rule Assistant & Privacy")
        .order(egui::Order::Foreground)
        .open(&mut still_open)
        .collapsible(false)
        .resizable(true)
        .default_size([640.0, 520.0])
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .frame(
            egui::Frame::window(&ctx.global_style())
                .fill(p.canvas_bg)
                .stroke(Stroke::new(1.0, p.border_strong))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::same(18)),
        )
        .show(ctx, |ui| {
            // Top mode bar
            ui.horizontal(|ui| {
                if pill_button(ui, "Privacy Explainer", modal.page == AiModalPage::Explainer, p)
                    .clicked()
                {
                    modal.page = AiModalPage::Explainer;
                }
                if pill_button(ui, "Compose / Suggest", modal.page == AiModalPage::Compose, p)
                    .clicked()
                {
                    modal.page = AiModalPage::Compose;
                }
                if modal.pending_payload.is_some()
                    && pill_button(
                        ui,
                        "Payload Preview",
                        modal.page == AiModalPage::PayloadPreview,
                        p,
                    )
                    .clicked()
                {
                    modal.page = AiModalPage::PayloadPreview;
                }
                if !modal.proposals.is_empty()
                    && pill_button(ui, "Proposals", modal.page == AiModalPage::Review, p).clicked()
                {
                    modal.page = AiModalPage::Review;
                }
            });

            ui.add_space(10.0);
            draw_hairline(ui, p);
            ui.add_space(10.0);

            if let Some(ref err) = modal.error {
                egui::Frame::new()
                    .fill(p.danger_soft)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(err)
                                .font(font_medium(12.0))
                                .color(p.danger),
                        );
                    });
                ui.add_space(8.0);
            }

            egui::ScrollArea::vertical()
                .id_salt("ai_modal_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| match modal.page {
                    AiModalPage::Explainer => {
                        ui.horizontal(|ui| {
                            icon_widget(ui, Icon::Shield, 18.0, p.accent);
                            ui.label(
                                egui::RichText::new("How Filbert keeps AI safe & private")
                                    .font(font_semibold(15.0))
                                    .color(p.text_primary),
                            );
                        });
                        ui.add_space(10.0);
                        for (title, desc) in [
                            (
                                "Strictly offline daemon & MCP",
                                "filbert-daemon and filbert-mcp have zero HTTP, TLS, keyring, or tokio dependencies (enforced in CI).",
                            ),
                            (
                                "Local Ollama by default",
                                "Runtime AI Smart Match runs locally on Ollama (supporting page-1 PDF vision) and caches verdicts by file SHA-256.",
                            ),
                            (
                                "Redacted structural metadata only",
                                "Folder suggestions send generalized filename shapes, counts, and size/age buckets — never real filenames, contents, xattrs, or home directory paths.",
                            ),
                            (
                                "Mandatory Cloud Payload Preview",
                                "Before any cloud request leaves your PC, you inspect and approve the exact literal JSON payload. Raw images are never sent to cloud APIs.",
                            ),
                            (
                                "Disabled-by-default & hardened",
                                "AI rules always start disabled, forbid shell scripts / overwrites / app launches, and enforce symlink-safe destinations.",
                            ),
                        ] {
                            egui::Frame::new()
                                .fill(p.surface)
                                .corner_radius(CornerRadius::same(9))
                                .inner_margin(egui::Margin::same(11))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        egui::RichText::new(title)
                                            .font(font_semibold(12.5))
                                            .color(p.text_primary),
                                    );
                                    ui.label(
                                        egui::RichText::new(desc)
                                            .font(font_regular(11.5))
                                            .color(p.text_secondary),
                                    );
                                });
                            ui.add_space(6.0);
                        }
                        ui.add_space(8.0);
                        if primary_button(ui, "Continue to AI Assistant", p).clicked() {
                            if !ctrl.config.ai.enabled {
                                ctrl.config.ai.enabled = true;
                                ctrl.save_config();
                            }
                            modal.page = AiModalPage::Compose;
                        }
                    }

                    AiModalPage::Compose => {
                        let prov = ctrl.config.ai.provider;
                        ui.label(
                            egui::RichText::new(format!("Active provider: {}", prov.label()))
                                .font(font_medium(12.5))
                                .color(p.text_secondary),
                        );
                        ui.add_space(8.0);

                        if !ctrl.config.folders.is_empty() {
                            if modal.folder_idx >= ctrl.config.folders.len() {
                                modal.folder_idx = 0;
                            }
                            ui.horizontal(|ui| {
                                ui.label("Target folder:");
                                egui::ComboBox::from_id_salt("ai_target_folder")
                                    .selected_text(&ctrl.config.folders[modal.folder_idx].name)
                                    .show_ui(ui, |ui| {
                                        for (i, f) in ctrl.config.folders.iter().enumerate() {
                                            ui.selectable_value(&mut modal.folder_idx, i, &f.name);
                                        }
                                    });
                            });
                            ui.add_space(8.0);
                        }

                        ui.label(
                            egui::RichText::new("Describe a rule in plain English:")
                                .font(font_semibold(12.5))
                                .color(p.text_primary),
                        );
                        ui.add_space(4.0);
                        ui.add(
                            egui::TextEdit::multiline(&mut modal.prompt)
                                .desired_rows(3)
                                .desired_width(ui.available_width())
                                .hint_text("e.g. Move PDF invoices into Documents/Invoices sorted by year"),
                        );
                        ui.add_space(10.0);

                        let folder_path = ctrl
                            .config
                            .folders
                            .get(modal.folder_idx)
                            .map(|f| f.path.clone())
                            .or_else(dirs::download_dir)
                            .unwrap_or_else(|| PathBuf::from("."));
                        let folder_label = generic_folder_label(&folder_path);

                        ui.horizontal(|ui| {
                            if primary_button(ui, "Preview Prompt Payload", p).clicked() {
                                modal.error = None;
                                if modal.prompt.trim().is_empty() {
                                    modal.error = Some("Enter a plain-English description first.".into());
                                } else {
                                    let kind = AiPromptKind::DescribeRule {
                                        user_prompt: modal.prompt.clone(),
                                        folder_label: folder_label.clone(),
                                    };
                                    match build_request_payload(&ctrl.config.ai, &kind) {
                                        Ok(payload) => {
                                            modal.pending_payload = Some(payload);
                                            modal.page = AiModalPage::PayloadPreview;
                                        }
                                        Err(e) => modal.error = Some(e),
                                    }
                                }
                            }
                            if subtle_button(ui, "Suggest for Folder (Redacted Metadata)", p)
                                .clicked()
                            {
                                modal.error = None;
                                let summary = build_folder_summary(
                                    &folder_path,
                                    &ctrl.config.settings.ignore_patterns,
                                );
                                let kind = AiPromptKind::SuggestForFolder { summary };
                                match build_request_payload(&ctrl.config.ai, &kind) {
                                    Ok(payload) => {
                                        modal.pending_payload = Some(payload);
                                        modal.page = AiModalPage::PayloadPreview;
                                    }
                                    Err(e) => modal.error = Some(e),
                                }
                            }
                        });
                    }

                    AiModalPage::PayloadPreview => {
                        let Some(payload) = modal.pending_payload.clone() else {
                            return;
                        };
                        ui.label(
                            egui::RichText::new(if payload.is_cloud {
                                "Mandatory Cloud Payload Review — Exact JSON to be transmitted:"
                            } else {
                                "Local Payload Preview (stays 100% on localhost):"
                            })
                            .font(font_semibold(13.0))
                            .color(p.text_primary),
                        );
                        ui.label(
                            egui::RichText::new(format!("Endpoint: {}", payload.endpoint_host_display))
                                .font(font_mono(11.0))
                                .color(p.text_muted),
                        );
                        ui.add_space(6.0);

                        egui::Frame::new()
                            .fill(p.input_bg)
                            .stroke(Stroke::new(1.0, p.border_subtle))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(10))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(
                                    egui::RichText::new(&payload.body_json_string)
                                        .font(font_mono(11.0))
                                        .color(p.text_secondary),
                                );
                            });

                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            let lbl = if modal.busy {
                                "Waiting for response…"
                            } else if payload.is_cloud {
                                "Approve & Send to Cloud"
                            } else {
                                "Send to Local Server"
                            };
                            if primary_button(ui, lbl, p).clicked() && !modal.busy {
                                if payload.is_cloud {
                                    if let Some(last) = ctrl.last_cloud_send {
                                        if last.elapsed() < Duration::from_secs(3) {
                                            modal.error = Some("Please wait 3 seconds between cloud requests.".into());
                                            return;
                                        }
                                    }
                                    ctrl.last_cloud_send = Some(Instant::now());
                                    ctrl.cloud_requests_session += 1;
                                }
                                let (api_key, _) = load_api_key(payload.provider, &ctrl.session_keys);
                                if payload.is_cloud && api_key.is_none() {
                                    modal.error = Some("No API key saved for this cloud provider. Configure it in Preferences.".into());
                                    return;
                                }
                                let folder_path = ctrl
                                    .config
                                    .folders
                                    .get(modal.folder_idx)
                                    .map(|f| f.path.clone())
                                    .or_else(dirs::download_dir)
                                    .unwrap_or_else(|| PathBuf::from("."));
                                let ignores = ctrl.config.settings.ignore_patterns.clone();
                                let (tx, rx) = mpsc::channel();
                                std::thread::spawn(move || {
                                    let res = send_request_payload(&payload, api_key.as_ref())
                                        .and_then(|raw| {
                                            parse_and_sanitize_rules(&raw, &folder_path, &ignores)
                                        });
                                    let _ = tx.send(res);
                                });
                                modal.rx = Some(rx);
                                modal.busy = true;
                                modal.error = None;
                            }
                            if subtle_button(ui, "Back", p).clicked() {
                                modal.page = AiModalPage::Compose;
                            }
                        });
                    }

                    AiModalPage::Review => {
                        if modal.proposals.is_empty() {
                            ui.label("No valid proposals returned.");
                        } else {
                            let target_fid = ctrl
                                .config
                                .folders
                                .get(modal.folder_idx)
                                .map(|f| f.id.clone());
                            for prop in &modal.proposals {
                                egui::Frame::new()
                                    .fill(p.surface)
                                    .stroke(Stroke::new(1.0, p.border_subtle))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(egui::Margin::same(12))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.label(
                                            egui::RichText::new(&prop.rule.name)
                                                .font(font_semibold(13.5))
                                                .color(p.text_primary),
                                        );
                                        if !prop.rationale.is_empty() {
                                            ui.label(
                                                egui::RichText::new(&prop.rationale)
                                                    .font(font_regular(12.0))
                                                    .color(p.text_secondary),
                                            );
                                        }
                                        ui.add_space(6.0);
                                        if primary_button(ui, "Add as Disabled Automation", p)
                                            .clicked()
                                        {
                                            let mut r = prop.rule.clone();
                                            r.enabled = false;
                                            if let Some(ref fid) = target_fid {
                                                r.scope = RuleScope::Folders {
                                                    folder_ids: vec![fid.clone()],
                                                };
                                            }
                                            added_rule = Some(r);
                                        }
                                    });
                                ui.add_space(8.0);
                            }
                        }
                    }
                });
        });

    modal.open = still_open && added_rule.is_none();
    added_rule
}

// ============================================================================
// FULL-WINDOW FROSTED DRAG-AND-DROP OVERLAY (gnifski pattern: hidden until hover!)
// ============================================================================

pub fn render_drop_overlay(ctx: &egui::Context, p: &Palette) {
    let screen = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::from(ctx.viewport_id()).with("filbert_drop_overlay"),
    ));

    painter.rect_filled(
        screen,
        CornerRadius::ZERO,
        Color32::from_rgba_unmultiplied(10, 12, 16, 215),
    );

    let card_rect = Rect::from_center_size(screen.center(), Vec2::new(430.0, 200.0));
    painter.rect_filled(card_rect, CornerRadius::same(16), p.surface);
    painter.rect_stroke(
        card_rect,
        CornerRadius::same(16),
        Stroke::new(2.0, p.accent),
        StrokeKind::Inside,
    );

    let icon_bg = Rect::from_center_size(
        Pos2::new(card_rect.center().x, card_rect.top() + 56.0),
        Vec2::splat(44.0),
    );
    painter.rect_filled(icon_bg, CornerRadius::same(11), p.accent_soft);
    draw_icon(
        &painter,
        Rect::from_center_size(icon_bg.center(), Vec2::splat(22.0)),
        Icon::Upload,
        p.accent,
    );

    painter.text(
        Pos2::new(card_rect.center().x, card_rect.top() + 106.0),
        Align2::CENTER_CENTER,
        "Drop file to build an automation",
        font_semibold(16.0),
        p.text_primary,
    );
    painter.text(
        Pos2::new(card_rect.center().x, card_rect.top() + 134.0),
        Align2::CENTER_CENTER,
        "Filbert inspects download origin, 4×6 PDF geometry, metadata, and text locally.",
        font_regular(12.0),
        p.text_secondary,
    );
}
