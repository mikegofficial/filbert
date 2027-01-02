//! Filbert v3 — Bespoke Native Rust + egui Desktop Application.
//!
//! Design language: Option B Obsidian Matte (Spotifast) + Option A Studio Blue (`#2e7cf6`).
//! Spatial layout:
//! - Zone 1 (Left, 212px): Slim obsidian rail — Brand, Nav (`Automations` / `Activity` / `Cleanup`),
//!   high-contrast `All · Active · Paused` pills, `FOLDERS` filter list, `Preferences`.
//! - Zone 2 (Center): Sleek pill command bar (`Ask Filbert, describe a rule, or press / …`),
//!   bold 26px Inter display heading, quiet typographic automation rows (zero rainbow pill-soup).
//! - Zone 3 (Right, 340px): Always-in-context Inspector (`Inspector` · `Preview` · `Advanced`)
//!   with connected vertical `When → Scope → Then` step timeline and `Live File Match` card.
//! - Bottom Bar (34px): Live daemon status dot, `Drop any file to automate`, and `Run All`.
//! - Full-window frosted drop overlay revealed strictly while dragging files over the window.

use crate::ai_client::{build_request_payload, send_request_payload, AiPromptKind};
use crate::icons::{draw_filbert_logo, draw_icon, icon_widget, Icon};
use crate::inspector::{
    detailed_action_phrase, primary_action, render_inspector_panel, rule_icon,
    rule_one_line_summary, DraftAutomation, InspectorOutcome, InspectorState, InspectorTab,
};
use crate::secrets::load_api_key;
use crate::state::AppController;
use crate::theme::{
    apply_egui_style, font_bold, font_medium, font_regular, font_semibold, install_fonts, Palette,
};
use crate::views::{
    render_activity_view, render_ai_assistant_modal, render_cleanup_view, render_drop_overlay,
    render_preferences_view, ActivityAction, AiAssistantModal, CleanupAction, PrefsAction,
    PrefsUiState,
};
use crate::widgets::{
    icon_button, icon_subtle_button, pill_button, primary_button, quiet_badge, rail_folder_row,
    rail_nav_row, section_heading, slim_toggle, subtle_button, window_control_button,
};
use egui::{Color32, CornerRadius, CursorIcon, Pos2, Rect, Stroke, StrokeKind, Ui, Vec2};
use filbert_core::ai_privacy::{generic_folder_label, parse_and_sanitize_rules, SanitizedProposal};
use filbert_core::appsweep::AppSweepScanResult;
use filbert_core::config::{builtin_templates, Action, Rule, RuleScope};
use filbert_core::engine::EvaluationResult;
use filbert_core::fingerprint::{
    infer_source_folder_from_goal, inspect_example_file, synthesize_draft_from_goal_and_examples,
    ExampleInspection, ParseConfidence, SourceFolderHint,
};
use filbert_core::ipc::DaemonStatus;
use filbert_core::metadata::format_bytes;
use filbert_core::store::{ActivityEntry, ActivityStatus};
use filbert_core::trash::TrashStats;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavPage {
    Automations,
    Activity,
    Cleanup,
    Preferences,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StateFilter {
    All,
    Active,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Selection {
    Draft,
    Rule(String),
}

pub struct FilbertApp {
    ctrl: AppController,
    palette: Palette,
    nav: NavPage,
    state_filter: StateFilter,
    folder_filter: Option<String>,
    command_input: String,
    focus_command_bar: bool,
    selection: Option<Selection>,
    active_draft: Option<DraftAutomation>,
    /// When true and viewing a Draft, display the focused 1-screen confirmation card
    /// before revealing the full 3-pane Builder/Preview/Advanced inspector.
    confirm_mode: bool,
    inspector: InspectorState,

    // Cached daemon / view data refreshed cleanly without blocking the UI thread
    daemon_status: Option<DaemonStatus>,
    last_daemon_poll: Instant,
    cached_activity: Vec<ActivityEntry>,
    activity_filter: Option<ActivityStatus>,
    cached_trash: TrashStats,
    last_app_sweep: Option<AppSweepScanResult>,
    selected_sweep: HashSet<PathBuf>,
    prefs_ui: PrefsUiState,
    ai_modal: AiAssistantModal,

    // Transient bottom toast
    toast: Option<(String, Instant)>,

    // Async workers (Live AI test, Draft AI refinement, Run Now/All, daemon status poll)
    ai_test_rx: Option<mpsc::Receiver<Option<EvaluationResult>>>,
    ai_refine_rx: Option<mpsc::Receiver<Result<Vec<SanitizedProposal>, String>>>,
    run_rx: Option<mpsc::Receiver<(bool, usize, usize)>>,
    status_rx: Option<mpsc::Receiver<Option<DaemonStatus>>>,
}

impl FilbertApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        initial_example: Option<PathBuf>,
        initial_view: Option<String>,
    ) -> Self {
        install_fonts(&cc.egui_ctx);

        let mut ctrl = AppController::new();
        let palette = Palette::resolve(
            ctrl.config.settings.theme,
            ctrl.config.settings.accent,
            &cc.egui_ctx,
        );
        apply_egui_style(&cc.egui_ctx, &palette);

        let daemon_status = ctrl.daemon_status();
        let env_view = std::env::var("FILBERT_INITIAL_VIEW").ok();
        if daemon_status.is_none()
            && ctrl.config.settings.show_tray_icon
            && env_view.is_none()
            && std::env::var_os("FILBERT_NO_AUTOSTART_DAEMON").is_none()
        {
            maybe_revive_installed_daemon_async();
        }

        let cached_activity = ctrl.get_activity(200);
        let cached_trash = ctrl.scan_trash();

        let default_sel = ctrl
            .config
            .automations
            .first()
            .map(|r| Selection::Rule(r.id.clone()));

        let mut app = Self {
            ctrl,
            palette,
            nav: NavPage::Automations,
            state_filter: StateFilter::All,
            folder_filter: None,
            command_input: String::new(),
            focus_command_bar: false,
            selection: default_sel,
            active_draft: None,
            confirm_mode: false,
            inspector: InspectorState::default(),
            daemon_status,
            last_daemon_poll: Instant::now(),
            cached_activity,
            activity_filter: None,
            cached_trash,
            last_app_sweep: None,
            selected_sweep: HashSet::new(),
            prefs_ui: PrefsUiState::default(),
            ai_modal: AiAssistantModal::default(),
            toast: None,
            ai_test_rx: None,
            ai_refine_rx: None,
            run_rx: None,
            status_rx: None,
        };

        if let Some(ex) = initial_example {
            if ex.is_file() {
                app.ingest_example_files(&[ex]);
            }
        }

        if let Some(view) = initial_view.or(env_view) {
            match view.trim().to_ascii_lowercase().as_str() {
                "automations" => app.nav = NavPage::Automations,
                "activity" => app.nav = NavPage::Activity,
                "cleanup" => app.nav = NavPage::Cleanup,
                "preferences" => app.nav = NavPage::Preferences,
                "preview" => {
                    app.nav = NavPage::Automations;
                    app.inspector.tab = InspectorTab::Preview;
                }
                "advanced" => {
                    app.nav = NavPage::Automations;
                    app.inspector.tab = InspectorTab::Advanced;
                }
                "edit-condition" => {
                    app.nav = NavPage::Automations;
                    app.inspector.tab = InspectorTab::Inspector;
                    app.inspector.inline_editor =
                        crate::inspector::ActiveInlineEditor::Condition(1);
                }
                "new-draft" => {
                    app.start_new_blank_automation();
                }
                "ai-modal" => {
                    app.nav = NavPage::Automations;
                    app.ai_modal.open = true;
                    app.ai_modal.page = crate::views::AiModalPage::Explainer;
                }
                _ => {}
            }
        }

        app
    }

    fn is_first_run_view(&self) -> bool {
        self.nav == NavPage::Automations
            && self.ctrl.config.automations.is_empty()
            && self.active_draft.is_none()
    }

    fn is_confirm_view(&self) -> bool {
        self.nav == NavPage::Automations
            && self.confirm_mode
            && self.active_draft.is_some()
            && self.selection == Some(Selection::Draft)
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn pick_example_files_dialog(&mut self) {
        let mut dlg = rfd::FileDialog::new().set_title("Choose Example File(s)");
        if let Some(dl) = dirs::download_dir() {
            dlg = dlg.set_directory(dl);
        }
        if let Some(files) = dlg.pick_files() {
            self.ingest_example_files(&files);
        }
    }

    fn ingest_example_files(&mut self, paths: &[PathBuf]) {
        let mut inspections: Vec<ExampleInspection> = Vec::new();
        for p in paths.iter().take(3) {
            if let Ok(insp) = inspect_example_file(p) {
                inspections.push(insp);
            }
        }
        if inspections.is_empty() {
            self.show_toast("Could not inspect dropped file(s).");
            return;
        }
        let scope = if let Some(parent_dir) = inspections[0].path.parent() {
            if parent_dir.is_dir() {
                let fid = self
                    .ctrl
                    .config
                    .ensure_folder_watched(parent_dir.to_path_buf());
                self.ctrl.save_config();
                RuleScope::Folders {
                    folder_ids: vec![fid],
                }
            } else {
                self.ctrl.config.default_scope()
            }
        } else {
            self.ctrl.config.default_scope()
        };

        let goal = self.command_input.trim().to_string();
        let synth = synthesize_draft_from_goal_and_examples(&goal, &inspections, scope);
        self.active_draft = Some(DraftAutomation {
            goal_text: goal,
            examples: inspections,
            clues: synth.clues,
            explanation: synth.explanation,
            confidence: synth.confidence,
            rule: synth.rule,
        });
        self.command_input.clear();
        self.nav = NavPage::Automations;
        self.selection = Some(Selection::Draft);
        self.confirm_mode = true;
        self.inspector.tab = InspectorTab::Inspector;
        self.inspector.inline_editor = crate::inspector::ActiveInlineEditor::None;
        self.inspector.invalidate_preview();
        self.show_toast("Draft built from example file — review and turn on.");
    }

    fn create_draft_from_goal(&mut self, goal_text: &str) {
        let trimmed = goal_text.trim();
        if trimmed.is_empty() {
            return;
        }
        let scope = match infer_source_folder_from_goal(trimmed) {
            Some(SourceFolderHint::AllWatched) => RuleScope::AllWatched,
            Some(SourceFolderHint::FolderPath(src_dir)) => {
                if let Some(existing) = self.ctrl.config.folders.iter().find(|f| {
                    f.path == src_dir
                        || (src_dir
                            .file_name()
                            .is_some_and(|n| f.name.eq_ignore_ascii_case(&n.to_string_lossy())))
                }) {
                    RuleScope::Folders {
                        folder_ids: vec![existing.id.clone()],
                    }
                } else if src_dir.is_dir() {
                    let fid = self.ctrl.config.ensure_folder_watched(src_dir);
                    self.ctrl.save_config();
                    RuleScope::Folders {
                        folder_ids: vec![fid],
                    }
                } else {
                    match &self.folder_filter {
                        Some(fid) => RuleScope::Folders {
                            folder_ids: vec![fid.clone()],
                        },
                        None => self.ctrl.config.default_scope(),
                    }
                }
            }
            None => match &self.folder_filter {
                Some(fid) => RuleScope::Folders {
                    folder_ids: vec![fid.clone()],
                },
                None => self.ctrl.config.default_scope(),
            },
        };
        let existing_examples = self
            .active_draft
            .as_ref()
            .map(|d| d.examples.clone())
            .unwrap_or_default();
        let synth = synthesize_draft_from_goal_and_examples(trimmed, &existing_examples, scope);
        let is_ambiguous = matches!(synth.confidence, ParseConfidence::Ambiguous { .. });
        self.active_draft = Some(DraftAutomation {
            goal_text: trimmed.to_string(),
            examples: existing_examples,
            clues: synth.clues,
            explanation: synth.explanation,
            confidence: synth.confidence,
            rule: synth.rule,
        });
        self.command_input.clear();
        self.nav = NavPage::Automations;
        self.selection = Some(Selection::Draft);
        self.confirm_mode = true;
        self.inspector.tab = InspectorTab::Inspector;
        self.inspector.inline_editor = crate::inspector::ActiveInlineEditor::None;
        self.inspector.invalidate_preview();

        // Auto-handoff strictly to local loopback AI (Ollama / local OpenAI) when enabled and
        // the offline parser flags ambiguous phrasing. Cloud providers stay strictly manual opt-in.
        if is_ambiguous
            && self.ctrl.config.ai.enabled
            && !self.ctrl.config.ai.provider.is_cloud()
            && !self.inspector.ai_refine_busy
        {
            self.spawn_refine_draft_with_ai();
        }
    }

    fn start_new_blank_automation(&mut self) {
        let mut r = Rule::new("New Automation");
        r.enabled = false;
        r.scope = match &self.folder_filter {
            Some(fid) => RuleScope::Folders {
                folder_ids: vec![fid.clone()],
            },
            None => self.ctrl.config.default_scope(),
        };
        r.actions = vec![Action::MoveToTrash];
        self.active_draft = Some(DraftAutomation {
            goal_text: String::new(),
            examples: Vec::new(),
            clues: Vec::new(),
            explanation: String::new(),
            confidence: ParseConfidence::High,
            rule: r,
        });
        self.nav = NavPage::Automations;
        self.selection = Some(Selection::Draft);
        self.confirm_mode = false;
        self.inspector.tab = InspectorTab::Inspector;
        self.inspector.inline_editor = crate::inspector::ActiveInlineEditor::None;
        self.inspector.invalidate_preview();
    }

    fn duplicate_rule_by_id(&mut self, rule_id: &str) {
        let Some(pos) = self
            .ctrl
            .config
            .automations
            .iter()
            .position(|r| r.id == rule_id)
        else {
            return;
        };
        let mut copy = self.ctrl.config.automations[pos].clone();
        copy.id = Uuid::new_v4().to_string();
        copy.name = format!("{} (Copy)", copy.name);
        copy.enabled = false; // Always stage duplicates paused so user reviews before firing
        let new_id = copy.id.clone();
        let new_name = copy.name.clone();
        self.ctrl.config.automations.insert(pos + 1, copy);
        self.ctrl.save_config();
        self.selection = Some(Selection::Rule(new_id));
        self.inspector.inline_editor = crate::inspector::ActiveInlineEditor::None;
        self.inspector.invalidate_preview();
        self.show_toast(format!("Duplicated as \"{new_name}\" (paused)"));
    }

    fn trigger_run_all(&mut self) {
        if self.inspector.run_busy {
            return;
        }
        self.inspector.run_busy = true;
        self.show_toast("Running automations in background…");
        let fid = self.folder_filter.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut tmp = AppController::new();
            let reps = tmp.run_now(fid.as_deref());
            let acted: usize = reps.iter().map(|r| r.actions_executed).sum();
            let scanned: usize = reps.iter().map(|r| r.scanned_files).sum();
            let _ = tx.send((true, scanned, acted));
        });
        self.run_rx = Some(rx);
    }

    fn trigger_run_rule(&mut self, rid: String) {
        if self.inspector.run_busy {
            return;
        }
        self.inspector.run_busy = true;
        self.show_toast("Running automation in background…");
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut tmp = AppController::new();
            let reps = tmp.run_rule(&rid);
            let acted: usize = reps.iter().map(|r| r.actions_executed).sum();
            let scanned: usize = reps.iter().map(|r| r.scanned_files).sum();
            let _ = tx.send((false, scanned, acted));
        });
        self.run_rx = Some(rx);
    }

    fn spawn_live_ai_test(&mut self, rule: Rule, file: PathBuf) {
        self.inspector.ai_test_busy = true;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut tmp_ctrl = AppController::new();
            let res = tmp_ctrl.evaluate_rule_live_ai(&rule, &file);
            let _ = tx.send(res);
        });
        self.ai_test_rx = Some(rx);
    }

    fn spawn_refine_draft_with_ai(&mut self) {
        let Some(ref draft) = self.active_draft else {
            return;
        };
        let settings = self.ctrl.config.ai.clone();
        let (api_key, _) = load_api_key(settings.provider, &self.ctrl.session_keys);
        let first_folder = self
            .ctrl
            .config
            .folders_for_rule(&draft.rule)
            .first()
            .map(|f| f.path.clone())
            .or_else(dirs::download_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let folder_label = generic_folder_label(&first_folder);
        let ignores = self.ctrl.config.settings.ignore_patterns.clone();

        let kind = if !draft.examples.is_empty() {
            AiPromptKind::RefineFromExamples {
                user_prompt: draft.goal_text.clone(),
                folder_label,
                examples: draft.examples.iter().map(ExampleInspection::redacted_summary).collect(),
            }
        } else {
            AiPromptKind::DescribeRule {
                user_prompt: draft.goal_text.clone(),
                folder_label,
            }
        };

        let payload = match build_request_payload(&settings, &kind) {
            Ok(p) => p,
            Err(e) => {
                self.show_toast(e);
                return;
            }
        };

        self.inspector.ai_refine_busy = true;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let res = send_request_payload(&payload, api_key.as_ref())
                .and_then(|raw| parse_and_sanitize_rules(&raw, &first_folder, &ignores));
            let _ = tx.send(res);
        });
        self.ai_refine_rx = Some(rx);
    }

    fn poll_background_tasks(&mut self, ctx: &egui::Context) {
        // Non-blocking periodic daemon status poll (every 4s on a background thread)
        if let Some(ref rx) = self.status_rx {
            match rx.try_recv() {
                Ok(st) => {
                    let prev_actions = self
                        .daemon_status
                        .as_ref()
                        .map(|s| s.total_actions_session);
                    let next_actions = st.as_ref().map(|s| s.total_actions_session);
                    self.daemon_status = st;
                    self.status_rx = None;
                    // If the background daemon executed actions since our last poll, sync
                    // activity and per-rule handled counters so the UI stays live!
                    if next_actions.is_some() && next_actions != prev_actions {
                        self.ctrl.reload_state();
                        self.cached_activity = self.ctrl.get_activity(200);
                        self.inspector.invalidate_preview();
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(120));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.status_rx = None;
                }
            }
        } else if self.last_daemon_poll.elapsed() >= Duration::from_secs(4) {
            self.last_daemon_poll = Instant::now();
            let sock = self.ctrl.paths.socket_path.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let st = match filbert_core::ipc::send_request(
                    &sock,
                    &filbert_core::ipc::IpcRequest::GetStatus,
                ) {
                    Ok(filbert_core::ipc::IpcResponse::Status(s)) => Some(s),
                    _ => None,
                };
                let _ = tx.send(st);
            });
            self.status_rx = Some(rx);
        }

        // Poll async Run Now / Run All worker
        if let Some(ref rx) = self.run_rx {
            match rx.try_recv() {
                Ok((is_all, scanned, acted)) => {
                    self.inspector.run_busy = false;
                    self.run_rx = None;
                    self.ctrl.reload_state();
                    self.cached_activity = self.ctrl.get_activity(200);
                    self.cached_trash = self.ctrl.scan_trash();
                    self.inspector.invalidate_preview();
                    if is_all {
                        self.show_toast(format!(
                            "Scanned {scanned} files — {acted} action{} run.",
                            if acted == 1 { "" } else { "s" }
                        ));
                    } else {
                        self.show_toast(format!(
                            "Ran automation — {acted} file{} handled.",
                            if acted == 1 { "" } else { "s" }
                        ));
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.inspector.run_busy = false;
                    self.run_rx = None;
                }
            }
        }

        // Poll Live AI Test worker
        if let Some(ref rx) = self.ai_test_rx {
            match rx.try_recv() {
                Ok(eval_opt) => {
                    self.inspector.ai_test_busy = false;
                    self.ai_test_rx = None;
                    self.ctrl.reload_state();
                    if let Some(eval) = eval_opt {
                        self.inspector.cached_eval = Some(eval);
                        self.show_toast("AI Smart Match test finished.");
                    } else {
                        self.show_toast("AI Smart Match test returned no result.");
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.inspector.ai_test_busy = false;
                    self.ai_test_rx = None;
                }
            }
        }

        // Poll Draft AI Refine worker
        if let Some(ref rx) = self.ai_refine_rx {
            match rx.try_recv() {
                Ok(Ok(mut proposals)) => {
                    self.inspector.ai_refine_busy = false;
                    self.ai_refine_rx = None;
                    if let Some(first) = proposals.drain(..).next() {
                        if let Some(ref mut draft) = self.active_draft {
                            let scope = draft.rule.scope.clone();
                            draft.rule = first.rule;
                            draft.rule.scope = scope;
                            draft.confidence = ParseConfidence::High;
                            draft.explanation = format!("Refined with AI: {}", first.rationale);
                            self.inspector.invalidate_preview();
                        }
                        self.show_toast("Draft refined using redacted clues.");
                    } else {
                        self.show_toast("AI returned no changes.");
                    }
                }
                Ok(Err(e)) => {
                    self.inspector.ai_refine_busy = false;
                    self.ai_refine_rx = None;
                    self.show_toast(format!("AI refine failed: {e}"));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(80));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.inspector.ai_refine_busy = false;
                    self.ai_refine_rx = None;
                }
            }
        }

        if self.ai_modal.busy {
            ctx.request_repaint_after(Duration::from_millis(80));
        }

        // Expire transient toast after 4.5s
        if let Some((_, at)) = &self.toast {
            if at.elapsed() >= Duration::from_secs(4) {
                self.toast = None;
            } else {
                ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
    }

    fn step_automation_selection(&mut self, delta: isize) {
        let visible_ids: Vec<String> = self
            .ctrl
            .config
            .automations
            .iter()
            .filter(|rule| {
                if let Some(ref fid) = self.folder_filter {
                    if !rule.scope.includes_folder(fid) {
                        return false;
                    }
                }
                match self.state_filter {
                    StateFilter::All => true,
                    StateFilter::Active => rule.enabled,
                    StateFilter::Paused => !rule.enabled,
                }
            })
            .map(|r| r.id.clone())
            .collect();

        if visible_ids.is_empty() {
            return;
        }
        let cur_pos = match &self.selection {
            Some(Selection::Rule(rid)) => visible_ids.iter().position(|id| id == rid),
            _ => None,
        };
        let next_idx = match cur_pos {
            Some(i) => (i as isize + delta).clamp(0, visible_ids.len() as isize - 1) as usize,
            None => 0,
        };
        self.selection = Some(Selection::Rule(visible_ids[next_idx].clone()));
        self.inspector.inline_editor = crate::inspector::ActiveInlineEditor::None;
        self.inspector.custom_sample = None;
        self.inspector.invalidate_preview();
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let wants_kb = ctx.egui_wants_keyboard_input();
        let (
            new_rule,
            open_prefs,
            run_all,
            open_folder_picker,
            dup_rule,
            close_win,
            focus_bar,
            nav_up,
            nav_down,
            escape,
        ) = ctx.input(|i| {
            (
                i.modifiers.command && i.key_pressed(egui::Key::N),
                i.modifiers.command && i.key_pressed(egui::Key::Comma),
                i.modifiers.command && i.key_pressed(egui::Key::R),
                i.modifiers.command && i.key_pressed(egui::Key::O),
                i.modifiers.command && i.key_pressed(egui::Key::D),
                i.modifiers.command && i.key_pressed(egui::Key::W),
                !wants_kb && i.key_pressed(egui::Key::Slash),
                !wants_kb && !i.modifiers.any() && i.key_pressed(egui::Key::ArrowUp),
                !wants_kb && !i.modifiers.any() && i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::Escape),
            )
        });

        if close_win {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if new_rule {
            self.start_new_blank_automation();
        } else if open_prefs {
            self.nav = NavPage::Preferences;
        } else if run_all {
            self.trigger_run_all();
        } else if dup_rule {
            if let Some(Selection::Rule(rid)) = self.selection.clone() {
                self.duplicate_rule_by_id(&rid);
            }
        } else if focus_bar {
            self.focus_command_bar = true;
        } else if (nav_up || nav_down)
            && self.nav == NavPage::Automations
            && !self.is_first_run_view()
            && !self.is_confirm_view()
        {
            self.step_automation_selection(if nav_up { -1 } else { 1 });
        } else if escape {
            if self.ai_modal.open {
                self.ai_modal.open = false;
            } else if self.confirm_mode {
                self.confirm_mode = false;
            } else if self.nav == NavPage::Preferences {
                self.nav = NavPage::Automations;
            }
        }

        if open_folder_picker {
            if let Some(dir) = rfd::FileDialog::new()
                .set_title("Choose Folder to Watch")
                .pick_folder()
            {
                let name = dir
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| dir.to_string_lossy().to_string());
                self.ctrl.config.ensure_folder_watched(dir);
                self.ctrl.save_config();
                self.show_toast(format!("Watching \"{name}\""));
            }
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|df| df.path().to_path_buf())
                .filter(|p| p.is_file())
                .collect()
        });
        if !dropped.is_empty() {
            self.ingest_example_files(&dropped);
        }
    }

    // ========================================================================
    // INTEGRATED BORDERLESS CSD TOP HEADER BAR (or Clean Toolbar with Native Titlebar)
    // ========================================================================

    fn render_integrated_header_bar(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let ctx = ui.ctx().clone();
        let header_rect = ui.max_rect();
        let native_decorations = self.ctrl.config.settings.use_native_decorations;

        let mut switch_to_native_titlebar = false;
        if !native_decorations {
            // Dragging any empty header region moves the borderless window; double-click maximizes.
            let drag_resp = ui.interact(
                header_rect,
                ui.scope_id().with("csd_titlebar_drag"),
                egui::Sense::click_and_drag(),
            );
            if drag_resp.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            if drag_resp.double_clicked() {
                let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
            }
            drag_resp.context_menu(|ui| {
                ui.set_min_width(240.0);
                if ui.button("Minimize").clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    ui.close();
                }
                let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                if ui
                    .button(if is_max { "Restore Window" } else { "Maximize Window" })
                    .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                    ui.close();
                }
                ui.separator();
                if ui.button("Use System Window Titlebar").clicked() {
                    switch_to_native_titlebar = true;
                    ui.close();
                }
                ui.separator();
                if ui
                    .button("Close Window (Watcher Stays in Menu Bar)")
                    .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    ui.close();
                }
            });
        }
        if switch_to_native_titlebar {
            self.ctrl.config.settings.use_native_decorations = true;
            self.ctrl.save_config();
            ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(true));
        }

        ui.horizontal_centered(|ui| {
            // Left: Brand identity aligned with Left Rail + Canvas padding
            ui.allocate_ui_with_layout(
                Vec2::new(216.0, 34.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let (logo_r, _) =
                        ui.allocate_exact_size(Vec2::splat(23.0), egui::Sense::hover());
                    draw_filbert_logo(ui.painter(), logo_r, p.accent);
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Filbert")
                            .font(font_bold(16.0))
                            .color(p.text_primary),
                    );
                },
            );

            // Center: Clear Quick Rule Composer Pill + consolidated + New menu
            // Hidden during First Run & Confirm mode so only one primary CTA exists on screen.
            if !self.is_first_run_view() && !self.is_confirm_view() {
                let right_controls_w = if native_decorations { 92.0 } else { 186.0 };
                let bar_w = (ui.available_width() - right_controls_w).clamp(240.0, 520.0);
                let (bar_rect, _) =
                    ui.allocate_exact_size(Vec2::new(bar_w, 32.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(bar_rect, CornerRadius::same(16), p.input_bg);
                ui.painter().rect_stroke(
                    bar_rect,
                    CornerRadius::same(16),
                    Stroke::new(1.0, p.border_subtle),
                    StrokeKind::Inside,
                );

                let has_text = !self.command_input.trim().is_empty();
                ui.scope_builder(
                    egui::UiBuilder::new().max_rect(bar_rect.shrink2(Vec2::new(11.0, 0.0))),
                    |ui| {
                        ui.horizontal_centered(|ui| {
                            icon_widget(
                                ui,
                                Icon::Sparkles,
                                13.5,
                                if has_text { p.accent } else { p.text_muted },
                            );
                            ui.add_space(2.0);
                            let tail_w = if has_text { 76.0 } else { 28.0 };
                            let input_w = (ui.available_width() - tail_w).max(110.0);
                            let resp = ui.add_sized(
                                [input_w, bar_rect.height()],
                                egui::TextEdit::singleline(&mut self.command_input)
                                    .frame(egui::Frame::NONE)
                                    .margin(egui::Margin::ZERO)
                                    .align(egui::Align2::LEFT_CENTER)
                                    .font(font_regular(12.8))
                                    .hint_text("Describe a rule (e.g. Delete old eBay labels) or drop a file…"),
                            );
                            if self.focus_command_bar {
                                resp.request_focus();
                                self.focus_command_bar = false;
                            }
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                let goal = self.command_input.clone();
                                self.create_draft_from_goal(&goal);
                            }
                            if has_text {
                                if primary_button(ui, "Build", &p).clicked() {
                                    let goal = self.command_input.clone();
                                    self.create_draft_from_goal(&goal);
                                }
                            } else if icon_button(
                                ui,
                                Icon::Paperclip,
                                24.0,
                                13.5,
                                "Pick an example file (like an eBay shipping label PDF)…",
                                &p,
                            )
                            .clicked()
                            {
                                self.pick_example_files_dialog();
                            }
                        });
                    },
                );

                ui.add_space(8.0);

                // Consolidated quiet `+ New` menu (Templates + Sample File + Blank rule)
                let new_menu_id = ui.make_persistent_id("consolidated_new_menu");
                let new_btn = subtle_button(ui, "+ New", &p);
                egui::Popup::menu(&new_btn)
                    .id(new_menu_id)
                    .show(|ui| {
                        ui.set_min_width(270.0);
                        ui.label(
                            egui::RichText::new("FROM A TEMPLATE")
                                .font(font_semibold(10.5))
                                .color(p.text_muted),
                        );
                        ui.add_space(2.0);
                        for tpl in builtin_templates() {
                            if ui.button(tpl.name).on_hover_text(tpl.summary).clicked() {
                                let mut r = (tpl.build)();
                                r.enabled = false;
                                r.scope = self.ctrl.config.default_scope();
                                self.active_draft = Some(DraftAutomation {
                                    goal_text: r.name.clone(),
                                    examples: Vec::new(),
                                    clues: Vec::new(),
                                    explanation: r.description.clone(),
                                    confidence: ParseConfidence::High,
                                    rule: r,
                                });
                                self.nav = NavPage::Automations;
                                self.selection = Some(Selection::Draft);
                                self.confirm_mode = true;
                                self.inspector.tab = InspectorTab::Inspector;
                                self.inspector.inline_editor =
                                    crate::inspector::ActiveInlineEditor::None;
                                self.inspector.invalidate_preview();
                                ui.close();
                            }
                        }
                        ui.separator();
                        if ui.button("From a sample file…").clicked() {
                            self.pick_example_files_dialog();
                            ui.close();
                        }
                        if ui.button("Blank manual rule…").clicked() {
                            self.start_new_blank_automation();
                            ui.close();
                        }
                    });
            }

            // Right: Native-style circular CSD Window Controls (`–`, `□`, `×`) when custom chrome is active
            if !native_decorations {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if window_control_button(ui, Icon::X, true, "Close (Ctrl+W)", &p).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    let max_icon = if is_max {
                        Icon::WindowRestore
                    } else {
                        Icon::WindowMaximize
                    };
                    let max_tip = if is_max { "Restore" } else { "Maximize" };
                    if window_control_button(ui, max_icon, false, max_tip, &p).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                    }
                    if window_control_button(ui, Icon::WindowMinimize, false, "Minimize", &p)
                        .clicked()
                    {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                });
            }
        });
    }

    // ========================================================================
    // ZONE 1: SLIM LEFT RAIL
    // ========================================================================

    fn render_left_rail(&mut self, ui: &mut Ui) {
        let p = self.palette;

        // Primary Nav
        let total_rules = self.ctrl.config.automations.len();
        if rail_nav_row(
            ui,
            Icon::Zap,
            "Automations",
            Some(total_rules),
            self.nav == NavPage::Automations,
            &p,
        )
        .clicked()
        {
            self.nav = NavPage::Automations;
        }
        if rail_nav_row(
            ui,
            Icon::Clock,
            "Activity",
            None,
            self.nav == NavPage::Activity,
            &p,
        )
        .clicked()
        {
            self.cached_activity = self.ctrl.get_activity(200);
            self.nav = NavPage::Activity;
        }
        if rail_nav_row(
            ui,
            Icon::Trash,
            "Cleanup",
            None,
            self.nav == NavPage::Cleanup,
            &p,
        )
        .clicked()
        {
            self.cached_trash = self.ctrl.scan_trash();
            self.nav = NavPage::Cleanup;
        }

        ui.add_space(14.0);

        // Spotifast-style crisp pure-white active filter pill group (`All` · `Active` · `Paused`)
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            for (lbl, st) in [
                ("All", StateFilter::All),
                ("Active", StateFilter::Active),
                ("Paused", StateFilter::Paused),
            ] {
                if pill_button(ui, lbl, self.state_filter == st, &p).clicked() {
                    self.state_filter = st;
                    self.nav = NavPage::Automations;
                }
            }
        });

        ui.add_space(18.0);

        // Quiet WATCHED FOLDERS section (clarifies source watch folders vs move destinations)
        ui.horizontal(|ui| {
            section_heading(ui, "WATCHED FOLDERS", &p);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icon_button(ui, Icon::Plus, 22.0, 12.5, "Watch another folder (Ctrl+O)", &p)
                    .clicked()
                {
                    if let Some(dir) = rfd::FileDialog::new()
                        .set_title("Choose Folder to Watch")
                        .pick_folder()
                    {
                        let name = dir
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| dir.to_string_lossy().to_string());
                        self.ctrl.config.ensure_folder_watched(dir);
                        self.ctrl.save_config();
                        self.show_toast(format!("Watching \"{name}\""));
                    }
                }
            });
        });

        ui.add_space(6.0);

        if rail_folder_row(
            ui,
            Icon::Folder,
            "All Folders",
            Some(total_rules),
            self.nav == NavPage::Automations && self.folder_filter.is_none(),
            &p,
        )
        .clicked()
        {
            self.folder_filter = None;
            self.nav = NavPage::Automations;
        }

        let folders_snap: Vec<(String, String, PathBuf, usize)> = self
            .ctrl
            .config
            .folders
            .iter()
            .map(|f| {
                let c = self.ctrl.config.rules_for_folder(&f.id).len();
                (f.id.clone(), f.name.clone(), f.path.clone(), c)
            })
            .collect();

        let mut run_folder_id: Option<String> = None;
        let mut remove_folder_id: Option<(String, String)> = None;
        let mut edit_ignore_dir: Option<PathBuf> = None;

        for (fid, fname, fpath, count) in folders_snap {
            let active = self.nav == NavPage::Automations
                && self.folder_filter.as_deref() == Some(fid.as_str());
            let f_resp = rail_folder_row(ui, Icon::Folder, &fname, Some(count), active, &p);
            if f_resp.clicked() {
                self.folder_filter = Some(fid.clone());
                self.nav = NavPage::Automations;
            }
            f_resp.context_menu(|ui| {
                ui.set_min_width(210.0);
                if ui.button("Run Folder Rules Now").clicked() {
                    run_folder_id = Some(fid.clone());
                    ui.close();
                }
                if ui.button("Open in File Manager").clicked() {
                    let mut cmd = std::process::Command::new("xdg-open");
                    cmd.arg(&fpath);
                    let _ = filbert_core::metadata::spawn_and_reap(cmd);
                    ui.close();
                }
                if ui.button("Open / Create .filbertignore").clicked() {
                    edit_ignore_dir = Some(fpath.clone());
                    ui.close();
                }
                ui.separator();
                if ui.button("Stop Watching Folder").clicked() {
                    remove_folder_id = Some((fid.clone(), fname.clone()));
                    ui.close();
                }
            });
        }

        if let Some(fid) = run_folder_id {
            if !self.inspector.run_busy {
                self.inspector.run_busy = true;
                self.show_toast("Running folder rules in background…");
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    let mut tmp = AppController::new();
                    let reps = tmp.run_now(Some(&fid));
                    let acted: usize = reps.iter().map(|r| r.actions_executed).sum();
                    let scanned: usize = reps.iter().map(|r| r.scanned_files).sum();
                    let _ = tx.send((true, scanned, acted));
                });
                self.run_rx = Some(rx);
            }
        }
        if let Some(dir) = edit_ignore_dir {
            let ignore_file = dir.join(filbert_core::engine::FILBERTIGNORE_FILENAME);
            if !ignore_file.exists() {
                let starter = "# .filbertignore — patterns ignored by Filbert in this folder\n# Examples:\n# *.iso\n# keep-folder/\n# taxes/2026-*.pdf\n";
                let _ = std::fs::write(&ignore_file, starter);
            }
            let mut cmd = std::process::Command::new("xdg-open");
            cmd.arg(&ignore_file);
            let _ = filbert_core::metadata::spawn_and_reap(cmd);
            self.show_toast(format!("Opened {}", ignore_file.display()));
        }
        if let Some((fid, fname)) = remove_folder_id {
            self.ctrl.config.folders.retain(|f| f.id != fid);
            if self.folder_filter.as_deref() == Some(fid.as_str()) {
                self.folder_filter = None;
            }
            self.ctrl.save_config();
            self.show_toast(format!("Stopped watching \"{fname}\""));
        }

        // Bottom pinned Preferences + subtle version
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                if icon_button(
                    ui,
                    Icon::Settings,
                    28.0,
                    15.5,
                    "Preferences & AI Setup (Ctrl+,)",
                    &p,
                )
                .clicked()
                {
                    self.nav = if self.nav == NavPage::Preferences {
                        NavPage::Automations
                    } else {
                        NavPage::Preferences
                    };
                }
                if ui
                    .add(
                        egui::Label::new(
                            egui::RichText::new("Preferences")
                                .font(font_medium(12.5))
                                .color(if self.nav == NavPage::Preferences {
                                    p.text_primary
                                } else {
                                    p.text_secondary
                                }),
                        )
                        .sense(egui::Sense::click()),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    self.nav = NavPage::Preferences;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                            .font(font_regular(11.0))
                            .color(p.text_muted),
                    );
                });
            });
            ui.add_space(6.0);
            let w = ui.available_width();
            let (r, _) = ui.allocate_exact_size(Vec2::new(w, 1.0), egui::Sense::hover());
            ui.painter().line_segment(
                [Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y)],
                Stroke::new(1.0, p.border_subtle),
            );
        });
    }

    // ========================================================================
    // ZONE 2: AUTOMATIONS MAIN CANVAS
    // ========================================================================

    fn render_first_run_canvas(&mut self, ui: &mut Ui) {
        let p = self.palette;
        egui::ScrollArea::vertical()
            .id_salt("first_run_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(28.0);
                let card_w = ui.available_width().min(540.0);
                ui.vertical_centered(|ui| {
                    ui.set_max_width(card_w);

                    // Centered brand badge
                    let (badge_rect, _) =
                        ui.allocate_exact_size(Vec2::splat(52.0), egui::Sense::hover());
                    ui.painter()
                        .rect_filled(badge_rect, CornerRadius::same(16), p.accent_soft);
                    draw_filbert_logo(ui.painter(), badge_rect.shrink(11.0), p.accent);

                    ui.add_space(12.0);
                    ui.label(
                        egui::RichText::new("What should Filbert clean up first?")
                            .font(font_bold(24.0))
                            .color(p.text_primary),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(
                            "Everything runs locally. You'll preview matching files before anything turns on.",
                        )
                        .font(font_regular(13.0))
                        .color(p.text_secondary),
                    );

                    ui.add_space(20.0);

                    // Single hero goal composer + sample file drop zone
                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.border_subtle))
                        .corner_radius(CornerRadius::same(18))
                        .inner_margin(egui::Margin::same(16))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());

                            // Goal pill input
                            let pill_h = 40.0;
                            let (bar_rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), pill_h),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(
                                bar_rect,
                                CornerRadius::same(20),
                                p.input_bg,
                            );
                            ui.painter().rect_stroke(
                                bar_rect,
                                CornerRadius::same(20),
                                Stroke::new(1.0, p.border_subtle),
                                StrokeKind::Inside,
                            );
                            let mut submit_goal = false;
                            ui.scope_builder(
                                egui::UiBuilder::new()
                                    .max_rect(bar_rect.shrink2(Vec2::new(12.0, 0.0))),
                                |ui| {
                                    ui.horizontal_centered(|ui| {
                                        icon_widget(ui, Icon::Sparkles, 15.0, p.accent);
                                        ui.add_space(4.0);
                                        let input_w = (ui.available_width() - 78.0).max(120.0);
                                        let resp = ui.add_sized(
                                            [input_w, pill_h],
                                            egui::TextEdit::singleline(&mut self.command_input)
                                                .frame(egui::Frame::NONE)
                                                .margin(egui::Margin::ZERO)
                                                .align(egui::Align2::LEFT_CENTER)
                                                .font(font_regular(13.2))
                                                .hint_text(
                                                    "Describe a goal, e.g. Delete old eBay labels",
                                                ),
                                        );
                                        if resp.lost_focus()
                                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                        {
                                            submit_goal = true;
                                        }
                                        if primary_button(ui, "Build", &p).clicked() {
                                            submit_goal = true;
                                        }
                                    });
                                },
                            );
                            if submit_goal && !self.command_input.trim().is_empty() {
                                let goal = self.command_input.clone();
                                self.create_draft_from_goal(&goal);
                            }

                            ui.add_space(10.0);

                            // Dashed sample file drop zone trigger
                            let drop_resp = subtle_button(
                                ui,
                                "Drop a file here — or pick a sample eBay label PDF…",
                                &p,
                            );
                            if drop_resp.clicked() {
                                self.pick_example_files_dialog();
                            }
                        });

                    ui.add_space(20.0);

                    // 3 one-click starter cards
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Min), |ui| {
                        section_heading(ui, "OR START IN ONE CLICK", &p);
                    });
                    ui.add_space(8.0);

                    let tpls = builtin_templates();
                    let picks: Vec<_> = tpls
                        .iter()
                        .filter(|t| {
                            let n = t.name.to_ascii_lowercase();
                            n.contains("ebay")
                                || n.contains("screenshot")
                                || n.contains("invoice")
                        })
                        .take(3)
                        .collect();
                    let starters: Vec<_> = if picks.len() >= 3 {
                        picks
                    } else {
                        tpls.iter().take(3).collect()
                    };

                    let mut chosen_tpl = None;
                    for (idx, tpl) in starters.iter().enumerate() {
                        let resp = egui::Frame::new()
                            .fill(p.surface)
                            .stroke(Stroke::new(1.0, p.border_subtle))
                            .corner_radius(CornerRadius::same(14))
                            .inner_margin(egui::Margin::symmetric(14, 12))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let (irec, _) = ui.allocate_exact_size(
                                        Vec2::splat(36.0),
                                        egui::Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        irec,
                                        CornerRadius::same(11),
                                        p.accent_soft,
                                    );
                                    let icon = match idx {
                                        0 => Icon::Trash,
                                        1 => Icon::Image,
                                        _ => Icon::Sparkles,
                                    };
                                    draw_icon(ui.painter(), irec.shrink(9.0), icon, p.accent);
                                    ui.add_space(10.0);
                                    ui.vertical(|ui| {
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(tpl.name)
                                                        .font(font_semibold(13.5))
                                                        .color(p.text_primary),
                                                );
                                            },
                                        );
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.label(
                                                    egui::RichText::new(tpl.summary)
                                                        .font(font_regular(11.8))
                                                        .color(p.text_secondary),
                                                );
                                            },
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                egui::RichText::new("→")
                                                    .font(font_semibold(14.0))
                                                    .color(p.text_muted),
                                            );
                                        },
                                    );
                                });
                            })
                            .response
                            .interact(egui::Sense::click())
                            .on_hover_cursor(CursorIcon::PointingHand);
                        if resp.clicked() {
                            chosen_tpl = Some(*tpl);
                        }
                        ui.add_space(8.0);
                    }

                    if let Some(tpl) = chosen_tpl {
                        let mut r = (tpl.build)();
                        r.enabled = false;
                        r.scope = self.ctrl.config.default_scope();
                        self.active_draft = Some(DraftAutomation {
                            goal_text: r.name.clone(),
                            examples: Vec::new(),
                            clues: Vec::new(),
                            explanation: r.description.clone(),
                            confidence: ParseConfidence::High,
                            rule: r,
                        });
                        self.selection = Some(Selection::Draft);
                        self.confirm_mode = true;
                        self.inspector.invalidate_preview();
                    }

                    ui.add_space(6.0);
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("or build a rule manually")
                                    .font(font_medium(12.2))
                                    .color(p.text_muted)
                                    .underline(),
                            )
                            .frame(false),
                        )
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .clicked()
                    {
                        self.start_new_blank_automation();
                    }
                });
            });
    }

    fn render_confirm_canvas(&mut self, ui: &mut Ui) {
        let p = self.palette;
        let Some(draft_snap) = self.active_draft.clone() else {
            self.confirm_mode = false;
            return;
        };
        let folders_snap = self.ctrl.config.folders.clone();
        let summary = rule_one_line_summary(&draft_snap.rule, &folders_snap);
        let preview = self.ctrl.preview_rule_scope(&draft_snap.rule);
        let uses_ai = draft_snap.rule.uses_ai_smart_match();
        let ai_disabled = !self.ctrl.config.ai.enabled;

        let is_trash = draft_snap.rule.has_trash_action();
        let action_detail = primary_action(&draft_snap.rule)
            .map(detailed_action_phrase)
            .unwrap_or_else(|| "No action".into());
        let scope_detail = draft_snap.rule.scope_label(&folders_snap);

        let mut action_back = false;
        let mut action_turn_on = false;
        let mut action_customize = false;
        let mut action_refine_ai = false;
        let mut action_open_ai = false;

        egui::ScrollArea::vertical()
            .id_salt("confirm_draft_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_space(32.0);
                let card_w = ui.available_width().min(520.0);
                ui.vertical_centered(|ui| {
                    ui.set_max_width(card_w);

                    egui::Frame::new()
                        .fill(p.surface)
                        .stroke(Stroke::new(1.0, p.border_subtle))
                        .corner_radius(CornerRadius::same(18))
                        .inner_margin(egui::Margin::same(24))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());

                            // Top badge + Back link
                            ui.horizontal(|ui| {
                                quiet_badge(ui, "Review before turning on", p.accent, p.accent_soft);
                                if is_trash {
                                    quiet_badge(ui, "Moves to Trash", p.danger, p.danger_soft);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .add(
                                                egui::Button::new(
                                                    egui::RichText::new("← Back")
                                                        .font(font_medium(12.2))
                                                        .color(p.text_secondary),
                                                )
                                                .frame(false),
                                            )
                                            .on_hover_cursor(CursorIcon::PointingHand)
                                            .clicked()
                                        {
                                            action_back = true;
                                        }
                                    },
                                );
                            });

                            ui.add_space(14.0);

                            ui.label(
                                egui::RichText::new(&draft_snap.rule.name)
                                    .font(font_bold(20.0))
                                    .color(p.text_primary),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                egui::RichText::new(&summary)
                                    .font(font_regular(13.5))
                                    .color(p.text_secondary),
                            );

                            ui.add_space(12.0);

                            // Explicit Action & Folder Verification Banner (makes destination / Trash impossible to miss)
                            let (banner_bg, banner_fg, banner_icon) = if is_trash {
                                (p.danger_soft, p.danger, Icon::Trash)
                            } else {
                                (p.surface_hover, p.accent, Icon::Folder)
                            };
                            egui::Frame::new()
                                .fill(banner_bg)
                                .corner_radius(CornerRadius::same(11))
                                .inner_margin(egui::Margin::symmetric(12, 9))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal_wrapped(|ui| {
                                        icon_widget(ui, banner_icon, 14.0, banner_fg);
                                        ui.label(
                                            egui::RichText::new(&action_detail)
                                                .font(font_semibold(12.8))
                                                .color(if is_trash {
                                                    p.danger
                                                } else {
                                                    p.text_primary
                                                }),
                                        );
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "  ·  Watching {scope_detail}"
                                            ))
                                            .font(font_regular(12.2))
                                            .color(p.text_secondary),
                                        );
                                    });
                                });

                            if !draft_snap.clues.is_empty() {
                                ui.add_space(12.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                                    for clue in draft_snap.clues.iter().take(5) {
                                        quiet_badge(
                                            ui,
                                            &clue.label,
                                            p.text_primary,
                                            p.surface_hover,
                                        );
                                    }
                                });
                            }

                            ui.add_space(14.0);

                            // Live Impact Preview card
                            egui::Frame::new()
                                .fill(p.rail_bg)
                                .stroke(Stroke::new(1.0, p.border_subtle))
                                .corner_radius(CornerRadius::same(14))
                                .inner_margin(egui::Margin::same(14))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    let count = preview.matched_files.len();
                                    ui.horizontal(|ui| {
                                        section_heading(ui, "RIGHT NOW", &p);
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let txt = format!(
                                                    "Would touch {} file{}",
                                                    count,
                                                    if count == 1 { "" } else { "s" }
                                                );
                                                let (fg, bg) = if count > 0 {
                                                    if is_trash {
                                                        (p.danger, p.danger_soft)
                                                    } else {
                                                        (p.ok, p.ok_soft)
                                                    }
                                                } else {
                                                    (p.text_secondary, p.surface_active)
                                                };
                                                quiet_badge(ui, &txt, fg, bg);
                                            },
                                        );
                                    });
                                    ui.add_space(8.0);
                                    if preview.matched_files.is_empty() {
                                        ui.label(
                                            egui::RichText::new(
                                                "No files match right now — Filbert will watch for new ones automatically.",
                                            )
                                            .font(font_regular(12.2))
                                            .color(p.text_secondary),
                                        );
                                    } else {
                                        for (folder_name, path) in
                                            preview.matched_files.iter().take(4)
                                        {
                                            let fname = path
                                                .file_name()
                                                .map(|n| n.to_string_lossy().to_string())
                                                .unwrap_or_else(|| path.display().to_string());
                                            egui::Frame::new()
                                                .fill(p.surface)
                                                .corner_radius(CornerRadius::same(8))
                                                .inner_margin(egui::Margin::symmetric(10, 6))
                                                .show(ui, |ui| {
                                                    ui.set_width(ui.available_width());
                                                    ui.horizontal(|ui| {
                                                        ui.label(
                                                            egui::RichText::new("✓")
                                                                .font(font_semibold(12.0))
                                                                .color(p.ok),
                                                        );
                                                        ui.label(
                                                            egui::RichText::new(&fname)
                                                                .font(font_medium(12.2))
                                                                .color(p.text_primary),
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                ui.label(
                                                                    egui::RichText::new(folder_name)
                                                                        .font(font_regular(11.5))
                                                                        .color(p.text_muted),
                                                                );
                                                            },
                                                        );
                                                    });
                                                });
                                            ui.add_space(4.0);
                                        }
                                        if count > 4 {
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "+ {} more matching file(s)",
                                                    count - 4
                                                ))
                                                .font(font_regular(11.5))
                                                .color(p.text_muted),
                                            );
                                        }
                                    }
                                });

                            // Local AI auto-refining status or offline ambiguity hint
                            if self.inspector.ai_refine_busy {
                                ui.add_space(12.0);
                                egui::Frame::new()
                                    .fill(p.accent_soft)
                                    .corner_radius(CornerRadius::same(12))
                                    .inner_margin(egui::Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            icon_widget(ui, Icon::Sparkles, 13.5, p.accent);
                                            ui.label(
                                                egui::RichText::new(
                                                    "Refining complex phrasing locally with Ollama…",
                                                )
                                                .font(font_medium(12.0))
                                                .color(p.text_primary),
                                            );
                                        });
                                    });
                            } else if let ParseConfidence::Ambiguous { ref reasons } =
                                draft_snap.confidence
                            {
                                if let Some(first_reason) = reasons.first() {
                                    ui.add_space(12.0);
                                    egui::Frame::new()
                                        .fill(p.surface_hover)
                                        .stroke(Stroke::new(1.0, p.border_subtle))
                                        .corner_radius(CornerRadius::same(12))
                                        .inner_margin(egui::Margin::symmetric(12, 10))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal_wrapped(|ui| {
                                                icon_widget(ui, Icon::Sparkles, 13.5, p.accent);
                                                ui.label(
                                                    egui::RichText::new(first_reason)
                                                        .font(font_regular(12.0))
                                                        .color(p.text_secondary),
                                                );
                                                if ai_disabled
                                                    && ui
                                                        .add(
                                                            egui::Button::new(
                                                                egui::RichText::new(
                                                                    "Enable Local Ollama",
                                                                )
                                                                .font(font_semibold(12.0))
                                                                .color(p.accent)
                                                                .underline(),
                                                            )
                                                            .frame(false),
                                                        )
                                                        .on_hover_cursor(CursorIcon::PointingHand)
                                                        .clicked()
                                                {
                                                    action_open_ai = true;
                                                }
                                            });
                                        });
                                }
                            } else if uses_ai && ai_disabled {
                                ui.add_space(12.0);
                                egui::Frame::new()
                                    .fill(p.accent_soft)
                                    .corner_radius(CornerRadius::same(12))
                                    .inner_margin(egui::Margin::symmetric(12, 10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal_wrapped(|ui| {
                                            icon_widget(ui, Icon::Sparkles, 13.5, p.accent);
                                            ui.label(
                                                egui::RichText::new(
                                                    "Offline match only — enable Ollama or add a Gemini key for smarter PDF detection.",
                                                )
                                                .font(font_regular(12.0))
                                                .color(p.text_primary),
                                            );
                                            if ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new("Open AI Settings")
                                                            .font(font_semibold(12.0))
                                                            .color(p.accent)
                                                            .underline(),
                                                    )
                                                    .frame(false),
                                                )
                                                .on_hover_cursor(CursorIcon::PointingHand)
                                                .clicked()
                                            {
                                                action_open_ai = true;
                                            }
                                        });
                                    });
                            }

                            ui.add_space(18.0);

                            // One clear primary CTA + Customize + optional Refine with AI
                            ui.horizontal(|ui| {
                                let cta_lbl = if is_trash {
                                    "Turn on Trash rule"
                                } else {
                                    "Turn on rule"
                                };
                                if primary_button(ui, cta_lbl, &p).clicked() {
                                    action_turn_on = true;
                                }
                                ui.add_space(8.0);
                                if subtle_button(ui, "Customize", &p).clicked() {
                                    action_customize = true;
                                }
                                if !ai_disabled && !draft_snap.goal_text.trim().is_empty() {
                                    let lbl = if self.inspector.ai_refine_busy {
                                        "Refining…"
                                    } else {
                                        "Refine with AI"
                                    };
                                    if icon_subtle_button(ui, Icon::Sparkles, lbl, &p).clicked()
                                        && !self.inspector.ai_refine_busy
                                    {
                                        action_refine_ai = true;
                                    }
                                }
                            });
                        });
                });
            });

        if action_back {
            self.active_draft = None;
            self.confirm_mode = false;
            self.selection = self
                .ctrl
                .config
                .automations
                .first()
                .map(|r| Selection::Rule(r.id.clone()));
            self.inspector.invalidate_preview();
        } else if action_turn_on {
            if let Some(mut draft) = self.active_draft.take() {
                draft.rule.enabled = true;
                draft.rule.ai_confirmed = true;
                let new_id = draft.rule.id.clone();
                let name = draft.rule.name.clone();
                self.ctrl.config.automations.insert(0, draft.rule);
                self.ctrl.save_config();
                self.selection = Some(Selection::Rule(new_id));
                self.confirm_mode = false;
                self.daemon_status = self.ctrl.daemon_status();
                self.inspector.invalidate_preview();
                self.show_toast(format!("Turned on \"{name}\" — watching in background"));
            }
        } else if action_customize {
            self.confirm_mode = false;
            self.inspector.tab = InspectorTab::Inspector;
        } else if action_refine_ai {
            self.spawn_refine_draft_with_ai();
        } else if action_open_ai {
            self.nav = NavPage::Preferences;
        }
    }

    fn render_automations_canvas(&mut self, ui: &mut Ui) {
        let p = self.palette;

        // Bold 25px Inter Display Heading (Spotifast-grade hierarchy)
        let title_str = match &self.folder_filter {
            Some(fid) => self
                .ctrl
                .config
                .folders
                .iter()
                .find(|f| &f.id == fid)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| "Automations".into()),
            None => "Automations".into(),
        };
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(&title_str)
                    .font(font_bold(25.0))
                    .color(p.text_primary),
            );
        });

        ui.add_space(12.0);

        // Scrollable Quiet Typographic Automation Rows (never hidden while composing in header!)
        let folders_snap = self.ctrl.config.folders.clone();

        let mut toggle_changes: Vec<(usize, bool)> = Vec::new();
        let mut reorder_swap: Option<(usize, usize)> = None;
        let mut move_to_top_idx: Option<usize> = None;
        let mut clicked_rule_id: Option<String> = None;
        let mut run_rule_id: Option<String> = None;
        let mut duplicate_rule_id: Option<String> = None;
        let mut copy_json_idx: Option<usize> = None;
        let mut delete_rule_idx: Option<usize> = None;

        egui::ScrollArea::vertical()
            .id_salt("automations_list_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                // If an active Draft exists, pin it cleanly at the very top with a subtle accent highlight!
                if let Some(ref draft) = self.active_draft {
                    let is_sel = self.selection == Some(Selection::Draft);
                    let summary = rule_one_line_summary(&draft.rule, &folders_snap);
                    if self.render_automation_row(
                        ui,
                        rule_icon(&draft.rule),
                        &draft.rule.name,
                        &summary,
                        None,
                        true,
                        is_sel,
                        true,
                        false,
                        false,
                        &mut false,
                    ) == RowEvent::Select
                    {
                        self.selection = Some(Selection::Draft);
                    }
                    ui.add_space(8.0);
                }

                let total = self.ctrl.config.automations.len();
                let mut visible_count = 0usize;

                for idx in 0..total {
                    let rule = &self.ctrl.config.automations[idx];
                    if let Some(ref fid) = self.folder_filter {
                        if !rule.scope.includes_folder(fid) {
                            continue;
                        }
                    }
                    match self.state_filter {
                        StateFilter::All => {}
                        StateFilter::Active if !rule.enabled => continue,
                        StateFilter::Paused if rule.enabled => continue,
                        _ => {}
                    }

                    visible_count += 1;
                    let is_sel = self.selection.as_ref() == Some(&Selection::Rule(rule.id.clone()));
                    let handled = self
                        .ctrl
                        .state
                        .rule_match_counts
                        .get(&rule.id)
                        .copied()
                        .unwrap_or(0);
                    let summary = rule_one_line_summary(rule, &folders_snap);
                    let mut enabled = rule.enabled;

                    let ev = self.render_automation_row(
                        ui,
                        rule_icon(rule),
                        &rule.name,
                        &summary,
                        Some(handled),
                        false,
                        is_sel,
                        enabled,
                        idx > 0,
                        idx + 1 < total,
                        &mut enabled,
                    );

                    if enabled != rule.enabled {
                        toggle_changes.push((idx, enabled));
                    }
                    match ev {
                        RowEvent::Select => clicked_rule_id = Some(rule.id.clone()),
                        RowEvent::MoveUp => reorder_swap = Some((idx, idx - 1)),
                        RowEvent::MoveDown => reorder_swap = Some((idx, idx + 1)),
                        RowEvent::MoveToTop => move_to_top_idx = Some(idx),
                        RowEvent::RunNow => run_rule_id = Some(rule.id.clone()),
                        RowEvent::ToggleEnabled => toggle_changes.push((idx, !rule.enabled)),
                        RowEvent::Duplicate => duplicate_rule_id = Some(rule.id.clone()),
                        RowEvent::CopyJson => copy_json_idx = Some(idx),
                        RowEvent::Delete => delete_rule_idx = Some(idx),
                        RowEvent::None => {}
                    }

                    ui.add_space(8.0);
                }

                if visible_count == 0 && self.active_draft.is_none() {
                    egui::Frame::new()
                        .fill(p.surface)
                        .corner_radius(CornerRadius::same(11))
                        .inner_margin(egui::Margin::same(22))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(
                                egui::RichText::new("No automations here")
                                    .font(font_semibold(14.5))
                                    .color(p.text_primary),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                egui::RichText::new("Type a goal in the bar above, click + New, or drag any file onto this window to build an automation from an example.")
                                    .font(font_regular(12.5))
                                    .color(p.text_secondary),
                            );
                        });
                }
                ui.add_space(12.0);
            });

        // Apply deferred mutations cleanly
        if !toggle_changes.is_empty() {
            for (idx, on) in toggle_changes {
                if let Some(r) = self.ctrl.config.automations.get_mut(idx) {
                    r.enabled = on;
                    if on {
                        r.ai_confirmed = true;
                    }
                }
            }
            self.ctrl.save_config();
            self.daemon_status = self.ctrl.daemon_status();
        }
        if let Some((a, b)) = reorder_swap {
            self.ctrl.config.automations.swap(a, b);
            self.ctrl.save_config();
        }
        if let Some(idx) = move_to_top_idx {
            if idx > 0 && idx < self.ctrl.config.automations.len() {
                let r = self.ctrl.config.automations.remove(idx);
                self.ctrl.config.automations.insert(0, r);
                self.ctrl.save_config();
                self.show_toast("Moved automation to top priority.");
            }
        }
        if let Some(idx) = copy_json_idx {
            if let Some(r) = self.ctrl.config.automations.get(idx) {
                if let Ok(json) = serde_json::to_string_pretty(r) {
                    ui.ctx().copy_text(json);
                    self.show_toast("Copied rule JSON to clipboard.");
                }
            }
        }
        if let Some(idx) = delete_rule_idx {
            if idx < self.ctrl.config.automations.len() {
                let removed = self.ctrl.config.automations.remove(idx);
                self.ctrl.save_config();
                if self.selection.as_ref() == Some(&Selection::Rule(removed.id.clone())) {
                    self.selection = self
                        .ctrl
                        .config
                        .automations
                        .first()
                        .map(|r| Selection::Rule(r.id.clone()));
                    self.inspector.invalidate_preview();
                }
                self.show_toast(format!("Deleted \"{}\"", removed.name));
            }
        }
        if let Some(rid) = duplicate_rule_id {
            self.duplicate_rule_by_id(&rid);
        }
        if let Some(rid) = run_rule_id {
            self.trigger_run_rule(rid);
        }
        if let Some(rid) = clicked_rule_id {
            self.selection = Some(Selection::Rule(rid));
            self.inspector.inline_editor = crate::inspector::ActiveInlineEditor::None;
            self.inspector.custom_sample = None;
            self.inspector.invalidate_preview();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_automation_row(
        &self,
        ui: &mut Ui,
        icon: Icon,
        title: &str,
        summary: &str,
        handled: Option<u64>,
        is_draft: bool,
        selected: bool,
        active_look: bool,
        can_up: bool,
        can_down: bool,
        toggle_val: &mut bool,
    ) -> RowEvent {
        let p = self.palette;
        let mut ev = RowEvent::None;

        let avail_w = ui.available_width();
        let row_h = 64.0;
        let (rect, row_resp) =
            ui.allocate_exact_size(Vec2::new(avail_w, row_h), egui::Sense::click());
        let row_resp = row_resp.on_hover_cursor(CursorIcon::PointingHand);

        let hovered = row_resp.hovered()
            || ui
                .ctx()
                .pointer_hover_pos()
                .is_some_and(|pos| rect.contains(pos));

        let fill = if selected {
            p.surface_active
        } else if hovered {
            p.surface_hover
        } else {
            p.surface
        };
        let border = if is_draft || selected {
            Stroke::new(1.0, if is_draft { p.accent } else { p.border_strong })
        } else {
            Stroke::new(1.0, p.border_subtle)
        };

        ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
        ui.painter()
            .rect_stroke(rect, CornerRadius::same(10), border, StrokeKind::Inside);

        let alpha_dim = |c: Color32| -> Color32 {
            if active_look {
                c
            } else {
                Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * 0.52) as u8)
            }
        };

        // Left: Crisp 36×36 icon tile
        let tile_rect = Rect::from_center_size(
            Pos2::new(rect.left() + 30.0, rect.center().y),
            Vec2::splat(36.0),
        );
        ui.painter().rect_filled(
            tile_rect,
            CornerRadius::same(9),
            if selected || is_draft {
                p.accent_soft
            } else {
                p.surface_active
            },
        );
        draw_icon(
            ui.painter(),
            Rect::from_center_size(tile_rect.center(), Vec2::splat(16.0)),
            icon,
            if selected || is_draft {
                p.accent
            } else {
                alpha_dim(p.text_secondary)
            },
        );

        // Middle: Clean Typographic Title + Muted 1-Line Summary (strict single-line truncation)
        let text_left = rect.left() + 60.0;
        let right_reserved = if is_draft { 84.0 } else { 116.0 };
        let text_max_w = (rect.width() - 60.0 - right_reserved).max(120.0);

        let single_line_job = |text: &str, font: egui::FontId, color: Color32| {
            let mut job = egui::text::LayoutJob::single_section(
                text.to_owned(),
                egui::TextFormat::simple(font, color),
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(text_max_w);
            job
        };

        let title_galley = ui
            .painter()
            .layout_job(single_line_job(title, font_semibold(13.8), alpha_dim(p.text_primary)));
        let title_pos = Pos2::new(text_left, rect.top() + 14.0);
        ui.painter().galley(title_pos, title_galley, p.text_primary);

        let sub_galley = ui
            .painter()
            .layout_job(single_line_job(summary, font_regular(12.0), alpha_dim(p.text_secondary)));
        ui.painter()
            .galley(Pos2::new(text_left, rect.top() + 35.0), sub_galley, p.text_secondary);

        // Right: Hover priority arrows + tabular count + slim toggle
        let right_rect = Rect::from_min_max(
            Pos2::new(rect.right() - right_reserved, rect.top()),
            Pos2::new(rect.right() - 14.0, rect.bottom()),
        );
        let mut clicked_control = false;
        ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect), |ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if is_draft {
                    quiet_badge(ui, "Draft", p.accent, p.accent_soft);
                } else {
                    if slim_toggle(ui, toggle_val, &p).clicked() {
                        clicked_control = true;
                    }
                    if let Some(cnt) = handled {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(cnt.to_string())
                                .font(font_regular(12.0))
                                .color(p.text_muted),
                        );
                    }
                    if hovered {
                        ui.add_space(4.0);
                        if can_down
                            && icon_button(ui, Icon::ChevronDown, 20.0, 11.0, "Move lower priority", &p)
                                .clicked()
                        {
                            ev = RowEvent::MoveDown;
                            clicked_control = true;
                        }
                        if can_up
                            && icon_button(ui, Icon::ChevronUp, 20.0, 11.0, "Move higher priority", &p)
                                .clicked()
                        {
                            ev = RowEvent::MoveUp;
                            clicked_control = true;
                        }
                    }
                }
            });
        });

        if !is_draft {
            let cur_enabled = *toggle_val;
            row_resp.context_menu(|ui| {
                ui.set_min_width(210.0);
                if ui.button("Run Rule Now").clicked() {
                    ev = RowEvent::RunNow;
                    ui.close();
                }
                let toggle_lbl = if cur_enabled {
                    "Pause Rule"
                } else {
                    "Enable Rule"
                };
                if ui.button(toggle_lbl).clicked() {
                    ev = RowEvent::ToggleEnabled;
                    ui.close();
                }
                if ui.button("Duplicate Rule (Ctrl+D)").clicked() {
                    ev = RowEvent::Duplicate;
                    ui.close();
                }
                if can_up && ui.button("Move to Top Priority").clicked() {
                    ev = RowEvent::MoveToTop;
                    ui.close();
                }
                ui.separator();
                if ui.button("Copy Rule JSON").clicked() {
                    ev = RowEvent::CopyJson;
                    ui.close();
                }
                if ui.button("Delete Rule").clicked() {
                    ev = RowEvent::Delete;
                    ui.close();
                }
            });
        }

        if row_resp.clicked() && !clicked_control && ev == RowEvent::None {
            ev = RowEvent::Select;
        }
        ev
    }

    // ========================================================================
    // BOTTOM STATUS BAR (Spotifast-inspired quiet full-width strip)
    // ========================================================================

    fn render_bottom_bar(&mut self, ui: &mut Ui) {
        let p = self.palette;
        ui.horizontal_centered(|ui| {
            // Left: Live watcher status dot + metrics (click toggles pause/start)
            let (dot_col, status_txt) = match &self.daemon_status {
                Some(st) if st.paused => (p.warn, "Watcher paused  ·  click to resume".to_string()),
                Some(_) => {
                    let active_cnt = self.ctrl.config.active_rules_count();
                    let total_handled: u64 = self.ctrl.state.rule_match_counts.values().sum();
                    (
                        p.ok,
                        format!(
                            "Watcher active  ·  {} automation{}  ·  {total_handled} files organized",
                            active_cnt,
                            if active_cnt == 1 { "" } else { "s" }
                        ),
                    )
                }
                None => (p.text_muted, "Watcher off  ·  click to start".to_string()),
            };

            let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
            ui.painter().circle_filled(dot_r.center(), 3.8, dot_col);

            let lbl_resp = ui
                .add(
                    egui::Label::new(
                        egui::RichText::new(status_txt)
                            .font(font_medium(11.5))
                            .color(p.text_secondary),
                    )
                    .sense(egui::Sense::click()),
                )
                .on_hover_cursor(CursorIcon::PointingHand);

            if lbl_resp.clicked() {
                match self.ctrl.daemon_status() {
                    None => match self.ctrl.start_daemon() {
                        Ok(()) => {
                            self.show_toast("Background watcher started.");
                            self.daemon_status = self.ctrl.daemon_status();
                        }
                        Err(e) => self.show_toast(e),
                    },
                    Some(st) => {
                        self.ctrl.set_paused(!st.paused);
                        self.daemon_status = self.ctrl.daemon_status();
                        self.show_toast(if !st.paused {
                            "Watcher paused."
                        } else {
                            "Watcher resumed."
                        });
                    }
                }
            }

            // Right: Toast OR quiet drop hint + Run All button
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.is_first_run_view()
                    && !self.is_confirm_view()
                    && !self.ctrl.config.automations.is_empty()
                {
                    let run_lbl = if self.inspector.run_busy {
                        "Running…"
                    } else {
                        "Run All"
                    };
                    if subtle_button(ui, run_lbl, &p).clicked() && !self.inspector.run_busy {
                        self.trigger_run_all();
                    }
                    ui.add_space(12.0);
                }
                if let Some((ref msg, _)) = self.toast {
                    ui.label(
                        egui::RichText::new(msg)
                            .font(font_medium(11.5))
                            .color(p.accent),
                    );
                } else {
                    ui.label(
                        egui::RichText::new("Drop any file anywhere to automate")
                            .font(font_regular(11.5))
                            .color(p.text_muted),
                    );
                }
            });
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowEvent {
    None,
    Select,
    MoveUp,
    MoveDown,
    MoveToTop,
    RunNow,
    ToggleEnabled,
    Duplicate,
    CopyJson,
    Delete,
}

impl eframe::App for FilbertApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Keep palette synchronized with ThemePreference + AccentColor
        let next_palette = Palette::resolve(
            self.ctrl.config.settings.theme,
            self.ctrl.config.settings.accent,
            &ctx,
        );
        if next_palette.is_dark != self.palette.is_dark || next_palette.accent != self.palette.accent
        {
            self.palette = next_palette;
            apply_egui_style(&ctx, &self.palette);
        }

        self.poll_background_tasks(&ctx);
        self.handle_shortcuts(&ctx);
        self.handle_dropped_files(&ctx);
        if !self.ctrl.config.settings.use_native_decorations {
            handle_borderless_window_resize(&ctx);
        }

        let p = self.palette;

        // Integrated Borderless CSD Top Header Bar (replaces redundant OS titlebar!)
        egui::Panel::top("filbert_top_header")
            .exact_size(48.0)
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(p.rail_bg)
                    .inner_margin(egui::Margin::symmetric(14, 6)),
            )
            .show(ui, |ui| {
                self.render_integrated_header_bar(ui);
            });

        // Full-width Bottom Status Bar (Spotifast anchor)
        egui::Panel::bottom("filbert_bottom_bar")
            .exact_size(38.0)
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(p.bottom_bar_bg)
                    .inner_margin(egui::Margin::symmetric(16, 4)),
            )
            .show(ui, |ui| {
                self.render_bottom_bar(ui);
            });

        // Zone 1: Slim Left Rail
        egui::Panel::left("filbert_left_rail")
            .exact_size(214.0)
            .resizable(false)
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(p.rail_bg)
                    .inner_margin(egui::Margin::symmetric(12, 12)),
            )
            .show(ui, |ui| {
                self.render_left_rail(ui);
            });

        // Zone 3: Spacious, Resizable Right-Hand Rule Builder / Inspector Panel
        let show_inspector = self.nav == NavPage::Automations
            && !self.is_first_run_view()
            && !self.is_confirm_view()
            && (self.active_draft.is_some() || !self.ctrl.config.automations.is_empty());

        if show_inspector {
            // Ensure selection points to a valid target
            if self.selection.is_none() {
                if self.active_draft.is_some() {
                    self.selection = Some(Selection::Draft);
                } else if let Some(first) = self.ctrl.config.automations.first() {
                    self.selection = Some(Selection::Rule(first.id.clone()));
                }
            }

            let mut insp_outcome = InspectorOutcome::None;
            egui::Panel::right("filbert_right_inspector")
                .default_size(392.0)
                .size_range(350.0..=520.0)
                .resizable(true)
                .show_separator_line(true)
                .frame(
                    egui::Frame::new()
                        .fill(p.inspector_bg)
                        .inner_margin(egui::Margin::symmetric(16, 14)),
                )
                .show(ui, |ui| {
                    let folders_snap = self.ctrl.config.folders.clone();
                    let ai_enabled = self.ctrl.config.ai.enabled;
                    match self.selection.clone() {
                        Some(Selection::Draft) => {
                            if let Some(ref mut draft) = self.active_draft {
                                let clues = draft.clues.clone();
                                let expl = draft.explanation.clone();
                                insp_outcome = render_inspector_panel(
                                    ui,
                                    &mut draft.rule,
                                    Some((&clues, &expl)),
                                    &folders_snap,
                                    ai_enabled,
                                    &self.ctrl,
                                    &mut self.inspector,
                                    &p,
                                );
                            }
                        }
                        Some(Selection::Rule(ref rid)) => {
                            if let Some(pos) = self
                                .ctrl
                                .config
                                .automations
                                .iter()
                                .position(|r| &r.id == rid)
                            {
                                let mut rule_clone = self.ctrl.config.automations[pos].clone();
                                insp_outcome = render_inspector_panel(
                                    ui,
                                    &mut rule_clone,
                                    None,
                                    &folders_snap,
                                    ai_enabled,
                                    &self.ctrl,
                                    &mut self.inspector,
                                    &p,
                                );
                                if matches!(insp_outcome, InspectorOutcome::ModifiedRule) {
                                    self.ctrl.config.automations[pos] = rule_clone;
                                    self.ctrl.save_config();
                                }
                            }
                        }
                        None => {}
                    }
                });

            // Handle Inspector actions
            match insp_outcome {
                InspectorOutcome::None | InspectorOutcome::ModifiedRule => {}
                InspectorOutcome::PickExampleFile => {
                    self.pick_example_files_dialog();
                }
                InspectorOutcome::ApplyQuickGoal(goal) => {
                    self.create_draft_from_goal(&goal);
                }
                InspectorOutcome::EnableDraft => {
                    if let Some(mut draft) = self.active_draft.take() {
                        draft.rule.enabled = true;
                        draft.rule.ai_confirmed = true;
                        let new_id = draft.rule.id.clone();
                        let name = draft.rule.name.clone();
                        self.ctrl.config.automations.insert(0, draft.rule);
                        self.ctrl.save_config();
                        self.command_input.clear();
                        self.selection = Some(Selection::Rule(new_id));
                        self.inspector.invalidate_preview();
                        self.daemon_status = self.ctrl.daemon_status();
                        self.show_toast(format!("Enabled \"{name}\""));
                    }
                }
                InspectorOutcome::DiscardDraft => {
                    self.active_draft = None;
                    self.selection = self
                        .ctrl
                        .config
                        .automations
                        .first()
                        .map(|r| Selection::Rule(r.id.clone()));
                    self.inspector.invalidate_preview();
                }
                InspectorOutcome::RefineDraftWithAi => {
                    self.spawn_refine_draft_with_ai();
                }
                InspectorOutcome::RunRuleNow(rid) => {
                    self.trigger_run_rule(rid);
                }
                InspectorOutcome::DuplicateRule(rid) => {
                    if let Some(pos) = self
                        .ctrl
                        .config
                        .automations
                        .iter()
                        .position(|r| r.id == rid)
                    {
                        let mut copy = self.ctrl.config.automations[pos].clone();
                        copy.id = Uuid::new_v4().to_string();
                        copy.name = format!("{} (Copy)", copy.name);
                        copy.enabled = false;
                        let new_id = copy.id.clone();
                        self.ctrl.config.automations.insert(pos + 1, copy);
                        self.ctrl.save_config();
                        self.selection = Some(Selection::Rule(new_id));
                        self.show_toast("Duplicated automation (paused).");
                    }
                }
                InspectorOutcome::DeleteRule(rid) => {
                    self.ctrl.config.automations.retain(|r| r.id != rid);
                    self.ctrl.save_config();
                    self.selection = self
                        .ctrl
                        .config
                        .automations
                        .first()
                        .map(|r| Selection::Rule(r.id.clone()));
                    self.inspector.invalidate_preview();
                    self.daemon_status = self.ctrl.daemon_status();
                    self.show_toast("Automation deleted.");
                }
                InspectorOutcome::RequestLiveAiTest { rule, file } => {
                    self.spawn_live_ai_test(rule, file);
                }
                InspectorOutcome::AddWatchedFolder(dir) => {
                    let fid = self.ctrl.config.ensure_folder_watched(dir);
                    self.ctrl.save_config();
                    // Also add to active draft/rule scope if it uses Folders scope
                    let target_rule = match self.selection.clone() {
                        Some(Selection::Draft) => self.active_draft.as_mut().map(|d| &mut d.rule),
                        Some(Selection::Rule(rid)) => self
                            .ctrl
                            .config
                            .automations
                            .iter_mut()
                            .find(|r| r.id == rid),
                        None => None,
                    };
                    if let Some(r) = target_rule {
                        if let RuleScope::Folders { ref mut folder_ids } = r.scope {
                            if !folder_ids.contains(&fid) {
                                folder_ids.push(fid);
                            }
                        }
                    }
                    self.ctrl.save_config();
                    self.inspector.invalidate_preview();
                }
            }
        }

        // Zone 2: Center Main Canvas
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.canvas_bg)
                    .inner_margin(egui::Margin::symmetric(24, 18)),
            )
            .show(ui, |ui| match self.nav {
                NavPage::Automations => {
                    if self.is_first_run_view() {
                        self.render_first_run_canvas(ui);
                    } else if self.is_confirm_view() {
                        self.render_confirm_canvas(ui);
                    } else {
                        self.render_automations_canvas(ui);
                    }
                }
                NavPage::Activity => {
                    match render_activity_view(
                        ui,
                        &self.cached_activity,
                        &mut self.activity_filter,
                        &p,
                    ) {
                        ActivityAction::None => {}
                        ActivityAction::Refresh => {
                            self.cached_activity = self.ctrl.get_activity(200);
                        }
                        ActivityAction::Undo(eid) => match self.ctrl.undo_entry(&eid) {
                            Ok(_) => {
                                self.cached_activity = self.ctrl.get_activity(200);
                                self.show_toast("Action undone.");
                            }
                            Err(e) => self.show_toast(e),
                        },
                    }
                }
                NavPage::Cleanup => {
                    match render_cleanup_view(
                        ui,
                        &mut self.ctrl,
                        &self.cached_trash,
                        self.last_app_sweep.as_ref(),
                        &mut self.selected_sweep,
                        &p,
                    ) {
                        CleanupAction::None => {}
                        CleanupAction::ConfigChanged => self.ctrl.save_config(),
                        CleanupAction::PreviewTrash => {
                            let rep = self.ctrl.run_trash_sweep(true);
                            self.show_toast(format!(
                                "Would purge {} item(s), freeing {}.",
                                rep.purged_count,
                                format_bytes(rep.reclaimed_bytes)
                            ));
                        }
                        CleanupAction::SweepTrash => {
                            let rep = self.ctrl.run_trash_sweep(false);
                            self.cached_trash = self.ctrl.scan_trash();
                            self.show_toast(format!(
                                "Purged {} item(s), freed {}.",
                                rep.purged_count,
                                format_bytes(rep.reclaimed_bytes)
                            ));
                        }
                        CleanupAction::EmptyTrash => {
                            let rep = self.ctrl.empty_trash();
                            self.cached_trash = self.ctrl.scan_trash();
                            self.show_toast(format!(
                                "Emptied {} item(s), freed {}.",
                                rep.purged_count,
                                format_bytes(rep.reclaimed_bytes)
                            ));
                        }
                        CleanupAction::ScanAppSweep => {
                            let res = self.ctrl.scan_app_sweep();
                            let count: usize = res.findings.iter().map(|f| f.paths.len()).sum();
                            self.selected_sweep.clear();
                            for f in &res.findings {
                                for item in &f.paths {
                                    self.selected_sweep.insert(item.path.clone());
                                }
                            }
                            self.last_app_sweep = Some(res);
                            self.show_toast(format!("Found {count} leftover item(s)."));
                        }
                        CleanupAction::TrashSelectedLeftovers => {
                            let paths: Vec<PathBuf> =
                                self.selected_sweep.iter().cloned().collect();
                            if !paths.is_empty() {
                                let rep = self.ctrl.clean_app_sweep(&paths);
                                self.last_app_sweep = None;
                                self.selected_sweep.clear();
                                self.cached_trash = self.ctrl.scan_trash();
                                self.show_toast(format!(
                                    "Moved {} leftover(s) to Trash, freed {}.",
                                    rep.moved_to_trash.len(),
                                    format_bytes(rep.reclaimed_bytes)
                                ));
                            }
                        }
                    }
                }
                NavPage::Preferences => {
                    let daemon_running = self.daemon_status.is_some();
                    match render_preferences_view(
                        ui,
                        &mut self.ctrl,
                        &mut self.prefs_ui,
                        daemon_running,
                        &p,
                    ) {
                        PrefsAction::None => {}
                        PrefsAction::ConfigSaved => {
                            self.palette = Palette::resolve(
                                self.ctrl.config.settings.theme,
                                self.ctrl.config.settings.accent,
                                &ctx,
                            );
                            apply_egui_style(&ctx, &self.palette);
                        }
                        PrefsAction::OpenAiAssistant { force_explainer } => {
                            self.ai_modal
                                .open_modal(force_explainer, self.ctrl.config.ai.enabled);
                        }
                        PrefsAction::ToggleDaemon => {
                            if self.ctrl.daemon_status().is_some() {
                                self.ctrl.stop_daemon();
                                self.daemon_status = None;
                                self.show_toast("Background watcher stopped.");
                            } else {
                                match self.ctrl.start_daemon() {
                                    Ok(()) => {
                                        self.daemon_status = self.ctrl.daemon_status();
                                        self.show_toast("Background watcher started.");
                                    }
                                    Err(e) => self.show_toast(e),
                                }
                            }
                        }
                        PrefsAction::Toast(msg) => self.show_toast(msg),
                    }
                }
            });

        // Audited AI Assistant & Privacy Modal (when opened from Preferences)
        if let Some(new_rule) =
            render_ai_assistant_modal(&ctx, &mut self.ai_modal, &mut self.ctrl, &p)
        {
            let new_id = new_rule.id.clone();
            self.ctrl.config.automations.insert(0, new_rule);
            self.ctrl.save_config();
            self.nav = NavPage::Automations;
            self.selection = Some(Selection::Rule(new_id));
            self.inspector.invalidate_preview();
            self.show_toast("Added disabled AI automation — review in Inspector.");
        }

        // Full-Window Frosted Drag-and-Drop Overlay (revealed strictly while dragging files!)
        let is_hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if is_hovering_files {
            render_drop_overlay(&ctx, &p);
        }

        // Crisp 1px outer silhouette border around borderless window when not maximized
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if !is_max && !self.ctrl.config.settings.use_native_decorations {
            let screen = ctx.content_rect();
            ctx.layer_painter(egui::LayerId::new(
                egui::Order::Foreground,
                egui::Id::from(ctx.viewport_id()).with("csd_outer_border"),
            ))
            .rect_stroke(
                screen,
                CornerRadius::ZERO,
                Stroke::new(1.0, p.border_strong),
                StrokeKind::Inside,
            );
        }
    }
}

