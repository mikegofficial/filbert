use jiff::Timestamp;
use filbert_core::actions::send_notification;
use filbert_core::appsweep::{scan_app_leftovers, trash_leftovers};
use filbert_core::engine::{preview_folder, run_folder, FolderRunReport};
use filbert_core::ipc::{DaemonStatus, IpcRequest, IpcResponse};
use filbert_core::store::{ActivityStatus, AppState, StorePaths};
use filbert_core::trash::{empty_trash, scan_trash, sweep_trash, TrashPaths};
use filbert_core::undo::apply_undo;
use filbert_core::Config;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_: libc::c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

struct SharedState {
    config: Config,
    state: AppState,
    paths: StorePaths,
    trash: TrashPaths,
    started_at: Instant,
    last_sweep_at: Option<Timestamp>,
    last_trash_check: Option<Instant>,
    last_appsweep_check: Option<Instant>,
    last_config_mtime: Option<SystemTime>,
    total_actions_session: u64,
    watcher_reload: AtomicBool,
    /// Prevent feedback loops from our own xattr/rename mutations.
    recent_actions: HashMap<PathBuf, Instant>,
}

impl SharedState {
    fn save_state(&self) {
        if let Err(e) = self.paths.save_state(&self.state) {
            eprintln!("filbert-daemon: failed to save state: {e}");
        }
    }

    fn save_config(&self) {
        if let Err(e) = self.paths.save_config(&self.config) {
            eprintln!("filbert-daemon: failed to save config: {e}");
        }
    }

    fn reload_config_from_disk(&mut self) {
        self.config = self.paths.load_config();
        self.last_config_mtime = fs::metadata(&self.paths.config_file)
            .and_then(|m| m.modified())
            .ok();
        self.watcher_reload.store(true, Ordering::SeqCst);
    }

    fn maybe_reload_if_changed(&mut self) {
        let cur_mtime = fs::metadata(&self.paths.config_file)
            .and_then(|m| m.modified())
            .ok();
        if cur_mtime.is_some() && cur_mtime != self.last_config_mtime {
            self.reload_config_from_disk();
        }
    }

    fn status(&self) -> DaemonStatus {
        let watched_folders = self.config.folders.iter().filter(|f| f.enabled).count();
        let active_rules = self
            .config
            .folders
            .iter()
            .filter(|f| f.enabled)
            .flat_map(|f| f.rules.iter())
            .filter(|r| r.enabled)
            .count();
        DaemonStatus {
            running: true,
            pid: std::process::id(),
            paused: self.config.settings.paused,
            watched_folders,
            active_rules,
            uptime_secs: self.started_at.elapsed().as_secs(),
            last_sweep_at: self.last_sweep_at,
            total_actions_session: self.total_actions_session,
        }
    }

    fn run_all_folders(&mut self, folder_id: Option<&str>) -> Vec<FolderRunReport> {
        let mut reports = Vec::new();
        let folders = self.config.folders.clone();
        for folder in &folders {
            if let Some(target_id) = folder_id {
                if folder.id != target_id {
                    continue;
                }
            } else if !folder.enabled {
                continue;
            }
            if !folder.path.is_dir() {
                continue;
            }
            let report = run_folder(folder, &self.config, &mut self.state, &self.trash);
            self.total_actions_session += report.actions_executed as u64;
            if report.matched_files > 0 {
                self.recent_actions
                    .insert(folder.path.clone(), Instant::now());
            }
            reports.push(report);
        }
        self.last_sweep_at = Some(Timestamp::now());
        self.save_state();
        reports
    }

