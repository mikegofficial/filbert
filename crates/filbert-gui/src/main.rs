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
    if args.len() > 1 {
        if args[1] == "--example" {
            if let Some(p) = args.get(2) {
                initial_example = Some(PathBuf::from(p));
            }
        } else if handle_cli(&args[1..]) {
            return;
        }
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id(APP_ID)
            .with_title("Filbert")
            .with_icon(icons::filbert_window_icon())
            .with_decorations(false)
            .with_inner_size([1240.0, 760.0])
            .with_min_inner_size([920.0, 580.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "Filbert",
        options,
        Box::new(move |cc| Ok(Box::new(app::FilbertApp::new(cc, initial_example)))),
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
        "--help" | "-h" => {
            println!(
                "Filbert — Automated file organizer for Linux\n\n\
                Usage:\n  \
                  filbert                 Launch the native desktop UI\n  \
                  filbert --example FILE  Open Filbert with an example file fingerprinted into a draft\n  \
                  filbert --status        Show background daemon status\n  \
                  filbert --pause         Pause background rule execution\n  \
                  filbert --resume        Resume background rule execution\n  \
                  filbert --run-now       Trigger immediate pass on all watched folders\n  \
                  filbert --preview DIR   Dry-run rules against a watched folder path\n  \
                  filbert --stop          Stop the background daemon\n  \
                  filbert --version       Show version"
            );
            true
        }
        "--status" => {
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
                        "Preview for {} ({}): {} would match, {} globally ignored",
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
