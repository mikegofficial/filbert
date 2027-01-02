//! Pure-Rust application controller for `filbert-gui` (zero GTK dependencies).

use filbert_core::appsweep::{
    scan_app_leftovers, trash_leftovers, AppSweepCleanReport, AppSweepScanResult,
};
use filbert_core::engine::{
    evaluate_rule_with_ai, preview_folder, preview_rule_across_scope, run_folder, run_single_rule,
    AiEvalContext, EvaluationResult, FolderPreview, FolderRunReport, RuleScopePreview,
};
use filbert_core::ipc::{send_request, DaemonStatus, IpcRequest, IpcResponse};
use filbert_core::metadata::FileMetadata;
use filbert_core::store::{ActivityEntry, ActivityStatus, AppState, StorePaths};
use filbert_core::trash::{
    empty_trash, scan_trash, sweep_trash, TrashPaths, TrashReport, TrashStats,
};
use filbert_core::undo::{apply_undo, UndoReport};
use filbert_core::{AiProviderKind, Config, Rule};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;
use zeroize::Zeroizing;

pub struct AppController {
    pub paths: StorePaths,
    pub trash: TrashPaths,
    pub config: Config,
    pub state: AppState,
    /// Explicit session-only in-memory fallback for API keys if Secret Service is unavailable.
    /// Zeroized on drop; never serialized to disk.
    pub session_keys: HashMap<AiProviderKind, Zeroizing<String>>,
    /// Number of cloud AI calls sent in this GUI session (soft cap at 30 with confirm).
    pub cloud_requests_session: u32,
    /// Timestamp of the last cloud AI send (enforces 3-second cooldown against double-clicks).
    pub last_cloud_send: Option<Instant>,
}

impl AppController {
    pub fn new() -> Self {
        let paths = StorePaths::default_xdg();
        let _ = paths.ensure_dirs();
        let config = if paths.config_file.exists() {
            paths.load_config()
        } else {
            let def = Config::default();
            let _ = paths.save_config(&def);
            def
        };
        let state = paths.load_state();
        Self {
            paths,
            trash: TrashPaths::default_xdg(),
            config,
            state,
            session_keys: HashMap::new(),
            cloud_requests_session: 0,
            last_cloud_send: None,
        }
    }

    pub fn save_config(&self) {
        if let Err(e) = self.paths.save_config(&self.config) {
            eprintln!("filbert: failed to save config: {e}");
        }
        let _ = send_request(&self.paths.socket_path, &IpcRequest::ReloadConfig);
    }

    pub fn reload_state(&mut self) {
        self.state = self.paths.load_state();
    }

    pub fn save_state(&self) {
        if let Err(e) = self.paths.save_state(&self.state) {
            eprintln!("filbert: failed to save state: {e}");
        }
    }

