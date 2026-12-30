use crate::config::Config;
use crate::undo::UndoRecord;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct StorePaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub config_file: PathBuf,
    pub state_file: PathBuf,
    pub socket_path: PathBuf,
}

impl StorePaths {
    pub fn default_xdg() -> Self {
        let config_dir = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from(".config"))
            .join("filbert");
        let data_dir = dirs::data_local_dir()
            .unwrap_or_else(|| PathBuf::from(".local/share"))
            .join("filbert");
        let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.clone());
        Self {
            config_file: config_dir.join("config.json"),
            state_file: data_dir.join("state.json"),
            socket_path: runtime_dir.join("filbert.sock"),
            config_dir,
            data_dir,
        }
    }

    pub fn for_base(base: &Path) -> Self {
        let config_dir = base.join("config");
        let data_dir = base.join("data");
        Self {
            config_file: config_dir.join("config.json"),
            state_file: data_dir.join("state.json"),
            socket_path: base.join("filbert.sock"),
            config_dir,
            data_dir,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.config_dir)?;
        fs::create_dir_all(&self.data_dir)?;
        Ok(())
    }

    pub fn load_config(&self) -> Config {
        let mut cfg: Config = load_json_with_corrupt_backup(&self.config_file, "config");
        cfg.migrate_v1_to_v2();
        cfg
    }

    pub fn save_config(&self, config: &Config) -> std::io::Result<()> {
        self.ensure_dirs()?;
        atomic_write_json(&self.config_file, config)
    }

    pub fn load_state(&self) -> AppState {
        load_json_with_corrupt_backup(&self.state_file, "state")
    }

    pub fn save_state(&self, state: &AppState) -> std::io::Result<()> {
        self.ensure_dirs()?;
        atomic_write_json(&self.state_file, state)
    }
}

/// Parse a JSON file into `T`. If the file exists on disk and contains invalid JSON
/// (e.g. a hand-edit typo), preserve a `.corrupt-<epoch>.bak` copy and log a warning
/// before returning `T::default()` so subsequent saves never destroy user edits silently.
fn load_json_with_corrupt_backup<T>(path: &Path, label: &str) -> T
where
    T: serde::de::DeserializeOwned + Default,
{
    let Ok(raw) = fs::read_to_string(path) else {
        return T::default();
    };
    match serde_json::from_str::<T>(&raw) {
        Ok(parsed) => parsed,
        Err(e) => {
            let epoch = Timestamp::now().as_second();
            let fname = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| format!("{label}.json"));
            let backup = path
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(format!("{fname}.corrupt-{epoch}.bak"));
            match fs::copy(path, &backup) {
                Ok(_) => eprintln!(
                    "filbert: invalid {label} JSON in {} ({e}); preserved backup at {} and loaded defaults.",
                    path.display(),
                    backup.display()
                ),
                Err(copy_err) => eprintln!(
                    "filbert: invalid {label} JSON in {} ({e}); backup failed ({copy_err}), loaded defaults.",
                    path.display()
                ),
            }
            T::default()
        }
    }
}

pub fn atomic_write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.tmp-{}",
        path.file_name().unwrap_or_default().to_string_lossy(),
        Uuid::new_v4()
    ));
    let json = serde_json::to_string_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(json.as_bytes())?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityStatus {
    Success,
    Skipped,
    Ignored,
    Error,
    Undone,
}

impl ActivityStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Success => "Done",
            Self::Skipped => "Skipped",
            Self::Ignored => "Ignored",
            Self::Error => "Error",
            Self::Undone => "Undone",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub id: String,
    pub timestamp: Timestamp,
    pub folder_name: String,
    pub rule_id: String,
    pub rule_name: String,
    pub file_path: PathBuf,
    pub summary: String,
    pub status: ActivityStatus,
    #[serde(default)]
    pub error: Option<String>,
    /// Ordered list of reversible steps performed by this rule match (applied in reverse when undoing).
    #[serde(default)]
    pub undo_records: Vec<UndoRecord>,
}

