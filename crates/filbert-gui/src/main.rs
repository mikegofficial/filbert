pub use filbert_ai_worker::ai_client;
pub use filbert_ai_worker::secrets;

mod app;
mod icons;
mod inspector;
mod state;
mod theme;
mod views;
mod widgets;

use filbert_core::ipc::{send_request, IpcRequest, IpcResponse};
use filbert_core::StorePaths;
use std::path::PathBuf;

pub const APP_ID: &str = "io.github.mikegofficial.Filbert";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut initial_example: Option<PathBuf> = None;
    let mut initial_view: Option<String> = None;
    if args.len() > 1 {
        match args[1].as_str() {
            "--example" => {
                if let Some(p) = args.get(2) {
                    initial_example = Some(PathBuf::from(p));
                }
            }
            "--view" => {
                if let Some(v) = args.get(2) {
                    initial_view = Some(v.clone());
                }
            }
            _ => {
                if handle_cli(&args[1..]) {
                    return;
                }
            }
        }
    }

    let paths_boot = StorePaths::default_xdg();
    let use_native_decorations = if paths_boot.config_file.exists() {
        paths_boot.load_config().settings.use_native_decorations
    } else {
        false
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_title("Filbert")
            .with_icon(icons::filbert_window_icon())
            .with_decorations(use_native_decorations)
            .with_inner_size([1240.0, 760.0])
            .with_min_inner_size([920.0, 580.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "Filbert",
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::FilbertApp::new(
                cc,
                initial_example,
                initial_view,
            )))
        }),
    ) {
        eprintln!("filbert: failed to launch GUI: {err}");
        std::process::exit(1);
    }
}

