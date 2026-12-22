use crate::config::TrashConfig;
use crate::undo::move_path_any_fs;
use jiff::civil::DateTime as CivilDateTime;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct TrashPaths {
    pub root: PathBuf,
    pub files: PathBuf,
    pub info: PathBuf,
}

impl TrashPaths {
    pub fn default_xdg() -> Self {
        let root = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from(".local/share"))
            .join("Trash");
        Self::from_root(root)
    }

    pub fn from_root(root: PathBuf) -> Self {
        Self {
            files: root.join("files"),
            info: root.join("info"),
            root,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.files)?;
        fs::create_dir_all(&self.info)?;
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashItem {
    pub name: String,
    pub original_path: PathBuf,
    pub file_path: PathBuf,
    pub info_path: PathBuf,
    pub deleted_at: Option<Timestamp>,
    pub size_bytes: u64,
    pub is_dir: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashStats {
    pub item_count: usize,
    pub total_bytes: u64,
    pub oldest_deleted_at: Option<Timestamp>,
    pub items: Vec<TrashItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashReport {
    pub dry_run: bool,
    pub purged_count: usize,
    pub reclaimed_bytes: u64,
    pub purged_items: Vec<TrashItem>,
    pub errors: Vec<String>,
}

/// Move a file or directory to Freedesktop XDG Trash, returning `(trash_file, trash_info)`.
pub fn move_to_trash(src: &Path, trash: &TrashPaths) -> std::io::Result<(PathBuf, PathBuf)> {
    trash.ensure_dirs()?;
    let base_name = src
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "item".into());

    let mut candidate = base_name.clone();
    let mut counter = 2usize;
    while trash.files.join(&candidate).exists()
        || trash.info.join(format!("{candidate}.trashinfo")).exists()
    {
        candidate = if let Some((stem, ext)) = base_name.rsplit_once('.') {
            format!("{stem}.{counter}.{ext}")
        } else {
            format!("{base_name}.{counter}")
        };
        counter += 1;
    }

    let trash_file = trash.files.join(&candidate);
    let trash_info = trash.info.join(format!("{candidate}.trashinfo"));

    let abs = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    let encoded_path = percent_encode_path(&abs);
    let timestamp = Timestamp::now()
        .to_zoned_datetime(TimeZone::system())
        .strftime("%Y-%m-%dT%H:%M:%S")
        .to_string();
    let info_body = format!(
        "[Trash Info]\nPath={encoded_path}\nDeletionDate={timestamp}\n"
    );

    // Write .trashinfo before moving so the item is always valid per the Freedesktop Trash spec.
    fs::write(&trash_info, info_body)?;
    if let Err(e) = move_path_any_fs(src, &trash_file) {
        let _ = fs::remove_file(&trash_info);
        return Err(e);
    }

    Ok((trash_file, trash_info))
}

/// Inspect the XDG Trash directory and return stats sorted oldest-first.
pub fn scan_trash(trash: &TrashPaths) -> TrashStats {
    let mut items = Vec::new();
    let mut total_bytes = 0u64;
    let mut oldest: Option<Timestamp> = None;

    if let Ok(entries) = fs::read_dir(&trash.info) {
        for entry in entries.filter_map(|e| e.ok()) {
            let info_path = entry.path();
            if info_path.extension().and_then(|e| e.to_str()) != Some("trashinfo") {
                continue;
            }
            let Some(item_name) = info_path
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
            else {
                continue;
            };
            let file_path = trash.files.join(&item_name);
            let Ok(raw) = fs::read_to_string(&info_path) else {
                continue;
            };
            let (original_path, deleted_at) = parse_trashinfo(&raw);
            let is_dir = file_path.is_dir();
            let size_bytes = if file_path.exists() {
                dir_or_file_size(&file_path)
            } else {
                0
            };

            total_bytes = total_bytes.saturating_add(size_bytes);
            if let Some(dt) = deleted_at {
                oldest = match oldest {
                    Some(prev) if prev <= dt => Some(prev),
                    _ => Some(dt),
                };
            }

            items.push(TrashItem {
                name: item_name,
                original_path,
                file_path,
                info_path,
                deleted_at,
                size_bytes,
                is_dir,
                reason: None,
            });
        }
    }

    // Oldest-first ordering for deterministic size eviction.
    items.sort_by_key(|it| it.deleted_at.unwrap_or(Timestamp::MAX));

    TrashStats {
        item_count: items.len(),
        total_bytes,
        oldest_deleted_at: oldest,
        items,
    }
}

/// Evaluate Trash cleanup policy (max age and/or max size) and optionally purge matched items.
pub fn sweep_trash(trash: &TrashPaths, cfg: &TrashConfig, dry_run: bool) -> TrashReport {
    let stats = scan_trash(trash);
    let now = Timestamp::now();
    let mut to_purge = Vec::new();
    let mut remaining_bytes = stats.total_bytes;

    // Pass 1: age-based eviction.
    let mut remaining_items = Vec::new();
    for mut item in stats.items {
        let too_old = if cfg.max_age_enabled {
            item.deleted_at
                .map(|dt| now.duration_since(dt).as_secs() >= (cfg.max_age_days as i64) * 86_400)
                .unwrap_or(false)
        } else {
            false
        };
        if too_old {
            item.reason = Some(format!("Older than {} days", cfg.max_age_days));
            remaining_bytes = remaining_bytes.saturating_sub(item.size_bytes);
            to_purge.push(item);
        } else {
            remaining_items.push(item);
        }
    }

    // Pass 2: max-size eviction (oldest-first).
    if cfg.max_size_enabled {
        let limit_bytes = cfg.max_size_mb.saturating_mul(1024 * 1024);
        for mut item in remaining_items {
            if remaining_bytes <= limit_bytes {
                break;
            }
            item.reason = Some(format!("Trash exceeded {} MB limit", cfg.max_size_mb));
            remaining_bytes = remaining_bytes.saturating_sub(item.size_bytes);
            to_purge.push(item);
        }
    }

    execute_purge(to_purge, dry_run)
}

/// Empty all items in the XDG Trash immediately.
pub fn empty_trash(trash: &TrashPaths) -> TrashReport {
    let stats = scan_trash(trash);
    let items: Vec<TrashItem> = stats
        .items
        .into_iter()
        .map(|mut it| {
            it.reason = Some("Manual Empty Trash".into());
            it
        })
        .collect();
    execute_purge(items, false)
}

fn execute_purge(items: Vec<TrashItem>, dry_run: bool) -> TrashReport {
    let mut purged = Vec::new();
    let mut errors = Vec::new();
    let mut reclaimed_bytes = 0u64;

    for item in items {
        if dry_run {
            reclaimed_bytes = reclaimed_bytes.saturating_add(item.size_bytes);
            purged.push(item);
            continue;
        }
        let mut ok = true;
        if item.file_path.exists() || item.file_path.is_symlink() {
            let res = if item.is_dir && !item.file_path.is_symlink() {
                fs::remove_dir_all(&item.file_path)
            } else {
                fs::remove_file(&item.file_path)
            };
            if let Err(e) = res {
                errors.push(format!("Failed to delete {}: {e}", item.name));
                ok = false;
            }
        }
        if ok {
            let _ = fs::remove_file(&item.info_path);
            reclaimed_bytes = reclaimed_bytes.saturating_add(item.size_bytes);
            purged.push(item);
        }
    }

    TrashReport {
        dry_run,
        purged_count: purged.len(),
        reclaimed_bytes,
        purged_items: purged,
        errors,
    }
}

pub fn dir_or_file_size(path: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_symlink() || !meta.is_dir() {
        return meta.len();
    }
    WalkDir::new(path)
        .follow_links(false)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter_map(|e| e.metadata().ok())
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .sum()
}

fn parse_trashinfo(raw: &str) -> (PathBuf, Option<Timestamp>) {
    let mut path = PathBuf::new();
    let mut deleted_at = None;
    for line in raw.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("Path=") {
            path = PathBuf::from(percent_decode(val));
        } else if let Some(val) = line.strip_prefix("DeletionDate=") {
            if let Ok(naive) = CivilDateTime::strptime("%Y-%m-%dT%H:%M:%S", val) {
                deleted_at = naive
                    .to_zoned_datetime(TimeZone::system())
                    .or_else(|_| naive.to_zoned_datetime(TimeZone::UTC))
                    .ok()
                    .map(|z| z.timestamp());
            }
        }
    }
    (path, deleted_at)
}

fn percent_encode_path(path: &Path) -> String {
    let cow = path.to_string_lossy();
    let bytes = cow.bytes();
    let mut out = String::with_capacity(cow.len());
    for b in bytes {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'/'
            | b'-'
            | b'_'
            | b'.'
            | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + b - b'a'),
        b'A'..=b'F' => Some(10 + b - b'A'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn move_to_trash_and_age_sweep() {
        let tmp = tempdir().unwrap();
        let trash = TrashPaths::from_root(tmp.path().join("Trash"));
        let file = tmp.path().join("hello world.txt");
        fs::write(&file, "abc123").unwrap();

        let (tf, ti) = move_to_trash(&file, &trash).unwrap();
        assert!(!file.exists());
        assert!(tf.exists());
        assert!(ti.exists());

        // Backdate DeletionDate by 45 days so age sweep picks it up.
        let old_date = (Timestamp::now() - jiff::SignedDuration::from_hours(45 * 24))
            .to_zoned_datetime(TimeZone::system())
            .strftime("%Y-%m-%dT%H:%M:%S")
            .to_string();
        let content = fs::read_to_string(&ti).unwrap();
        let updated = content
            .lines()
            .map(|l| {
                if l.starts_with("DeletionDate=") {
                    format!("DeletionDate={old_date}")
                } else {
                    l.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&ti, updated).unwrap();

        let cfg = TrashConfig {
            enabled: true,
            max_age_enabled: true,
            max_age_days: 30,
            max_size_enabled: false,
            ..Default::default()
        };

        let dry = sweep_trash(&trash, &cfg, true);
        assert_eq!(dry.purged_count, 1);
        assert!(tf.exists());

        let real = sweep_trash(&trash, &cfg, false);
        assert_eq!(real.purged_count, 1);
        assert!(!tf.exists());
        assert!(!ti.exists());
    }
}
