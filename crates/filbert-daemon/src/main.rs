use filbert_core::actions::send_notification;
use filbert_core::appsweep::{scan_app_leftovers, trash_leftovers};
use filbert_core::engine::{preview_folder, run_folder_settled, FolderRunReport};
use filbert_core::ipc::{
    send_request, DaemonStatus, IpcRequest, IpcResponse, MAX_IPC_REQUEST_BYTES,
};
use filbert_core::store::{ActivityStatus, AppState, StorePaths};
use filbert_core::trash::{empty_trash, scan_trash, sweep_trash, TrashPaths};
use filbert_core::undo::apply_undo;
use filbert_core::Config;
use jiff::Timestamp;
use notify::event::{AccessKind, AccessMode};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

mod tray;

pub(crate) static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static ACTIVE_IPC_CLIENTS: AtomicUsize = AtomicUsize::new(0);
const MAX_CONCURRENT_IPC_CLIENTS: usize = 32;

extern "C" fn handle_signal(_: libc::c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

pub(crate) struct DaemonContext {
    /// Short-held metadata lock (status, config/state snapshots, delta merges).
    /// Never held across filesystem sweeps or external command execution.
    pub(crate) shared: Mutex<SharedState>,
    /// Serializes folder sweeps, trash sweeps, and undo mutations against each other
    /// while leaving `GetStatus`, `Ping`, `GetActivity`, and `SetPaused` non-blocking.
    pub(crate) sweep_gate: Mutex<()>,
    /// Top menu bar / system tray indicator (`org.kde.StatusNotifierItem`).
    pub(crate) tray: tray::TrayManager,
}

pub(crate) struct SharedState {
    pub(crate) config: Config,
    pub(crate) state: AppState,
    pub(crate) paths: StorePaths,
    pub(crate) trash: TrashPaths,
    pub(crate) started_at: Instant,
    pub(crate) last_sweep_at: Option<Timestamp>,
    pub(crate) last_trash_check: Option<Instant>,
    pub(crate) last_appsweep_check: Option<Instant>,
    pub(crate) last_config_mtime: Option<SystemTime>,
    pub(crate) total_actions_session: u64,
    pub(crate) watcher_reload: AtomicBool,
    /// Prevent feedback loops from our own xattr/rename mutations.
    pub(crate) recent_actions: HashMap<PathBuf, Instant>,
}

impl SharedState {
    fn save_state(&self) {
        if let Err(e) = self.paths.save_state(&self.state) {
            eprintln!("filbert-daemon: failed to save state: {e}");
        }
    }

    pub(crate) fn save_config(&self) {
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

    pub(crate) fn maybe_reload_if_changed(&mut self) {
        let cur_mtime = fs::metadata(&self.paths.config_file)
            .and_then(|m| m.modified())
            .ok();
        if cur_mtime.is_some() && cur_mtime != self.last_config_mtime {
            self.reload_config_from_disk();
        }
    }

    fn status(&self) -> DaemonStatus {
        let watched_folders = self.config.folders.iter().filter(|f| f.enabled).count();
        let active_rules = self.config.active_rules_count();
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
}

fn merge_sweep_deltas(
    guard: &mut SharedState,
    local_state: AppState,
    reports: &[FolderRunReport],
    touched_paths: &[PathBuf],
) {
    for (fid, val) in local_state.folder_counters {
        let entry = guard.state.folder_counters.entry(fid).or_insert(0);
        if val > *entry {
            *entry = val;
        }
    }
    for (rid, delta) in local_state.rule_match_counts {
        *guard.state.rule_match_counts.entry(rid).or_insert(0) += delta;
    }
    for (key, ts) in local_state.file_last_matched {
        match guard.state.file_last_matched.get(&key) {
            Some(prev) if *prev >= ts => {}
            _ => {
                guard.state.file_last_matched.insert(key, ts);
            }
        }
    }
    for (k, entry) in local_state.ai_classification_cache {
        guard.state.store_ai_cache(k, entry);
    }
    if !local_state.activity.is_empty() {
        let max_entries = guard.config.settings.max_activity_entries;
        let mut merged = local_state.activity;
        merged.append(&mut guard.state.activity);
        if merged.len() > max_entries {
            merged.truncate(max_entries);
        }
        guard.state.activity = merged;
    }
    for r in reports {
        guard.total_actions_session += r.actions_executed as u64;
    }
    for p in touched_paths {
        guard.recent_actions.insert(p.clone(), Instant::now());
    }
    guard.last_sweep_at = Some(Timestamp::now());
    guard.save_state();
}

/// Run folder rules outside `shared` lock (serialized by `sweep_gate`), merging state deltas back atomically.
pub(crate) fn execute_folder_sweep(
    ctx: &DaemonContext,
    folder_id: Option<&str>,
    enforce_settle: bool,
) -> Vec<FolderRunReport> {
    let _gate = ctx.sweep_gate.lock().unwrap();
    let folders = {
        let guard = ctx.shared.lock().unwrap();
        guard.config.folders.clone()
    };

    let mut reports = Vec::new();
    let mut ran_any = false;

    for folder_stub in &folders {
        if let Some(target_id) = folder_id {
            if folder_stub.id != target_id {
                continue;
            }
        } else if !folder_stub.enabled {
            continue;
        }
        if !folder_stub.path.is_dir() {
            continue;
        }

        // Snapshot latest config & counter baseline without holding `shared` during I/O.
        let (folder, config_snap, trash_snap, mut local_state) = {
            let guard = ctx.shared.lock().unwrap();
            if folder_id.is_none() && guard.config.settings.paused {
                break;
            }
            let Some(live_folder) = guard
                .config
                .folders
                .iter()
                .find(|f| f.id == folder_stub.id)
                .cloned()
            else {
                continue;
            };
            if folder_id.is_none() && !live_folder.enabled {
                continue;
            }
            let local = AppState {
                activity: Vec::new(),
                folder_counters: guard.state.folder_counters.clone(),
                rule_match_counts: HashMap::new(),
                file_last_matched: guard.state.file_last_matched.clone(),
                ai_classification_cache: guard.state.ai_classification_cache.clone(),
                app_sweep: Default::default(),
            };
            (
                live_folder,
                guard.config.clone(),
                guard.trash.clone(),
                local,
            )
        };

        ran_any = true;
        let report = run_folder_settled(
            &folder,
            &config_snap,
            &mut local_state,
            &trash_snap,
            enforce_settle,
        );

        let touched = if report.matched_files > 0 {
            vec![folder.path.clone()]
        } else {
            Vec::new()
        };
        {
            let mut guard = ctx.shared.lock().unwrap();
            merge_sweep_deltas(&mut guard, local_state, std::slice::from_ref(&report), &touched);
        }

        reports.push(report);
    }

    if !ran_any {
        let mut guard = ctx.shared.lock().unwrap();
        guard.last_sweep_at = Some(Timestamp::now());
    }

    reports
}

/// Run a single top-level automation across all folders in its scope immediately.
fn execute_single_rule(ctx: &DaemonContext, rule_id: &str) -> Result<Vec<FolderRunReport>, String> {
    let _gate = ctx.sweep_gate.lock().unwrap();
    let (rule, config_snap, trash_snap, mut local_state) = {
        let guard = ctx.shared.lock().unwrap();
        let Some(rule) = guard
            .config
            .automations
            .iter()
            .find(|r| r.id == rule_id)
            .cloned()
        else {
            return Err("Automation not found.".into());
        };
        let local = AppState {
            activity: Vec::new(),
            folder_counters: guard.state.folder_counters.clone(),
            rule_match_counts: HashMap::new(),
            file_last_matched: guard.state.file_last_matched.clone(),
            ai_classification_cache: guard.state.ai_classification_cache.clone(),
            app_sweep: Default::default(),
        };
        (rule, guard.config.clone(), guard.trash.clone(), local)
    };

    let reports = filbert_core::engine::run_single_rule(&rule, &config_snap, &mut local_state, &trash_snap);
    let touched: Vec<PathBuf> = config_snap
        .folders_for_rule(&rule)
        .into_iter()
        .map(|f| f.path.clone())
        .collect();
    {
        let mut guard = ctx.shared.lock().unwrap();
        merge_sweep_deltas(&mut guard, local_state, &reports, &touched);
    }
    Ok(reports)
}

/// Run periodic maintenance (folder sweeps, XDG Trash policy, App Sweep baseline) without
/// holding `shared` across disk or subprocess work. Returns folder IDs that still have settling files.
fn run_periodic_maintenance(ctx: &DaemonContext) -> (Vec<String>, u64) {
    let (paused, settle_ms) = {
        let mut guard = ctx.shared.lock().unwrap();
        guard.maybe_reload_if_changed();
        guard
            .recent_actions
            .retain(|_, ts| ts.elapsed() < Duration::from_secs(10));
        (
            guard.config.settings.paused,
            guard.config.settings.settle_delay_ms,
        )
    };
    if paused {
        return (Vec::new(), settle_ms);
    }

    let reports = execute_folder_sweep(ctx, None, true);
    let settling_ids: Vec<String> = reports
        .into_iter()
        .filter(|r| r.settling_files > 0)
        .map(|r| r.folder_id)
        .collect();

    // Check XDG Trash cleanup schedule.
    let trash_job = {
        let mut guard = ctx.shared.lock().unwrap();
        if guard.config.trash.enabled && !guard.config.settings.paused {
            let interval = Duration::from_secs(guard.config.trash.check_interval_mins.max(5) * 60);
            let due = guard
                .last_trash_check
                .map(|t| t.elapsed() >= interval)
                .unwrap_or(true);
            if due {
                guard.last_trash_check = Some(Instant::now());
                Some((guard.trash.clone(), guard.config.trash.clone()))
            } else {
                None
            }
        } else {
            None
        }
    };

    if let Some((trash_paths, trash_cfg)) = trash_job {
        let _gate = ctx.sweep_gate.lock().unwrap();
        let rep = sweep_trash(&trash_paths, &trash_cfg, false);
        if rep.purged_count > 0 && trash_cfg.notify_on_purge {
            send_notification(
                "Filbert Trash Cleanup",
                &format!(
                    "Removed {} item(s), freed {}",
                    rep.purged_count,
                    filbert_core::metadata::format_bytes(rep.reclaimed_bytes)
                ),
            );
        }
        let mut guard = ctx.shared.lock().unwrap();
        guard.config.trash.last_sweep_at = Some(Timestamp::now());
        guard.save_config();
        guard.last_config_mtime = fs::metadata(&guard.paths.config_file)
            .and_then(|m| m.modified())
            .ok();
    }

    // Check App Sweep baseline for newly uninstalled apps (never auto-deletes!).
    let appsweep_job = {
        let mut guard = ctx.shared.lock().unwrap();
        if guard.config.app_sweep.enabled && !guard.config.settings.paused {
            let interval =
                Duration::from_secs(guard.config.app_sweep.check_interval_mins.max(10) * 60);
            let due = guard
                .last_appsweep_check
                .map(|t| t.elapsed() >= interval)
                .unwrap_or(true);
            if due {
                guard.last_appsweep_check = Some(Instant::now());
                Some((
                    guard.config.app_sweep.clone(),
                    guard.state.app_sweep.clone(),
                ))
            } else {
                None
            }
        } else {
            None
        }
    };

    if let Some((app_cfg, prev_snap)) = appsweep_job {
        let _gate = ctx.sweep_gate.lock().unwrap();
        let res = scan_app_leftovers(&app_cfg, &prev_snap);
        if !res.newly_removed_apps.is_empty() && app_cfg.notify_on_detect {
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
        let mut guard = ctx.shared.lock().unwrap();
        guard.state.app_sweep = res.updated_snapshot;
        guard.save_state();
    }

    (settling_ids, settle_ms)
}

fn bind_ipc_socket_secure(socket_path: &std::path::Path) -> Result<UnixListener, String> {
    if socket_path.exists() {
        if matches!(
            send_request(socket_path, &IpcRequest::Ping),
            Ok(IpcResponse::Pong)
        ) {
            return Err(format!(
                "another filbert-daemon instance is already listening on {}",
                socket_path.display()
            ));
        }
        let _ = fs::remove_file(socket_path);
    }
    if let Some(parent) = socket_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    // Enforce 0o600 atomically at bind time via process umask before any threads are spawned.
    let prev_umask = unsafe { libc::umask(0o177) };
    let bind_res = UnixListener::bind(socket_path);
    unsafe {
        libc::umask(prev_umask);
    }
    let listener = bind_res.map_err(|e| {
        format!(
            "failed to bind IPC socket {}: {e}",
            socket_path.display()
        )
    })?;
    let _ = fs::set_permissions(socket_path, fs::Permissions::from_mode(0o600));
    let _ = listener.set_nonblocking(true);
    Ok(listener)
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

    let ctx = Arc::new(DaemonContext {
        shared: Mutex::new(SharedState {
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
        }),
        sweep_gate: Mutex::new(()),
        tray: tray::TrayManager::new(),
    });

    if once {
        let reports = execute_folder_sweep(&ctx, None, false);
        for r in reports {
            println!(
                "{}: scanned={} matched={} acted={} errors={}",
                r.folder_name, r.scanned_files, r.matched_files, r.actions_executed, r.errors
            );
        }
        return;
    }

    let handler = handle_signal as *const () as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }

    let listener = match bind_ipc_socket_secure(&paths.socket_path) {
        Ok(l) => l,
        Err(msg) => {
            eprintln!("filbert-daemon: {msg}");
            std::process::exit(1);
        }
    };

    // Start IPC accept thread.
    let ipc_ctx = Arc::clone(&ctx);
    let ipc_handle = thread::spawn(move || run_ipc_loop(listener, ipc_ctx));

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
    sync_watches(&ctx, &mut watcher, &mut watched_set);
    ctx.tray.sync(&ctx);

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
        // Reload watches & menu-bar tray visibility if config changed via IPC or disk edit.
        {
            let mut guard = ctx.shared.lock().unwrap();
            guard.maybe_reload_if_changed();
            if guard.watcher_reload.swap(false, Ordering::SeqCst) {
                drop(guard);
                sync_watches(&ctx, &mut watcher, &mut watched_set);
                ctx.tray.sync(&ctx);
                ctx.tray.refresh();
            }
        }

        // Drain incoming inotify events with a short wait so we stay responsive to shutdown & timers.
        match fs_rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Ok(event)) => {
                if is_relevant_event(&event.kind) {
                    let guard = ctx.shared.lock().unwrap();
                    if !guard.config.settings.paused {
                        let debounce =
                            Duration::from_millis(guard.config.settings.debounce_ms.max(150));
                        for p in &event.paths {
                            for folder in &guard.config.folders {
                                if folder.enabled && p.starts_with(&folder.path) {
                                    // If a new subdirectory was created inside a folder with active
                                    // DescendSubfolders rules, immediately reload watches so nested
                                    // writes are captured live.
                                    if matches!(event.kind, EventKind::Create(_))
                                        && p.is_dir()
                                        && !watched_set.contains(p)
                                        && filbert_core::engine::folder_effective_watch_depth(
                                            folder,
                                            &guard.config,
                                        ) > 0
                                    {
                                        guard.watcher_reload.store(true, Ordering::SeqCst);
                                    }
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

        // Flush debounced folder runs without holding `shared` across disk/script work.
        if let Some(deadline) = debounce_deadline {
            if Instant::now() >= deadline {
                let ids: Vec<String> = pending_folders.drain().collect();
                debounce_deadline = None;
                let (paused, settle_ms) = {
                    let guard = ctx.shared.lock().unwrap();
                    (
                        guard.config.settings.paused,
                        guard.config.settings.settle_delay_ms,
                    )
                };
                if !paused {
                    let mut retry_settle = false;
                    let mut any_acted = false;
                    for id in ids {
                        let reps = execute_folder_sweep(&ctx, Some(&id), true);
                        if reps.iter().any(|r| r.actions_executed > 0) {
                            any_acted = true;
                        }
                        if reps.iter().any(|r| r.settling_files > 0) {
                            pending_folders.insert(id);
                            retry_settle = true;
                        }
                    }
                    if any_acted {
                        ctx.tray.refresh();
                    }
                    if retry_settle {
                        debounce_deadline =
                            Some(Instant::now() + Duration::from_millis(settle_ms.max(250)));
                    }
                }
            }
        }

        // Periodic sweep for age/size conditions, Trash, and App Sweep.
        if Instant::now() >= next_sweep {
            let prev_actions = ctx.shared.lock().unwrap().total_actions_session;
            let (settling_ids, settle_ms) = run_periodic_maintenance(&ctx);
            if ctx.shared.lock().unwrap().total_actions_session != prev_actions {
                ctx.tray.refresh();
            }
            if !settling_ids.is_empty() {
                for id in settling_ids {
                    pending_folders.insert(id);
                }
                if debounce_deadline.is_none() {
                    debounce_deadline =
                        Some(Instant::now() + Duration::from_millis(settle_ms.max(250)));
                }
            }
            let interval_secs = ctx
                .shared
                .lock()
                .unwrap()
                .config
                .settings
                .sweep_interval_secs
                .max(15);
            next_sweep = Instant::now() + Duration::from_secs(interval_secs);
        }
    }

    ctx.tray.shutdown();
    let _ = fs::remove_file(&paths.socket_path);
    let _ = ipc_handle.join();
    println!("filbert-daemon stopped cleanly.");
}

fn is_relevant_event(kind: &EventKind) -> bool {
    matches!(
        kind,
        EventKind::Create(_)
            | EventKind::Modify(_)
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
            | EventKind::Any
    )
}

const MAX_WATCHES_PER_FOLDER: usize = 256;
const MAX_TOTAL_INOTIFY_WATCHES: usize = 1024;

fn sync_watches(
    ctx: &Arc<DaemonContext>,
    watcher: &mut RecommendedWatcher,
    watched_set: &mut HashSet<PathBuf>,
) {
    let desired: HashSet<PathBuf> = {
        let guard = ctx.shared.lock().unwrap();
        let mut dirs = HashSet::new();
        for folder in guard
            .config
            .folders
            .iter()
            .filter(|f| f.enabled && f.path.is_dir())
        {
            let remaining = MAX_TOTAL_INOTIFY_WATCHES.saturating_sub(dirs.len());
            if remaining == 0 {
                break;
            }
            for dir in filbert_core::engine::collect_watch_directories(
                folder,
                &guard.config,
                MAX_WATCHES_PER_FOLDER.min(remaining),
            ) {
                dirs.insert(dir);
            }
        }
        dirs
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

struct IpcClientGuard;

impl Drop for IpcClientGuard {
    fn drop(&mut self) {
        ACTIVE_IPC_CLIENTS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn run_ipc_loop(listener: UnixListener, ctx: Arc<DaemonContext>) {
    while !SHUTDOWN.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let prev = ACTIVE_IPC_CLIENTS.fetch_add(1, Ordering::SeqCst);
                if prev >= MAX_CONCURRENT_IPC_CLIENTS {
                    ACTIVE_IPC_CLIENTS.fetch_sub(1, Ordering::SeqCst);
                    let busy = IpcResponse::Error {
                        message: "Daemon IPC busy; please retry.".into(),
                    };
                    if let Ok(mut out) = serde_json::to_string(&busy) {
                        out.push('\n');
                        let _ = stream.write_all(out.as_bytes());
                    }
                    continue;
                }
                let ctx_c = Arc::clone(&ctx);
                thread::spawn(move || {
                    let _guard = IpcClientGuard;
                    handle_client(stream, ctx_c);
                });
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

fn handle_client(stream: UnixStream, ctx: Arc<DaemonContext>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let Ok(read_clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_clone.take((MAX_IPC_REQUEST_BYTES + 1) as u64));
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
        return;
    }

    let resp = if line.len() > MAX_IPC_REQUEST_BYTES {
        IpcResponse::Error {
            message: "IPC request exceeds 1 MiB safety limit.".into(),
        }
    } else {
        match serde_json::from_str::<IpcRequest>(&line) {
            Ok(req) => dispatch_request(req, &ctx),
            Err(e) => IpcResponse::Error {
                message: format!("Invalid request: {e}"),
            },
        }
    };

    match serde_json::to_string(&resp) {
        Ok(mut out) => {
            out.push('\n');
            let mut w = stream;
            let _ = w.write_all(out.as_bytes());
            let _ = w.flush();
        }
        Err(e) => {
            eprintln!("filbert-daemon: failed to serialize IPC response: {e}");
        }
    }
}

fn dispatch_request(req: IpcRequest, ctx: &Arc<DaemonContext>) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse::Pong,
        IpcRequest::GetStatus => {
            let guard = ctx.shared.lock().unwrap();
            IpcResponse::Status(guard.status())
        }
        IpcRequest::SetPaused { paused } => {
            let status = {
                let mut guard = ctx.shared.lock().unwrap();
                guard.config.settings.paused = paused;
                guard.save_config();
                guard.last_config_mtime = fs::metadata(&guard.paths.config_file)
                    .and_then(|m| m.modified())
                    .ok();
                guard.status()
            };
            ctx.tray.refresh();
            IpcResponse::Status(status)
        }
        IpcRequest::ReloadConfig => {
            let status = {
                let mut guard = ctx.shared.lock().unwrap();
                guard.reload_config_from_disk();
                guard.status()
            };
            ctx.tray.sync(ctx);
            ctx.tray.refresh();
            IpcResponse::Status(status)
        }
        IpcRequest::RunNow { folder_id } => {
            // Explicit manual RunNow processes immediately (`enforce_settle = false`).
            let reports = execute_folder_sweep(ctx, folder_id.as_deref(), false);
            ctx.tray.refresh();
            IpcResponse::RunReports { reports }
        }
        IpcRequest::RunRule { rule_id } => match execute_single_rule(ctx, &rule_id) {
            Ok(reports) => {
                ctx.tray.refresh();
                IpcResponse::RunReports { reports }
            }
            Err(message) => IpcResponse::Error { message },
        },
        IpcRequest::PreviewFolder { folder_id } => {
            let snap = {
                let guard = ctx.shared.lock().unwrap();
                guard
                    .config
                    .folders
                    .iter()
                    .find(|f| f.id == folder_id)
                    .cloned()
                    .map(|folder| (folder, guard.config.clone(), guard.state.clone()))
            };
            match snap {
                Some((folder, cfg, st)) => {
                    IpcResponse::Preview(preview_folder(&folder, &cfg, &st))
                }
                None => IpcResponse::Error {
                    message: "Folder not found.".into(),
                },
            }
        }
        IpcRequest::ScanTrash => {
            let trash = ctx.shared.lock().unwrap().trash.clone();
            IpcResponse::TrashStats(scan_trash(&trash))
        }
        IpcRequest::RunTrashSweep { dry_run } => {
            let _gate = ctx.sweep_gate.lock().unwrap();
            let (trash, trash_cfg) = {
                let guard = ctx.shared.lock().unwrap();
                (guard.trash.clone(), guard.config.trash.clone())
            };
            let rep = sweep_trash(&trash, &trash_cfg, dry_run);
            if !dry_run {
                let mut guard = ctx.shared.lock().unwrap();
                guard.config.trash.last_sweep_at = Some(Timestamp::now());
                guard.save_config();
                guard.last_config_mtime = fs::metadata(&guard.paths.config_file)
                    .and_then(|m| m.modified())
                    .ok();
            }
            IpcResponse::TrashReport(rep)
        }
        IpcRequest::EmptyTrash => {
            let _gate = ctx.sweep_gate.lock().unwrap();
            let trash = ctx.shared.lock().unwrap().trash.clone();
            IpcResponse::TrashReport(empty_trash(&trash))
        }
        IpcRequest::ScanAppSweep => {
            let _gate = ctx.sweep_gate.lock().unwrap();
            let (app_cfg, prev_snap) = {
                let guard = ctx.shared.lock().unwrap();
                (
                    guard.config.app_sweep.clone(),
                    guard.state.app_sweep.clone(),
                )
            };
            let res = scan_app_leftovers(&app_cfg, &prev_snap);
            {
                let mut guard = ctx.shared.lock().unwrap();
                guard.state.app_sweep = res.updated_snapshot.clone();
                guard.save_state();
            }
            IpcResponse::AppSweepScan(res)
        }
        IpcRequest::CleanAppSweep { paths } => {
            let _gate = ctx.sweep_gate.lock().unwrap();
            let trash = ctx.shared.lock().unwrap().trash.clone();
            IpcResponse::AppSweepClean(trash_leftovers(&paths, &trash))
        }
        IpcRequest::GetActivity { limit } => {
            let guard = ctx.shared.lock().unwrap();
            let items = guard.state.activity.iter().take(limit).cloned().collect();
            IpcResponse::Activity { items }
        }
        IpcRequest::UndoEntry { entry_id } => {
            let _gate = ctx.sweep_gate.lock().unwrap();
            let records = {
                let guard = ctx.shared.lock().unwrap();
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
                guard.state.activity[pos].undo_records.clone()
            };
            let rep = apply_undo(&records);
            {
                let mut guard = ctx.shared.lock().unwrap();
                if let Some(entry) = guard.state.activity.iter_mut().find(|e| e.id == entry_id) {
                    entry.status = ActivityStatus::Undone;
                    guard.save_state();
                }
            }
            ctx.tray.refresh();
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