fn handle_cli(args: &[String]) -> bool {
    let paths = StorePaths::default_xdg();
    match args[0].as_str() {
        "--version" | "-V" => {
            println!("filbert {}", env!("CARGO_PKG_VERSION"));
            true
        }
        "--help" | "-h" | "help" => {
            println!(
                "Filbert — Automated file organizer for Linux\n\n\
                Usage:\n  \
                  filbert                         Launch the native desktop UI\n  \
                  filbert --view <PAGE>           Open directly to automations | activity | cleanup | preferences\n  \
                  filbert list                    List watched folders and automations\n  \
                  filbert check                   Validate config, folders, and .filbertignore files\n  \
                  filbert run [--dry-run|--apply] Preview (default) or apply rules once\n  \
                  filbert run --folder <NAME>     Limit run/dry-run to a single watched folder\n  \
                  filbert status                  Show background daemon status\n  \
                  filbert --example FILE          Open Filbert with an example file fingerprinted into a draft\n  \
                  filbert --pause | --resume      Pause or resume background rule execution\n  \
                  filbert --stop                  Stop the background daemon\n  \
                  filbert --version               Show version"
            );
            true
        }
        "status" | "--status" => {
            match send_request(&paths.socket_path, &IpcRequest::GetStatus) {
                Ok(IpcResponse::Status(s)) => {
                    println!(
                        "Filbert daemon: {} (pid {}, {} folders, {} active rules, uptime {}s, {} actions)",
                        if s.paused { "paused" } else { "running" },
                        s.pid,
                        s.watched_folders,
                        s.active_rules,
                        s.uptime_secs,
                        s.total_actions_session
                    );
                }
                _ => {
                    println!("Filbert daemon: offline");
                    std::process::exit(1);
                }
            }
            true
        }
        "list" => {
            let ctrl = state::AppController::new();
            println!("Watched folders ({}):", ctrl.config.folders.len());
            for f in &ctrl.config.folders {
                let st = if f.enabled { "enabled" } else { "paused" };
                let ignore_tag = if f
                    .path
                    .join(filbert_core::engine::FILBERTIGNORE_FILENAME)
                    .is_file()
                {
                    " [.filbertignore]"
                } else {
                    ""
                };
                println!("  [{st}] {} — {}{ignore_tag}", f.name, f.path.display());
            }
            println!("\nAutomations ({}):", ctrl.config.automations.len());
            for r in &ctrl.config.automations {
                let st = if r.enabled { "ON " } else { "OFF" };
                let summary = inspector::rule_one_line_summary(r, &ctrl.config.folders);
                println!("  [{st}] {} — {summary}", r.name);
            }
            true
        }
        "check" => {
            let ctrl = state::AppController::new();
            let mut warnings = 0usize;
            let mut errors = 0usize;
            println!("Checking config: {}", ctrl.paths.config_file.display());

            if ctrl.config.folders.is_empty() {
                println!("  [WARN] No watched folders configured.");
                warnings += 1;
            }
            for f in &ctrl.config.folders {
                if !f.path.is_dir() {
                    println!(
                        "  [ERR]  Folder '{}' does not exist: {}",
                        f.name,
                        f.path.display()
                    );
                    errors += 1;
                } else {
                    let ig = filbert_core::engine::load_filbertignore(&f.path);
                    if !ig.is_empty() {
                        println!(
                            "  [OK]   Folder '{}' ({}) — {} .filbertignore pattern(s)",
                            f.name,
                            f.path.display(),
                            ig.len()
                        );
                    } else {
                        println!("  [OK]   Folder '{}' ({})", f.name, f.path.display());
                    }
                }
            }
            for r in &ctrl.config.automations {
                if r.name.trim().is_empty() {
                    println!("  [ERR]  Automation '{}' has an empty name.", r.id);
                    errors += 1;
                }
                if r.actions.is_empty() {
                    println!("  [WARN] Automation '{}' has no actions.", r.name);
                    warnings += 1;
                }
                if ctrl.config.folders_for_rule(r).is_empty() {
                    println!(
                        "  [WARN] Automation '{}' targets no existing watched folders.",
                        r.name
                    );
                    warnings += 1;
                }
            }

            if errors > 0 {
                println!("\nCheck failed: {errors} error(s), {warnings} warning(s).");
                std::process::exit(1);
            } else {
                println!(
                    "\nConfig OK: {} folder(s), {} automation(s), {warnings} warning(s).",
                    ctrl.config.folders.len(),
                    ctrl.config.automations.len()
                );
            }
            true
        }
        "run" => {
            let mut apply = false;
            let mut folder_filter: Option<String> = None;
            let mut i = 1usize;
            while i < args.len() {
                match args[i].as_str() {
                    "--apply" => apply = true,
                    "--dry-run" => apply = false,
                    "--folder" => {
                        if let Some(val) = args.get(i + 1) {
                            folder_filter = Some(val.clone());
                            i += 1;
                        } else {
                            eprintln!("filbert run: --folder requires a folder name or id");
                            std::process::exit(1);
                        }
                    }
                    other => {
                        eprintln!("filbert run: unknown option '{other}'");
                        std::process::exit(1);
                    }
                }
                i += 1;
            }

            let mut ctrl = state::AppController::new();
            let target_id = if let Some(ref wanted) = folder_filter {
                match ctrl.config.folders.iter().find(|f| {
                    f.id == *wanted
                        || f.name.eq_ignore_ascii_case(wanted)
                        || f.path.to_string_lossy() == *wanted
                }) {
                    Some(f) => Some(f.id.clone()),
                    None => {
                        eprintln!("No watched folder matching '{wanted}'.");
                        std::process::exit(1);
                    }
                }
            } else {
                None
            };

            if apply {
                let reps = ctrl.run_now(target_id.as_deref());
                for r in reps {
                    println!(
                        "{}: scanned={} matched={} acted={} errors={}",
                        r.folder_name, r.scanned_files, r.matched_files, r.actions_executed, r.errors
                    );
                }
            } else {
                println!("Dry run (pass --apply to execute):");
                let ids: Vec<String> = match target_id {
                    Some(id) => vec![id],
                    None => ctrl.config.folders.iter().map(|f| f.id.clone()).collect(),
                };
                let mut total_matches = 0usize;
                for id in ids {
                    if let Some(prev) = ctrl.preview_folder(&id) {
                        println!(
                            "  {} ({}): {} would match, {} ignored",
                            prev.folder_name,
                            prev.folder_path.display(),
                            prev.matched_count,
                            prev.skipped_ignored_count
                        );
                        total_matches += prev.matched_count;
                        for f in prev.files {
                            if let Some(r) = f.matched_rule_name {
                                let tag = if f.ignored { "IGNORE" } else { "MATCH" };
                                println!("    [{tag}] {} -> {r}", f.file_name);
                            }
                        }
                    }
                }
                if total_matches == 0 {
                    println!("  No files would match right now.");
                }
            }
            true
        }
        "--pause" => {
            let _ = send_request(&paths.socket_path, &IpcRequest::SetPaused { paused: true });
            println!("Filbert paused.");
            true
        }
        "--resume" => {
            let _ = send_request(&paths.socket_path, &IpcRequest::SetPaused { paused: false });
            println!("Filbert resumed.");
            true
        }
        "--run-now" => {
            let mut ctrl = state::AppController::new();
            let reps = ctrl.run_now(None);
            for r in reps {
                println!(
                    "{}: scanned={} matched={} acted={} errors={}",
                    r.folder_name, r.scanned_files, r.matched_files, r.actions_executed, r.errors
                );
            }
            true
        }
        "--preview" => {
            let mut ctrl = state::AppController::new();
            let target = args.get(1).map(PathBuf::from);
            let folder_id = ctrl
                .config
                .folders
                .iter()
                .find(|f| target.as_ref().map(|t| &f.path == t).unwrap_or(true))
                .map(|f| f.id.clone());
            if let Some(id) = folder_id {
                if let Some(prev) = ctrl.preview_folder(&id) {
                    println!(
                        "Preview for {} ({}): {} would match, {} ignored",
                        prev.folder_name,
                        prev.folder_path.display(),
                        prev.matched_count,
                        prev.skipped_ignored_count
                    );
                    for f in prev.files {
                        if let Some(r) = f.matched_rule_name {
                            let tag = if f.ignored { "IGNORE" } else { "MATCH" };
                            println!("  [{tag}] {} -> {r}", f.file_name);
                        }
                    }
                }
            } else {
                eprintln!("No matching watched folder found.");
                std::process::exit(1);
            }
            true
        }
        "--stop" => {
            let _ = send_request(&paths.socket_path, &IpcRequest::Shutdown);
            println!("Sent shutdown signal to Filbert daemon.");
            true
        }
        _ => false,
    }
}