    fn run_periodic_maintenance(&mut self) {
        self.maybe_reload_if_changed();
        if self.config.settings.paused {
            return;
        }

        // Run folder rules for time/size based conditions (e.g. "older than 14 days").
        self.run_all_folders(None);

        // Check XDG Trash cleanup schedule.
        if self.config.trash.enabled {
            let interval = Duration::from_secs(self.config.trash.check_interval_mins.max(5) * 60);
            let due = self
                .last_trash_check
                .map(|t| t.elapsed() >= interval)
                .unwrap_or(true);
            if due {
                self.last_trash_check = Some(Instant::now());
                let rep = sweep_trash(&self.trash, &self.config.trash, false);
                if rep.purged_count > 0 && self.config.trash.notify_on_purge {
                    send_notification(
                        "Filbert Trash Cleanup",
                        &format!(
                            "Removed {} item(s), freed {}",
                            rep.purged_count,
                            filbert_core::metadata::format_bytes(rep.reclaimed_bytes)
                        ),
                    );
                }
                self.config.trash.last_sweep_at = Some(Timestamp::now());
                self.save_config();
                self.last_config_mtime = fs::metadata(&self.paths.config_file)
                    .and_then(|m| m.modified())
                    .ok();
            }
        }

        // Check App Sweep baseline for newly uninstalled apps (never auto-deletes!).
        if self.config.app_sweep.enabled {
            let interval =
                Duration::from_secs(self.config.app_sweep.check_interval_mins.max(10) * 60);
            let due = self
                .last_appsweep_check
                .map(|t| t.elapsed() >= interval)
                .unwrap_or(true);
            if due {
                self.last_appsweep_check = Some(Instant::now());
                let res = scan_app_leftovers(&self.config.app_sweep, &self.state.app_sweep);
                self.state.app_sweep = res.updated_snapshot;
                self.save_state();
                if !res.newly_removed_apps.is_empty() && self.config.app_sweep.notify_on_detect {
                    let count = res.newly_removed_apps.len();
                    let names: Vec<_> = res
                        .newly_removed_apps
                        .iter()
                        .take(3)
                        .map(|r| r.id.as_str())
                        .collect();
                    send_notification(
                        "Filbert App Sweep",
                        &format!(
                            "Detected {count} removed app(s) ({}). Open Filbert to review leftovers.",
                            names.join(", ")
                        ),
                    );
                }
            }
        }

        // Prune old cooldown records.
        self.recent_actions
            .retain(|_, ts| ts.elapsed() < Duration::from_secs(10));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let once = args.iter().any(|a| a == "--once");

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
    let last_config_mtime = fs::metadata(&paths.config_file)
        .and_then(|m| m.modified())
        .ok();
    let trash = TrashPaths::default_xdg();

    let shared = Arc::new(Mutex::new(SharedState {
        config,
        state,
        paths: paths.clone(),
        trash,
        started_at: Instant::now(),
        last_sweep_at: None,
        last_trash_check: None,
        last_appsweep_check: None,
        last_config_mtime,
        total_actions_session: 0,
        watcher_reload: AtomicBool::new(false),
        recent_actions: HashMap::new(),
    }));

    if once {
        let mut guard = shared.lock().unwrap();
        let reports = guard.run_all_folders(None);
        for r in reports {
            println!(
                "{}: scanned={} matched={} acted={} errors={}",
                r.folder_name, r.scanned_files, r.matched_files, r.actions_executed, r.errors
            );
        }
        return;
    }

    unsafe {
        libc::signal(libc::SIGTERM, handle_signal as *const () as usize);
        libc::signal(libc::SIGINT, handle_signal as *const () as usize);
    }

    // Bind Unix domain socket for instant GUI/CLI IPC.
    if paths.socket_path.exists() {
        let _ = fs::remove_file(&paths.socket_path);
    }
    if let Some(parent) = paths.socket_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let listener = match UnixListener::bind(&paths.socket_path) {
        Ok(l) => {
            let _ = fs::set_permissions(&paths.socket_path, fs::Permissions::from_mode(0o600));
            let _ = l.set_nonblocking(true);
            l
        }
        Err(e) => {
            eprintln!(
                "filbert-daemon: failed to bind IPC socket {}: {e}",
                paths.socket_path.display()
            );
            std::process::exit(1);
        }
    };

    // Start IPC accept thread.
    let ipc_shared = Arc::clone(&shared);
    let ipc_handle = thread::spawn(move || run_ipc_loop(listener, ipc_shared));

    // Set up inotify filesystem watcher.
    let (fs_tx, fs_rx) = mpsc::channel::<notify::Result<Event>>();
    let mut watcher = RecommendedWatcher::new(
        move |res| {
            let _ = fs_tx.send(res);
        },
        notify::Config::default(),
    )
    .expect("failed to initialize inotify watcher");

    let mut watched_set: HashSet<PathBuf> = HashSet::new();
    sync_watches(&shared, &mut watcher, &mut watched_set);

    println!(
        "filbert-daemon started (pid={}, socket={})",
        std::process::id(),
        paths.socket_path.display()
    );

    // Run initial maintenance pass shortly after boot.
    let mut next_sweep = Instant::now() + Duration::from_secs(2);
    let mut pending_folders: HashSet<String> = HashSet::new();
    let mut debounce_deadline: Option<Instant> = None;

    while !SHUTDOWN.load(Ordering::SeqCst) {
        // Reload watches if config changed via IPC or disk edit.
        {
            let mut guard = shared.lock().unwrap();
            guard.maybe_reload_if_changed();
            if guard.watcher_reload.swap(false, Ordering::SeqCst) {
                drop(guard);
                sync_watches(&shared, &mut watcher, &mut watched_set);
            }
        }

        // Drain incoming inotify events with a short wait so we stay responsive to shutdown & timers.
        match fs_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Ok(event)) => {
                if is_relevant_event(&event.kind) {
                    let guard = shared.lock().unwrap();
                    if !guard.config.settings.paused {
                        let debounce = Duration::from_millis(guard.config.settings.debounce_ms.max(150));
                        for p in &event.paths {
                            for folder in &guard.config.folders {
                                if folder.enabled && p.starts_with(&folder.path) {
                                    // Ignore bursts triggered by our own recent action within 2s.
                                    let cooled = guard
                                        .recent_actions
                                        .get(&folder.path)
                                        .map(|t| t.elapsed() < Duration::from_secs(2))
                                        .unwrap_or(false);
                                    if !cooled {
                                        pending_folders.insert(folder.id.clone());
                                        debounce_deadline = Some(Instant::now() + debounce);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            Ok(Err(e)) => eprintln!("filbert-daemon: watch error: {e}"),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }

        // Flush debounced folder runs.
        if let Some(deadline) = debounce_deadline {
            if Instant::now() >= deadline {
                let ids: Vec<String> = pending_folders.drain().collect();
                debounce_deadline = None;
                let mut guard = shared.lock().unwrap();
                if !guard.config.settings.paused {
                    for id in ids {
                        guard.run_all_folders(Some(&id));
                    }
                }
            }
        }

        // Periodic sweep for age/size conditions, Trash, and App Sweep.
        if Instant::now() >= next_sweep {
            let interval_secs = {
                let mut guard = shared.lock().unwrap();
                guard.run_periodic_maintenance();
                guard.config.settings.sweep_interval_secs.max(15)
            };
            next_sweep = Instant::now() + Duration::from_secs(interval_secs);
        }
    }

    let _ = fs::remove_file(&paths.socket_path);
    let _ = ipc_handle.join();
    println!("filbert-daemon stopped cleanly.");
}

fn is_relevant_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Any
    )
}

fn sync_watches(
    shared: &Arc<Mutex<SharedState>>,
    watcher: &mut RecommendedWatcher,
    watched_set: &mut HashSet<PathBuf>,
) {
    let desired: HashSet<PathBuf> = {
        let guard = shared.lock().unwrap();
        guard
            .config
            .folders
            .iter()
            .filter(|f| f.enabled && f.path.is_dir())
            .map(|f| f.path.clone())
            .collect()
    };

    for old in watched_set.difference(&desired).cloned().collect::<Vec<_>>() {
        let _ = watcher.unwatch(&old);
        watched_set.remove(&old);
    }
    for new_dir in desired.difference(watched_set).cloned().collect::<Vec<_>>() {
        if let Err(e) = watcher.watch(&new_dir, RecursiveMode::NonRecursive) {
            eprintln!("filbert-daemon: cannot watch {}: {e}", new_dir.display());
        } else {
            watched_set.insert(new_dir);
        }
    }
}

fn run_ipc_loop(listener: UnixListener, shared: Arc<Mutex<SharedState>>) {
    while !SHUTDOWN.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, _)) => {
                let shared_c = Arc::clone(&shared);
                thread::spawn(move || handle_client(stream, shared_c));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(80));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn handle_client(stream: UnixStream, shared: Arc<Mutex<SharedState>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let Ok(read_clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_clone);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }

    let resp = match serde_json::from_str::<IpcRequest>(&line) {
        Ok(req) => dispatch_request(req, &shared),
        Err(e) => IpcResponse::Error {
            message: format!("Invalid request: {e}"),
        },
    };

    if let Ok(mut out) = serde_json::to_string(&resp) {
        out.push('\n');
        let mut w = stream;
        let _ = w.write_all(out.as_bytes());
        let _ = w.flush();
    }
}

fn dispatch_request(req: IpcRequest, shared: &Arc<Mutex<SharedState>>) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::Pong,
        IpcRequest::GetStatus => {
            let guard = shared.lock().unwrap();
            IpcResponse::Status(guard.status())
        }
        IpcRequest::SetPaused { paused } => {
            let mut guard = shared.lock().unwrap();
            guard.config.settings.paused = paused;
            guard.save_config();
            guard.last_config_mtime = fs::metadata(&guard.paths.config_file)
                .and_then(|m| m.modified())
                .ok();
            IpcResponse::Status(guard.status())
        }
        IpcRequest::ReloadConfig => {
            let mut guard = shared.lock().unwrap();
            guard.reload_config_from_disk();
            IpcResponse::Status(guard.status())
        }
        IpcRequest::RunNow { folder_id } => {
            let mut guard = shared.lock().unwrap();
            let reports = guard.run_all_folders(folder_id.as_deref());
            IpcResponse::RunReports(reports)
        }
        IpcRequest::PreviewFolder { folder_id } => {
            let guard = shared.lock().unwrap();
            match guard.config.folders.iter().find(|f| f.id == folder_id) {
                Some(folder) => {
                    let preview = preview_folder(folder, &guard.config, &guard.state);
                    IpcResponse::Preview(preview)
                }
                None => IpcResponse::Error {
                    message: "Folder not found.".into(),
                },
            }
        }
        IpcRequest::ScanTrash => {
            let guard = shared.lock().unwrap();
            IpcResponse::TrashStats(scan_trash(&guard.trash))
        }
        IpcRequest::RunTrashSweep { dry_run } => {
            let mut guard = shared.lock().unwrap();
            let rep = sweep_trash(&guard.trash, &guard.config.trash, dry_run);
            if !dry_run {
                guard.config.trash.last_sweep_at = Some(Timestamp::now());
                guard.save_config();
            }
            IpcResponse::TrashReport(rep)
        }
        IpcRequest::EmptyTrash => {
            let guard = shared.lock().unwrap();
            IpcResponse::TrashReport(empty_trash(&guard.trash))
        }
        IpcRequest::ScanAppSweep => {
            let mut guard = shared.lock().unwrap();
            let res = scan_app_leftovers(&guard.config.app_sweep, &guard.state.app_sweep);
            guard.state.app_sweep = res.updated_snapshot.clone();
            guard.save_state();
            IpcResponse::AppSweepScan(res)
        }
        IpcRequest::CleanAppSweep { paths } => {
            let guard = shared.lock().unwrap();
            IpcResponse::AppSweepClean(trash_leftovers(&paths, &guard.trash))
        }
        IpcRequest::GetActivity { limit } => {
            let guard = shared.lock().unwrap();
            let items = guard.state.activity.iter().take(limit).cloned().collect();
            IpcResponse::Activity(items)
        }
        IpcRequest::UndoEntry { entry_id } => {
            let mut guard = shared.lock().unwrap();
            let Some(pos) = guard.state.activity.iter().position(|e| e.id == entry_id) else {
                return IpcResponse::Error {
                    message: "Activity entry not found.".into(),
                };
            };
            if !guard.state.activity[pos].can_undo() {
                return IpcResponse::Error {
                    message: "This entry cannot be undone.".into(),
                };
            }
            let records = guard.state.activity[pos].undo_records.clone();
            let rep = apply_undo(&records);
            guard.state.activity[pos].status = ActivityStatus::Undone;
            guard.save_state();
            IpcResponse::Undo(rep)
        }
        IpcRequest::Shutdown => {
            SHUTDOWN.store(true, Ordering::SeqCst);
            IpcResponse::Ok {
                message: "Shutting down.".into(),
            }
        }
    }
}
