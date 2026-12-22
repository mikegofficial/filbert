use crate::config::AppSweepConfig;
use crate::store::{AppSweepSnapshot, RemovedAppRecord};
use crate::trash::{dir_or_file_size, move_to_trash, TrashPaths};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSweepFinding {
    pub app_id: String,
    pub source: String, // "Flatpak", "RPM", "AppImage", "XDG"
    pub reason: String,
    pub paths: Vec<AppSweepLeftover>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSweepLeftover {
    pub path: PathBuf,
    pub label: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSweepScanResult {
    pub findings: Vec<AppSweepFinding>,
    pub total_bytes: u64,
    pub newly_removed_apps: Vec<RemovedAppRecord>,
    pub updated_snapshot: AppSweepSnapshot,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSweepCleanReport {
    pub moved_to_trash: Vec<PathBuf>,
    pub reclaimed_bytes: u64,
    pub errors: Vec<String>,
}

/// Well-known system/desktop directories inside ~/.config, ~/.cache, ~/.local/share
/// that should never be flagged as orphaned app leftovers.
const PROTECTED_NAMES: &[&str] = &[
    "autostart",
    "dconf",
    "fontconfig",
    "glib-2.0",
    "gnome-session",
    "gnome-shell",
    "gtk-3.0",
    "gtk-4.0",
    "ibus",
    "nautilus",
    "pipewire",
    "pulse",
    "systemd",
    "user-dirs.dirs",
    "user-dirs.locale",
    "applications",
    "icons",
    "themes",
    "Trash",
    "filbert",
    "gnifski",
    "wayland",
    "wireplumber",
    "keyrings",
    "flatpak",
    "gvfs-metadata",
    "mime",
];

/// Scan installed Flatpaks, RPMs, and AppImages, diff against `previous` snapshot,
/// and discover orphaned app data folders safely (never deletes anything automatically).
pub fn scan_app_leftovers(
    cfg: &AppSweepConfig,
    previous: &AppSweepSnapshot,
) -> AppSweepScanResult {
    let home = dirs::home_dir().unwrap_or_default();
    let current_flatpaks = if cfg.scan_flatpak {
        list_installed_flatpaks()
    } else {
        BTreeSet::new()
    };
    let current_rpms = if cfg.scan_rpm {
        list_installed_rpms()
    } else {
        BTreeSet::new()
    };
    let current_appimages = if cfg.scan_appimage {
        list_appimages(&cfg.appimage_dirs)
    } else {
        BTreeSet::new()
    };

    let mut newly_removed = Vec::new();
    let mut all_removed = previous.detected_removed.clone();

    if previous.captured_at.is_some() {
        if cfg.scan_flatpak {
            for id in previous.flatpak_apps.difference(&current_flatpaks) {
                if !cfg.ignored_ids.contains(id) {
                    let rec = RemovedAppRecord {
                        id: id.clone(),
                        source: "Flatpak".into(),
                        removed_at: Timestamp::now(),
                    };
                    newly_removed.push(rec.clone());
                    all_removed.push(rec);
                }
            }
        }
        if cfg.scan_rpm {
            for pkg in previous.rpm_packages.difference(&current_rpms) {
                if !cfg.ignored_ids.contains(pkg) {
                    let rec = RemovedAppRecord {
                        id: pkg.clone(),
                        source: "RPM".into(),
                        removed_at: Timestamp::now(),
                    };
                    newly_removed.push(rec.clone());
                    all_removed.push(rec);
                }
            }
        }
        if cfg.scan_appimage {
            for name in previous.appimage_names.difference(&current_appimages) {
                if !cfg.ignored_ids.contains(name) {
                    let rec = RemovedAppRecord {
                        id: name.clone(),
                        source: "AppImage".into(),
                        removed_at: Timestamp::now(),
                    };
                    newly_removed.push(rec.clone());
                    all_removed.push(rec);
                }
            }
        }
    }

    // Build findings from:
    // 1. Orphaned Flatpak data directories in ~/.var/app/<app-id> not in `current_flatpaks`
    let mut findings = Vec::new();
    if cfg.scan_flatpak {
        findings.extend(find_orphaned_flatpak_dirs(
            &home.join(".var/app"),
            &current_flatpaks,
            &cfg.ignored_ids,
        ));
    }

    // 2. Leftover XDG directories for apps explicitly detected as removed since baseline.
    for rec in &all_removed {
        if cfg.ignored_ids.contains(&rec.id) {
            continue;
        }
        // Avoid duplicating Flatpak entries already caught by ~/.var/app scan.
        if findings
            .iter()
            .any(|f| f.app_id.eq_ignore_ascii_case(&rec.id))
        {
            continue;
        }
        let leftovers = find_matching_xdg_dirs(&home, &rec.id);
        if !leftovers.is_empty() {
            let total_bytes: u64 = leftovers.iter().map(|l| l.size_bytes).sum();
            findings.push(AppSweepFinding {
                app_id: rec.id.clone(),
                source: rec.source.clone(),
                reason: format!(
                    "{} app removed {}",
                    rec.source,
                    rec.removed_at.strftime("%Y-%m-%d")
                ),
                paths: leftovers,
                total_bytes,
            });
        }
    }

    // 3. Stale ~/.local/share/applications/*.desktop files pointing at deleted AppImages/binaries.
    if cfg.scan_appimage {
        findings.extend(find_broken_desktop_entries(
            &home.join(".local/share/applications"),
            &cfg.ignored_ids,
        ));
    }

    // Optional: keep snapshot fresh so future removals are detected immediately.
    let updated_snapshot = AppSweepSnapshot {
        captured_at: Some(Timestamp::now()),
        flatpak_apps: if cfg.scan_flatpak && !current_flatpaks.is_empty() {
            current_flatpaks
        } else {
            previous.flatpak_apps.clone()
        },
        rpm_packages: if cfg.scan_rpm && !current_rpms.is_empty() {
            current_rpms
        } else {
            previous.rpm_packages.clone()
        },
        appimage_names: current_appimages,
        detected_removed: all_removed,
    };

    findings.sort_by(|a, b| b.total_bytes.cmp(&a.total_bytes));
    let total_bytes = findings.iter().map(|f| f.total_bytes).sum();

    AppSweepScanResult {
        findings,
        total_bytes,
        newly_removed_apps: newly_removed,
        updated_snapshot,
    }
}

/// Safely move selected leftover paths to XDG Trash (so App Sweep is always reversible!).
pub fn trash_leftovers(paths: &[PathBuf], trash: &TrashPaths) -> AppSweepCleanReport {
    let mut moved_to_trash = Vec::new();
    let mut reclaimed_bytes = 0u64;
    let mut errors = Vec::new();

    for path in paths {
        if !path.exists() {
            continue;
        }
        let sz = dir_or_file_size(path);
        match move_to_trash(path, trash) {
            Ok(_) => {
                reclaimed_bytes = reclaimed_bytes.saturating_add(sz);
                moved_to_trash.push(path.clone());
            }
            Err(e) => errors.push(format!("Failed to trash {}: {e}", path.display())),
        }
    }

    AppSweepCleanReport {
        moved_to_trash,
        reclaimed_bytes,
        errors,
    }
}

fn find_orphaned_flatpak_dirs(
    var_app: &Path,
    installed: &BTreeSet<String>,
    ignored: &[String],
) -> Vec<AppSweepFinding> {
    if !var_app.is_dir() {
        return Vec::new();
    }
    // Safety guard: if `flatpak` CLI wasn't found / returned empty, skip to avoid false positives.
    if installed.is_empty() && !command_exists("flatpak") {
        return Vec::new();
    }
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(var_app) else {
        return out;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(app_id) = p.file_name().map(|n| n.to_string_lossy().to_string()) else {
            continue;
        };
        if ignored.contains(&app_id) || installed.contains(&app_id) {
            continue;
        }
        let sz = dir_or_file_size(&p);
        out.push(AppSweepFinding {
            app_id: app_id.clone(),
            source: "Flatpak".into(),
            reason: "Orphaned Flatpak sandbox data (app not installed)".into(),
            paths: vec![AppSweepLeftover {
                path: p,
                label: "Flatpak app data (~/.var/app)".into(),
                size_bytes: sz,
            }],
            total_bytes: sz,
        });
    }
    out
}

fn find_matching_xdg_dirs(home: &Path, app_id: &str) -> Vec<AppSweepLeftover> {
    let mut needles = vec![app_id.to_lowercase()];
    if let Some(last) = app_id.rsplit('.').next() {
        if last.len() >= 3 {
            needles.push(last.to_lowercase());
        }
    }
    let roots = [
        (home.join(".config"), "Config (~/.config)"),
        (home.join(".cache"), "Cache (~/.cache)"),
        (home.join(".local/share"), "Data (~/.local/share)"),
        (home.join(".local/state"), "State (~/.local/state)"),
    ];
    let mut out = Vec::new();
    for (root, label) in roots {
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let p = entry.path();
            let Some(name) = p.file_name().map(|n| n.to_string_lossy().to_string()) else {
                continue;
            };
            if PROTECTED_NAMES
                .iter()
                .any(|prot| prot.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            let lower = name.to_lowercase();
            if needles.iter().any(|n| lower == *n) {
                let sz = dir_or_file_size(&p);
                out.push(AppSweepLeftover {
                    path: p,
                    label: label.into(),
                    size_bytes: sz,
                });
            }
        }
    }
    out
}

fn find_broken_desktop_entries(apps_dir: &Path, ignored: &[String]) -> Vec<AppSweepFinding> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(apps_dir) else {
        return out;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let mut exec_bin = None;
        let mut display_name = None;
        for line in raw.lines() {
            if let Some(v) = line.strip_prefix("Exec=") {
                if exec_bin.is_none() {
                    let first = v
                        .trim()
                        .trim_start_matches('"')
                        .split(|c: char| c.is_whitespace() || c == '"')
                        .next()
                        .unwrap_or("");
                    if !first.is_empty() {
                        exec_bin = Some(first.to_string());
                    }
                }
            } else if let Some(v) = line.strip_prefix("Name=") {
                if display_name.is_none() {
                    display_name = Some(v.trim().to_string());
                }
            }
        }
        if let Some(bin) = exec_bin {
            // Only flag absolute paths (such as ~/Applications/Foo.AppImage) that no longer exist.
            if bin.starts_with('/') && !Path::new(&bin).exists() {
                let id = display_name.unwrap_or_else(|| {
                    p.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_string()
                });
                if ignored.contains(&id) {
                    continue;
                }
                let sz = dir_or_file_size(&p);
                out.push(AppSweepFinding {
                    app_id: id,
                    source: "Launcher".into(),
                    reason: format!("Broken desktop entry (missing {bin})"),
                    paths: vec![AppSweepLeftover {
                        path: p,
                        label: "Orphaned .desktop shortcut".into(),
                        size_bytes: sz,
                    }],
                    total_bytes: sz,
                });
            }
        }
    }
    out
}

fn list_installed_flatpaks() -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Ok(out) = Command::new("flatpak")
        .args(["list", "--app", "--columns=application"])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let id = line.trim();
                if !id.is_empty() {
                    set.insert(id.to_string());
                }
            }
        }
    }
    set
}