impl ActivityEntry {
    pub fn can_undo(&self) -> bool {
        self.status == ActivityStatus::Success && !self.undo_records.is_empty()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSweepSnapshot {
    pub captured_at: Option<Timestamp>,
    pub flatpak_apps: BTreeSet<String>,
    pub rpm_packages: BTreeSet<String>,
    pub appimage_names: BTreeSet<String>,
    /// App IDs that were detected as removed since the prior snapshot.
    pub detected_removed: Vec<RemovedAppRecord>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemovedAppRecord {
    pub id: String,
    pub source: String,
    pub removed_at: Timestamp,
}

/// Cached runtime AI Smart Match verdict keyed by `(file_sha256, prompt_hash, provider_mode)`
/// so each file is classified at most once.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiClassificationEntry {
    pub matched: bool,
    pub confidence: f32,
    pub reason: String,
    pub provider_label: String,
    pub classified_at: Timestamp,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppState {
    pub activity: Vec<ActivityEntry>,
    /// Per-folder monotonically increasing counter for `{counter}` action token.
    pub folder_counters: HashMap<String, u64>,
    /// Per-rule total match count shown in UI.
    pub rule_match_counts: HashMap<String, u64>,
    /// Last time a given file path matched a given rule (for `DateLastMatched` condition).
    pub file_last_matched: HashMap<String, Timestamp>,
    /// Persistent SHA-256 cache for `ConditionTarget::AiSmartMatch`.
    #[serde(default)]
    pub ai_classification_cache: HashMap<String, AiClassificationEntry>,
    pub app_sweep: AppSweepSnapshot,
}

impl AppState {
    pub fn record_activity(&mut self, entry: ActivityEntry, max_entries: usize) {
        self.activity.insert(0, entry);
        if self.activity.len() > max_entries {
            self.activity.truncate(max_entries);
        }
    }

    pub fn next_counter(&mut self, folder_id: &str) -> u64 {
        let count = self.folder_counters.entry(folder_id.to_string()).or_insert(0);
        *count += 1;
        *count
    }

    pub fn reset_counter(&mut self, folder_id: &str) {
        self.folder_counters.remove(folder_id);
    }

    pub fn bump_rule_match(&mut self, rule_id: &str, file_path: &Path) {
        *self
            .rule_match_counts
            .entry(rule_id.to_string())
            .or_insert(0) += 1;
        self.file_last_matched
            .insert(file_path.to_string_lossy().to_string(), Timestamp::now());
        // Bound map size lazily so state.json stays lean.
        if self.file_last_matched.len() > 10_000 {
            let mut items: Vec<_> = self
                .file_last_matched
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect();
            items.sort_by_key(|(_, dt)| *dt);
            let drop_count = items.len() - 5_000;
            for (k, _) in items.into_iter().take(drop_count) {
                self.file_last_matched.remove(&k);
            }
        }
    }

    pub fn last_matched_for(&self, file_path: &Path) -> Option<Timestamp> {
        self.file_last_matched
            .get(&file_path.to_string_lossy().to_string())
            .copied()
    }

    pub fn lookup_ai_cache(&self, key: &str) -> Option<&AiClassificationEntry> {
        self.ai_classification_cache.get(key)
    }

    pub fn store_ai_cache(&mut self, key: String, entry: AiClassificationEntry) {
        self.ai_classification_cache.insert(key, entry);
        if self.ai_classification_cache.len() > 5_000 {
            let mut items: Vec<_> = self
                .ai_classification_cache
                .iter()
                .map(|(k, v)| (k.clone(), v.classified_at))
                .collect();
            items.sort_by_key(|(_, dt)| *dt);
            let drop_count = items.len() - 2_500;
            for (k, _) in items.into_iter().take(drop_count) {
                self.ai_classification_cache.remove(&k);
            }
        }
    }
}
