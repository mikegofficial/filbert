//! Black-box end-to-end integration tests for `filbert-daemon`:
//! spawns the real daemon binary inside an isolated XDG sandbox, verifies `0o600` Unix socket
//! permissions, headless tray fallback when D-Bus is absent, live `inotify` root & descended
//! subfolder watching, `SetPaused`, `UndoEntry`, and clean `Shutdown`.

use filbert_core::config::{
    Action, CollisionPolicy, Condition, ConditionGroup, ConditionNode, ConditionTarget, Config,
    FolderWatch, MatchMode, Operator, Rule, RuleScope,
};
use filbert_core::ipc::{send_request, IpcRequest, IpcResponse};
use filbert_core::store::ActivityStatus;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::tempdir;

struct DaemonProcessGuard {
    child: Child,
}

impl Drop for DaemonProcessGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_until(timeout: Duration, mut predicate: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if predicate() {
            return true;
        }
        thread::sleep(Duration::from_millis(50));
    }
    predicate()
}

#[test]
fn daemon_ipc_live_inotify_subfolder_descent_pause_undo_and_shutdown() {
    let tmp = tempdir().expect("tempdir");
    let home_dir = tmp.path().join("home");
    let cfg_home = tmp.path().join("cfg");
    let data_home = tmp.path().join("data");
    let runtime_dir = tmp.path().join("rt");
    let watch_dir = home_dir.join("Downloads");
    let existing_sub = watch_dir.join("PreExistingSub");
    let sorted_dir = home_dir.join("Sorted");

    for d in [
        &home_dir,
        &cfg_home,
        &data_home,
        &runtime_dir,
        &watch_dir,
        &existing_sub,
        &sorted_dir,
    ] {
        fs::create_dir_all(d).expect("mkdir");
    }

    let fid = "folder-downloads".to_string();
    let folder = FolderWatch {
        id: fid.clone(),
        name: "Downloads".into(),
        path: watch_dir.clone(),
        enabled: true,
        rules: Vec::new(),
    };

    // Rule 1: Descend into subfolders up to depth 2
    let mut descend_rule = Rule::new("Descend Subfolders");
    descend_rule.enabled = true;
    descend_rule.max_subfolder_depth = 2;
    descend_rule.scope = RuleScope::Folders {
        folder_ids: vec![fid.clone()],
    };
    descend_rule.root_group = ConditionGroup::new(
        MatchMode::All,
        vec![ConditionNode::Leaf(Condition::new(
            ConditionTarget::Kind,
            Operator::Is,
            "folder",
        ))],
    );
    descend_rule.actions = vec![Action::DescendSubfolders];

    // Rule 2: Move .txt files into Sorted/
    let mut move_txt = Rule::new("Move Text Files");
    move_txt.enabled = true;
    move_txt.scope = RuleScope::Folders {
        folder_ids: vec![fid],
    };
    move_txt.root_group = ConditionGroup::new(
        MatchMode::All,
        vec![ConditionNode::Leaf(Condition::new(
            ConditionTarget::Extension,
            Operator::Is,
            "txt",
        ))],
    );
    move_txt.actions = vec![Action::Move {
        destination: sorted_dir.clone(),
        collision: CollisionPolicy::Rename,
    }];

    let mut cfg = Config {
        folders: vec![folder],
        automations: vec![descend_rule, move_txt],
        ..Default::default()
    };
    cfg.settings.debounce_ms = 150;
    cfg.settings.settle_delay_ms = 80;
    cfg.settings.sweep_interval_secs = 30;
    cfg.settings.notifications_enabled = false;
    cfg.settings.show_tray_icon = true; // Verify headless tray fallback when D-Bus is absent

    let filbert_cfg_dir = cfg_home.join("filbert");
    fs::create_dir_all(&filbert_cfg_dir).unwrap();
    fs::write(
        filbert_cfg_dir.join("config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    let socket_path: PathBuf = runtime_dir.join("filbert.sock");
    let daemon_bin = env!("CARGO_BIN_EXE_filbert-daemon");

    let child = Command::new(daemon_bin)
        .env("HOME", &home_dir)
        .env("XDG_CONFIG_HOME", &cfg_home)
        .env("XDG_DATA_HOME", &data_home)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .env(
            "DBUS_SESSION_BUS_ADDRESS",
            "unix:path=/nonexistent/filbert-headless-test",
        )
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn filbert-daemon");
    let mut guard = DaemonProcessGuard { child };

    // 1. Wait for IPC socket & assert strict 0o600 permissions.
    assert!(
        wait_until(Duration::from_secs(5), || {
            socket_path.exists()
                && matches!(
                    send_request(&socket_path, &IpcRequest::Ping),
                    Ok(IpcResponse::Pong)
                )
        }),
        "filbert-daemon did not start listening on {}",
        socket_path.display()
    );
    let sock_mode = fs::metadata(&socket_path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        sock_mode, 0o600,
        "IPC socket must enforce 0o600 mode, got {sock_mode:o}"
    );

    match send_request(&socket_path, &IpcRequest::GetStatus).expect("GetStatus") {
        IpcResponse::Status(st) => {
            assert!(st.running);
            assert!(!st.paused);
            assert_eq!(st.watched_folders, 1);
            assert_eq!(st.active_rules, 2);
        }
        other => panic!("expected Status response, got {other:?}"),
    }

    // 2. Live inotify drop in root watched folder -> automatically moved to Sorted/
    let root_src = watch_dir.join("root_note.txt");
    fs::write(&root_src, b"root payload").unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || {
            sorted_dir.join("root_note.txt").is_file() && !root_src.exists()
        }),
        "root_note.txt was not moved automatically by live inotify watcher"
    );

    // 3. Live inotify drop inside a descended subfolder -> automatically moved to Sorted/
    let nested_src = existing_sub.join("nested_note.txt");
    fs::write(&nested_src, b"nested payload").unwrap();
    assert!(
        wait_until(Duration::from_secs(5), || {
            sorted_dir.join("nested_note.txt").is_file() && !nested_src.exists()
        }),
        "nested_note.txt inside PreExistingSub was not moved by recursive subfolder watch"
    );

    // 4. Pause watching via IPC so we can verify pause semantics and test Undo deterministically.
    match send_request(&socket_path, &IpcRequest::SetPaused { paused: true }).unwrap() {
        IpcResponse::Status(st) => assert!(st.paused),
        other => panic!("expected paused Status, got {other:?}"),
    }

    let paused_file = watch_dir.join("stay_put.txt");
    fs::write(&paused_file, b"must remain untouched while paused").unwrap();
    thread::sleep(Duration::from_millis(450));
    assert!(
        paused_file.is_file() && !sorted_dir.join("stay_put.txt").exists(),
        "paused daemon must not move newly dropped files"
    );

    // 5. Inspect Activity over IPC (verify zero DescendSubfolders spam) and Undo nested move.
    let entries = match send_request(&socket_path, &IpcRequest::GetActivity { limit: 10 }).unwrap()
    {
        IpcResponse::Activity { items } => items,
        other => panic!("expected Activity, got {other:?}"),
    };
    assert_eq!(
        entries.len(),
        2,
        "expected exactly 2 file-move activity entries (no DescendSubfolders spam), got {entries:?}"
    );
    let nested_entry = entries
        .iter()
        .find(|e| e.file_path.ends_with(Path::new("PreExistingSub/nested_note.txt")))
        .expect("nested_note.txt activity entry");
    assert_eq!(nested_entry.status, ActivityStatus::Success);

    match send_request(
        &socket_path,
        &IpcRequest::UndoEntry {
            entry_id: nested_entry.id.clone(),
        },
    )
    .unwrap()
    {
        IpcResponse::Undo(rep) => {
            assert_eq!(rep.reverted.len(), 1);
            assert!(rep.warnings.is_empty());
        }
        other => panic!("expected Undo response, got {other:?}"),
    }
    assert_eq!(fs::read(&nested_src).unwrap(), b"nested payload");
    assert!(!sorted_dir.join("nested_note.txt").exists());

    // 6. Clean IPC Shutdown unlinks socket and exits 0.
    let _ = send_request(&socket_path, &IpcRequest::Shutdown);
    assert!(
        wait_until(Duration::from_secs(5), || {
            guard.child.try_wait().ok().flatten().is_some()
        }),
        "filbert-daemon did not exit promptly after Shutdown IPC"
    );
    let status = guard.child.wait().unwrap();
    assert!(status.success(), "daemon exited with non-zero: {status}");
    assert!(
        !socket_path.exists(),
        "daemon must remove filbert.sock on clean shutdown"
    );
}