/// Enable smooth 8-direction edge and corner window resizing for our borderless CSD window.
fn handle_borderless_window_resize(ctx: &egui::Context) {
    let (is_max, pos, pressed, rect) = ctx.input(|i| {
        (
            i.viewport().maximized.unwrap_or(false),
            i.pointer.hover_pos(),
            i.pointer.primary_pressed(),
            i.viewport_rect(),
        )
    });
    if is_max {
        return;
    }
    let Some(pos) = pos else {
        return;
    };

    let edge = 5.0;
    let corner = 12.0;
    let left = pos.x - rect.left() <= edge;
    let right = rect.right() - pos.x <= edge;
    let top = pos.y - rect.top() <= edge;
    let bottom = rect.bottom() - pos.y <= edge;
    let near_left = pos.x - rect.left() <= corner;
    let near_right = rect.right() - pos.x <= corner;
    let near_top = pos.y - rect.top() <= corner;
    let near_bottom = rect.bottom() - pos.y <= corner;

    let dir = if (top && near_left) || (left && near_top) {
        Some((egui::ResizeDirection::NorthWest, CursorIcon::ResizeNwSe))
    } else if (top && near_right) || (right && near_top) {
        Some((egui::ResizeDirection::NorthEast, CursorIcon::ResizeNeSw))
    } else if (bottom && near_left) || (left && near_bottom) {
        Some((egui::ResizeDirection::SouthWest, CursorIcon::ResizeNeSw))
    } else if (bottom && near_right) || (right && near_bottom) {
        Some((egui::ResizeDirection::SouthEast, CursorIcon::ResizeNwSe))
    } else if left {
        Some((egui::ResizeDirection::West, CursorIcon::ResizeHorizontal))
    } else if right {
        Some((egui::ResizeDirection::East, CursorIcon::ResizeHorizontal))
    } else if top {
        Some((egui::ResizeDirection::North, CursorIcon::ResizeVertical))
    } else if bottom {
        Some((egui::ResizeDirection::South, CursorIcon::ResizeVertical))
    } else {
        None
    };

    if let Some((resize_dir, cursor)) = dir {
        ctx.set_cursor_icon(cursor);
        if pressed {
            ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(resize_dir));
        }
    }
}

/// If `filbert.service` is installed as a user service (or system user unit) and `filbert-daemon`
/// is currently offline, revive it asynchronously on a background thread so opening Filbert brings
/// the background watcher and top menu-bar indicator online without blocking startup.
fn maybe_revive_installed_daemon_async() {
    let user_unit_installed = dirs::config_dir()
        .map(|d| d.join("systemd/user/filbert.service").is_file())
        .unwrap_or(false)
        || std::path::Path::new("/usr/lib/systemd/user/filbert.service").is_file();
    if !user_unit_installed {
        return;
    }
    std::thread::spawn(|| {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "start", "filbert.service"])
            .output();
    });
}


