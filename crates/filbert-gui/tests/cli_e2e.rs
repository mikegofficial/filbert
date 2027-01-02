//! Black-box CLI integration tests for the `filbert` binary (`list`, `check`, `run --dry-run`,
//! `run --apply`, and `.filbertignore` enforcement) inside an isolated XDG sandbox.

use filbert_core::config::{
    Action, CollisionPolicy, Condition, ConditionGroup, ConditionNode, ConditionTarget, Config,
    FolderWatch, MatchMode, Operator, Rule, RuleScope,
};
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn run_filbert_cli(sandbox: &Path, args: &[&str]) -> std::process::Output {
    let bin = env!("CARGO_BIN_EXE_filbert");
    Command::new(bin)
        .args(args)
        .env("HOME", sandbox.join("home"))
        .env("XDG_CONFIG_HOME", sandbox.join("cfg"))
        .env("XDG_DATA_HOME", sandbox.join("data"))
        .env("XDG_RUNTIME_DIR", sandbox.join("rt"))
        .env("FILBERT_NO_AUTOSTART_DAEMON", "1")
        .output()
        .expect("run filbert CLI")
}

#[test]
fn cli_list_check_dry_run_and_apply_honor_filbertignore() {
    let tmp = tempdir().unwrap();
    let base = tmp.path();
    let watch_dir = base.join("home/Downloads");
    let archive_dir = base.join("home/Archives");
    let cfg_dir = base.join("cfg/filbert");
    fs::create_dir_all(&watch_dir).unwrap();
    fs::create_dir_all(&archive_dir).unwrap();
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::create_dir_all(base.join("data")).unwrap();
    fs::create_dir_all(base.join("rt")).unwrap();

    fs::write(watch_dir.join(".filbertignore"), "keep-*.zip # keep pinned archives\n").unwrap();
    fs::write(watch_dir.join("keep-sdk.zip"), b"pinned").unwrap();
    fs::write(watch_dir.join("bundle.zip"), b"movable").unwrap();

    let fid = "dl-1".to_string();
    let folder = FolderWatch {
        id: fid.clone(),
        name: "Downloads".into(),
        path: watch_dir.clone(),
        enabled: true,
        rules: Vec::new(),
    };

    let mut rule = Rule::new("Move ZIPs");
    rule.enabled = true;
    rule.scope = RuleScope::Folders {
        folder_ids: vec![fid],
    };
    rule.root_group = ConditionGroup::new(
        MatchMode::All,
        vec![ConditionNode::Leaf(Condition::new(
            ConditionTarget::Extension,
            Operator::Is,
            "zip",
        ))],
    );
    rule.actions = vec![Action::Move {
        destination: archive_dir.clone(),
        collision: CollisionPolicy::Rename,
    }];

    let mut cfg = Config {
        folders: vec![folder],
        automations: vec![rule],
        ..Default::default()
    };
    fs::write(
        cfg_dir.join("config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    // 1. `filbert check` succeeds and reports the `.filbertignore` pattern
    let check_out = run_filbert_cli(base, &["check"]);
    assert!(
        check_out.status.success(),
        "filbert check failed: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let check_stdout = String::from_utf8_lossy(&check_out.stdout);
    assert!(check_stdout.contains("1 .filbertignore pattern(s)"));
    assert!(check_stdout.contains("Config OK"));

    // 2. `filbert list` displays the `[.filbertignore]` badge and automation summary
    let list_out = run_filbert_cli(base, &["list"]);
    assert!(list_out.status.success());
    let list_stdout = String::from_utf8_lossy(&list_out.stdout);
    assert!(list_stdout.contains("[.filbertignore]"));
    assert!(list_stdout.contains("Move ZIPs"));

    // 3. `filbert run --dry-run` previews 1 match and 1 ignored without touching disk
    let dry_out = run_filbert_cli(base, &["run", "--dry-run"]);
    assert!(dry_out.status.success());
    let dry_stdout = String::from_utf8_lossy(&dry_out.stdout);
    assert!(dry_stdout.contains("1 would match"));
    assert!(watch_dir.join("bundle.zip").exists());
    assert!(!archive_dir.join("bundle.zip").exists());

    // 4. `filbert run --apply` moves bundle.zip while protecting keep-sdk.zip
    let apply_out = run_filbert_cli(base, &["run", "--apply"]);
    assert!(apply_out.status.success());
    assert!(archive_dir.join("bundle.zip").exists());
    assert!(
        watch_dir.join("keep-sdk.zip").exists(),
        ".filbertignore must protect keep-sdk.zip during filbert run --apply"
    );

    // 5. Pointing a watched folder at a missing directory causes `filbert check` to exit non-zero
    cfg.folders[0].path = base.join("home/DoesNotExist");
    fs::write(
        cfg_dir.join("config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();
    let bad_check = run_filbert_cli(base, &["check"]);
    assert!(
        !bad_check.status.success(),
        "filbert check must exit non-zero when a watched folder path is missing"
    );
}