fn list_installed_rpms() -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    if let Ok(out) = Command::new("rpm")
        .args(["-qa", "--qf", "%{NAME}\n"])
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let name = line.trim();
                if !name.is_empty() {
                    set.insert(name.to_string());
                }
            }
        }
    }
    set
}

fn list_appimages(dirs: &[PathBuf]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("appimage"))
                .unwrap_or(false)
            {
                if let Some(stem) = p.file_stem() {
                    let s = stem.to_string_lossy().to_string();
                    // Strip trailing version-ish suffix heuristically (e.g. Obsidian-1.7.4 -> Obsidian)
                    let base = s.split(['-', '_']).next().unwrap_or(&s).to_string();
                    if base.len() >= 2 {
                        set.insert(base);
                    }
                }
            }
        }
    }
    set
}

fn command_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn detects_orphaned_flatpak_and_broken_desktop() {
        let tmp = tempdir().unwrap();
        let var_app = tmp.path().join(".var/app");
        fs::create_dir_all(var_app.join("org.example.Removed")).unwrap();
        fs::write(var_app.join("org.example.Removed/data.bin"), vec![0u8; 1024]).unwrap();
        fs::create_dir_all(var_app.join("org.example.Kept")).unwrap();

        let mut installed = BTreeSet::new();
        installed.insert("org.example.Kept".into());
        let orphans = find_orphaned_flatpak_dirs(&var_app, &installed, &[]);
        assert_eq!(orphans.len(), 1);
        assert_eq!(orphans[0].app_id, "org.example.Removed");
        assert_eq!(orphans[0].total_bytes, 1024);

        let apps_dir = tmp.path().join("applications");
        fs::create_dir_all(&apps_dir).unwrap();
        fs::write(
            apps_dir.join("dead.desktop"),
            "[Desktop Entry]\nName=DeadApp\nExec=/nonexistent/DeadApp.AppImage %U\n",
        )
        .unwrap();
        let broken = find_broken_desktop_entries(&apps_dir, &[]);
        assert_eq!(broken.len(), 1);
        assert_eq!(broken[0].app_id, "DeadApp");
    }
}