    pub fn daemon_status(&self) -> Option<DaemonStatus> {
        match send_request(&self.paths.socket_path, &IpcRequest::GetStatus) {
            Ok(IpcResponse::Status(s)) => Some(s),
            _ => None,
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        self.config.settings.paused = paused;
        self.save_config();
        let _ = send_request(&self.paths.socket_path, &IpcRequest::SetPaused { paused });
    }

    pub fn start_daemon(&self) -> Result<(), String> {
        if let Ok(out) = Command::new("systemctl")
            .args(["--user", "start", "filbert.service"])
            .output()
        {
            if out.status.success() {
                return Ok(());
            }
        }
        let daemon_bin = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("filbert-daemon")))
            .filter(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("filbert-daemon"));
        filbert_core::metadata::spawn_and_reap(Command::new(&daemon_bin))
            .map_err(|e| format!("Could not start {}: {e}", daemon_bin.display()))
    }

    pub fn stop_daemon(&self) {
        let _ = send_request(&self.paths.socket_path, &IpcRequest::Shutdown);
        let _ = Command::new("systemctl")
            .args(["--user", "stop", "filbert.service"])
            .output();
    }

    pub fn is_autostart_enabled(&self) -> bool {
        Command::new("systemctl")
            .args(["--user", "is-enabled", "filbert.service"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    pub fn set_autostart_enabled(&self, enabled: bool) -> Result<(), String> {
        let action = if enabled { "enable" } else { "disable" };
        let out = Command::new("systemctl")
            .args(["--user", action, "--now", "filbert.service"])
            .output()
            .map_err(|e| format!("systemctl unavailable: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
        }
    }

    pub fn run_now(&mut self, folder_id: Option<&str>) -> Vec<FolderRunReport> {
        if let Ok(IpcResponse::RunReports { reports: reps }) = send_request(
            &self.paths.socket_path,
            &IpcRequest::RunNow {
                folder_id: folder_id.map(|s| s.to_string()),
            },
        ) {
            self.reload_state();
            return reps;
        }
        self.reload_state();
        let cfg = self.config.clone();
        let mut reports = Vec::new();
        for folder in &cfg.folders {
            if let Some(id) = folder_id {
                if folder.id != id {
                    continue;
                }
            } else if !folder.enabled {
                continue;
            }
            if folder.path.is_dir() {
                reports.push(run_folder(folder, &cfg, &mut self.state, &self.trash));
            }
        }
        self.save_state();
        reports
    }

    pub fn run_rule(&mut self, rule_id: &str) -> Vec<FolderRunReport> {
        if let Ok(IpcResponse::RunReports { reports: reps }) = send_request(
            &self.paths.socket_path,
            &IpcRequest::RunRule {
                rule_id: rule_id.to_string(),
            },
        ) {
            self.reload_state();
            return reps;
        }
        self.reload_state();
        let cfg = self.config.clone();
        let Some(rule) = cfg.automations.iter().find(|r| r.id == rule_id).cloned() else {
            return Vec::new();
        };
        let reports = run_single_rule(&rule, &cfg, &mut self.state, &self.trash);
        self.save_state();
        reports
    }

    pub fn preview_rule_scope(&self, rule: &Rule) -> RuleScopePreview {
        preview_rule_across_scope(rule, &self.config, &self.state, 100)
    }

    pub fn preview_folder(&mut self, folder_id: &str) -> Option<FolderPreview> {
        self.reload_state();
        let folder = self.config.folders.iter().find(|f| f.id == folder_id)?;
        Some(preview_folder(folder, &self.config, &self.state))
    }

    /// Deterministic local evaluation (never spawns AI worker or shell scripts) for instant preview.
    pub fn evaluate_rule_fast(&self, rule: &Rule, file_path: &Path) -> Option<EvaluationResult> {
        let meta = FileMetadata::from_path(file_path).ok()?;
        let last_matched = self.state.last_matched_for(file_path);
        let mut text_cache = None;
        let mut state_clone = self.state.clone();
        let mut ai_ctx = AiEvalContext {
            ai_settings: &self.config.ai,
            state: &mut state_clone,
            allow_cloud: rule.ai_smart_match_allow_cloud,
            spawn_worker: false,
        };
        Some(evaluate_rule_with_ai(
            rule,
            &meta,
            last_matched,
            &mut text_cache,
            false,
            Some(&mut ai_ctx),
        ))
    }

    /// Live evaluation with AI worker spawning enabled (called asynchronously on user click).
    pub fn evaluate_rule_live_ai(&mut self, rule: &Rule, file_path: &Path) -> Option<EvaluationResult> {
        let meta = FileMetadata::from_path(file_path).ok()?;
        let last_matched = self.state.last_matched_for(file_path);
        let mut text_cache = None;
        let mut ai_ctx = AiEvalContext {
            ai_settings: &self.config.ai,
            state: &mut self.state,
            allow_cloud: rule.ai_smart_match_allow_cloud,
            spawn_worker: true,
        };
        let eval = evaluate_rule_with_ai(
            rule,
            &meta,
            last_matched,
            &mut text_cache,
            false,
            Some(&mut ai_ctx),
        );
        self.save_state();
        Some(eval)
    }

    pub fn get_activity(&mut self, limit: usize) -> Vec<ActivityEntry> {
        if let Ok(IpcResponse::Activity { items: list }) = send_request(
            &self.paths.socket_path,
            &IpcRequest::GetActivity { limit },
        ) {
            return list;
        }
        self.reload_state();
        self.state.activity.iter().take(limit).cloned().collect()
    }

    pub fn undo_entry(&mut self, entry_id: &str) -> Result<UndoReport, String> {
        if let Ok(resp) = send_request(
            &self.paths.socket_path,
            &IpcRequest::UndoEntry {
                entry_id: entry_id.into(),
            },
        ) {
            self.reload_state();
            return match resp {
                IpcResponse::Undo(rep) => Ok(rep),
                IpcResponse::Error { message } => Err(message),
                _ => Err("Unexpected daemon reply".into()),
            };
        }
        self.reload_state();
        let pos = self
            .state
            .activity
            .iter()
            .position(|e| e.id == entry_id)
            .ok_or_else(|| "Activity entry not found".to_string())?;
        if !self.state.activity[pos].can_undo() {
            return Err("This entry cannot be undone.".into());
        }
        let recs = self.state.activity[pos].undo_records.clone();
        let rep = apply_undo(&recs);
        self.state.activity[pos].status = ActivityStatus::Undone;
        self.save_state();
        Ok(rep)
    }

    pub fn scan_trash(&self) -> TrashStats {
        scan_trash(&self.trash)
    }

    pub fn run_trash_sweep(&mut self, dry_run: bool) -> TrashReport {
        let cfg = self.config.trash.clone();
        let rep = sweep_trash(&self.trash, &cfg, dry_run);
        if !dry_run {
            self.config.trash.last_sweep_at = Some(jiff::Timestamp::now());
            self.save_config();
        }
        rep
    }

    pub fn empty_trash(&self) -> TrashReport {
        empty_trash(&self.trash)
    }

    pub fn scan_app_sweep(&mut self) -> AppSweepScanResult {
        self.reload_state();
        let cfg = self.config.app_sweep.clone();
        let prev = self.state.app_sweep.clone();
        let res = scan_app_leftovers(&cfg, &prev);
        self.state.app_sweep = res.updated_snapshot.clone();
        self.save_state();
        res
    }

    pub fn clean_app_sweep(&self, paths: &[PathBuf]) -> AppSweepCleanReport {
        trash_leftovers(paths, &self.trash)
    }
}
