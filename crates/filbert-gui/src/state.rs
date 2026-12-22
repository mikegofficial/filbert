use filbert_core::appsweep::{scan_app_leftovers, trash_leftovers, AppSweepCleanReport, AppSweepScanResult};
use filbert_core::engine::{preview_folder, run_folder, FolderPreview, FolderRunReport};
use filbert_core::ipc::{send_request, DaemonStatus, IpcRequest, IpcResponse};
use filbert_core::store::{ActivityEntry, ActivityStatus, AppState, StorePaths};
use filbert_core::trash::{empty_trash, scan_trash, sweep_trash, TrashPaths, TrashReport, TrashStats};
use filbert_core::undo::{apply_undo, UndoReport};
use filbert_core::{AiProviderKind, Config};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;
use zeroize::Zeroizing;

pub struct AppController {
    pub paths: StorePaths,
    pub trash: TrashPaths,
    pub config: RefCell<Config>,
    pub state: RefCell<AppState>,
    /// Explicit session-only in-memory fallback for API keys if Secret Service is unavailable.
    /// Zeroized on drop; never serialized to disk.
    pub session_keys: RefCell<HashMap<AiProviderKind, Zeroizing<String>>>,
    /// Number of cloud AI calls sent in this GUI session (soft cap at 30 with confirm).
    pub cloud_requests_session: Cell<u32>,
    /// Timestamp of the last cloud AI send (enforces 3-second cooldown against double-clicks).
    pub last_cloud_send: RefCell<Option<Instant>>,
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
            config: RefCell::new(config),
            state: RefCell::new(state),
            session_keys: RefCell::new(HashMap::new()),
            cloud_requests_session: Cell::new(0),
            last_cloud_send: RefCell::new(None),
        }
    }

    pub fn save_config(&self) {
        let cfg = self.config.borrow();
        if let Err(e) = self.paths.save_config(&cfg) {
            eprintln!("filbert: failed to save config: {e}");
        }
        drop(cfg);
        // Notify running daemon to reload immediately.
        let _ = send_request(&self.paths.socket_path, &IpcRequest::ReloadConfig);
    }

    pub fn reload_state(&self) {
        *self.state.borrow_mut() = self.paths.load_state();
    }

    pub fn save_state(&self) {
        let st = self.state.borrow();
        if let Err(e) = self.paths.save_state(&st) {
            eprintln!("filbert: failed to save state: {e}");
        }
    }

    pub fn daemon_status(&self) -> Option<DaemonStatus> {
        match send_request(&self.paths.socket_path, &IpcRequest::GetStatus) {
            Ok(IpcResponse::Status(s)) => Some(s),
            _ => None,
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.config.borrow_mut().settings.paused = paused;
        self.save_config();
        let _ = send_request(&self.paths.socket_path, &IpcRequest::SetPaused { paused });
    }

    pub fn start_daemon(&self) -> Result<(), String> {
        // Prefer systemd --user unit when installed.
        if let Ok(out) = Command::new("systemctl")
            .args(["--user", "start", "filbert.service"])
            .output()
        {
            if out.status.success() {
                return Ok(());
            }
        }
        // Fallback: look for filbert-daemon next to current executable or on PATH.
        let daemon_bin = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("filbert-daemon")))
            .filter(|p| p.exists())
            .unwrap_or_else(|| PathBuf::from("filbert-daemon"));
        Command::new(&daemon_bin)
            .spawn()
            .map(|_| ())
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

    pub fn run_now(&self, folder_id: Option<&str>) -> Vec<FolderRunReport> {
        if let Ok(IpcResponse::RunReports(reps)) = send_request(
            &self.paths.socket_path,
            &IpcRequest::RunNow {
                folder_id: folder_id.map(|s| s.to_string()),
            },
        ) {
            self.reload_state();
            return reps;
        }
        // Fallback: run directly in-process when daemon isn't running.
        self.reload_state();
        let cfg = self.config.borrow().clone();
        let mut st = self.state.borrow_mut();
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
                reports.push(run_folder(folder, &cfg, &mut st, &self.trash));
            }
        }
        drop(st);
        self.save_state();
        reports
    }

    pub fn preview_folder(&self, folder_id: &str) -> Option<FolderPreview> {
        self.reload_state();
        let cfg = self.config.borrow();
        let st = self.state.borrow();
        let folder = cfg.folders.iter().find(|f| f.id == folder_id)?;
        Some(preview_folder(folder, &cfg, &st))
    }

    pub fn get_activity(&self, limit: usize) -> Vec<ActivityEntry> {
        if let Ok(IpcResponse::Activity(list)) = send_request(
            &self.paths.socket_path,
            &IpcRequest::GetActivity { limit },
        ) {
            return list;
        }
        self.reload_state();
        self.state
            .borrow()
            .activity
            .iter()
            .take(limit)
            .cloned()
            .collect()
    }

    pub fn undo_entry(&self, entry_id: &str) -> Result<UndoReport, String> {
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
        let mut st = self.state.borrow_mut();
        let pos = st
            .activity
            .iter()
            .position(|e| e.id == entry_id)
            .ok_or_else(|| "Activity entry not found".to_string())?;
        if !st.activity[pos].can_undo() {
            return Err("This entry cannot be undone.".into());
        }
        let recs = st.activity[pos].undo_records.clone();
        let rep = apply_undo(&recs);
        st.activity[pos].status = ActivityStatus::Undone;
        drop(st);
        self.save_state();
        Ok(rep)
    }

    pub fn scan_trash(&self) -> TrashStats {
        scan_trash(&self.trash)
    }

    pub fn run_trash_sweep(&self, dry_run: bool) -> TrashReport {
        let cfg = self.config.borrow().trash.clone();
        let rep = sweep_trash(&self.trash, &cfg, dry_run);
        if !dry_run {
            self.config.borrow_mut().trash.last_sweep_at = Some(jiff::Timestamp::now());
            self.save_config();
        }
        rep
    }

    pub fn empty_trash(&self) -> TrashReport {
        empty_trash(&self.trash)
    }

    pub fn scan_app_sweep(&self) -> AppSweepScanResult {
        self.reload_state();
        let cfg = self.config.borrow().app_sweep.clone();
        let prev = self.state.borrow().app_sweep.clone();
        let res = scan_app_leftovers(&cfg, &prev);
        self.state.borrow_mut().app_sweep = res.updated_snapshot.clone();
        self.save_state();
        res
    }

    pub fn clean_app_sweep(&self, paths: &[PathBuf]) -> AppSweepCleanReport {
        trash_leftovers(paths, &self.trash)
    }
}
