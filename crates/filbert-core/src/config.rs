use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePreference {
    pub const ALL: &'static [ThemePreference] = &[Self::System, Self::Light, Self::Dark];

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// Material You dynamic seed palette accent color. Defaults to `Purple` (Iris Violet).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentColor {
    #[default]
    Purple,
    Blue,
    Emerald,
    Amber,
}

impl AccentColor {
    pub const ALL: &'static [AccentColor] =
        &[Self::Purple, Self::Blue, Self::Emerald, Self::Amber];

    pub fn label(self) -> &'static str {
        match self {
            Self::Purple => "Iris Violet",
            Self::Blue => "Studio Blue",
            Self::Emerald => "Emerald",
            Self::Amber => "Hazelnut Amber",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub version: u32,
    pub settings: GeneralSettings,
    /// Watched folder registry (paths, labels, enabled state).
    pub folders: Vec<FolderWatch>,
    /// Top-level ordered automations (global priority, evaluated top-to-bottom).
    #[serde(default)]
    pub automations: Vec<Rule>,
    pub trash: TrashConfig,
    pub app_sweep: AppSweepConfig,
    pub ai: AiSettings,
}

impl Default for Config {
    fn default() -> Self {
        let mut folders = Vec::new();
        let mut default_scope = RuleScope::AllWatched;
        if let Some(downloads) = dirs::download_dir() {
            let dl_id = Uuid::new_v4().to_string();
            default_scope = RuleScope::Folders {
                folder_ids: vec![dl_id.clone()],
            };
            folders.push(FolderWatch {
                id: dl_id,
                name: "Downloads".to_string(),
                path: downloads,
                enabled: true,
                rules: Vec::new(),
            });
        }
        let mut automations = default_starter_rules();
        for rule in &mut automations {
            rule.scope = default_scope.clone();
        }
        Self {
            version: 2,
            settings: GeneralSettings::default(),
            folders,
            automations,
            trash: TrashConfig::default(),
            app_sweep: AppSweepConfig::default(),
            ai: AiSettings::default(),
        }
    }
}

impl Config {
    /// Losslessly migrate legacy v1 configs (where rules were nested inside `folders[].rules`)
    /// into the v2 top-level rule-first `automations` list. Returns `true` if any migration
    /// was performed.
    pub fn migrate_v1_to_v2(&mut self) -> bool {
        let has_legacy_rules = self.folders.iter().any(|f| !f.rules.is_empty());
        if self.version >= 2 && !has_legacy_rules {
            return false;
        }
        if has_legacy_rules {
            for folder in &mut self.folders {
                let fid = folder.id.clone();
                let mut legacy = std::mem::take(&mut folder.rules);
                for rule in &mut legacy {
                    rule.scope = RuleScope::Folders {
                        folder_ids: vec![fid.clone()],
                    };
                }
                self.automations.extend(legacy);
            }
        }
        self.version = 2;
        true
    }

    /// Return automations applicable to `folder_id` in global top-to-bottom priority order.
    pub fn rules_for_folder(&self, folder_id: &str) -> Vec<&Rule> {
        self.automations
            .iter()
            .filter(|r| r.scope.includes_folder(folder_id))
            .collect()
    }

    /// Resolve all watched folders targeted by `rule`.
    pub fn folders_for_rule(&self, rule: &Rule) -> Vec<&FolderWatch> {
        match &rule.scope {
            RuleScope::AllWatched => self.folders.iter().collect(),
            RuleScope::Folders { folder_ids } => self
                .folders
                .iter()
                .filter(|f| folder_ids.iter().any(|id| id == &f.id))
                .collect(),
        }
    }

    /// Return the default scope for newly created automations (prefers Downloads if present).
    pub fn default_scope(&self) -> RuleScope {
        if let Some(dl) = self
            .folders
            .iter()
            .find(|f| f.name.eq_ignore_ascii_case("Downloads"))
            .or_else(|| self.folders.first())
        {
            RuleScope::Folders {
                folder_ids: vec![dl.id.clone()],
            }
        } else {
            RuleScope::AllWatched
        }
    }

    /// Find an existing watched folder matching `path` or register a new one, returning its ID.
    pub fn ensure_folder_watched(&mut self, path: PathBuf) -> String {
        let canon = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if let Some(existing) = self.folders.iter().find(|f| {
            f.path == path || std::fs::canonicalize(&f.path).ok().as_ref() == Some(&canon)
        }) {
            return existing.id.clone();
        }
        let fw = FolderWatch::new(path);
        let id = fw.id.clone();
        self.folders.push(fw);
        id
    }

    /// Number of enabled top-level automations that target at least one enabled folder.
    pub fn active_rules_count(&self) -> usize {
        self.automations
            .iter()
            .filter(|r| {
                r.enabled
                    && self
                        .folders_for_rule(r)
                        .iter()
                        .any(|f| f.enabled)
            })
            .count()
    }

    /// Number of enabled watched folders that have at least one enabled automation.
    pub fn active_watched_folders_count(&self) -> usize {
        self.folders
            .iter()
            .filter(|f| f.enabled && self.rules_for_folder(&f.id).iter().any(|r| r.enabled))
            .count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiProviderKind {
    #[default]
    Gemini,
    Anthropic,
    Ollama,
    OpenAiLocal,
}

impl AiProviderKind {
    pub const ALL: &'static [AiProviderKind] = &[
        Self::Gemini,
        Self::Anthropic,
        Self::Ollama,
        Self::OpenAiLocal,
    ];

    pub fn is_cloud(self) -> bool {
        matches!(self, Self::Gemini | Self::Anthropic)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini API (Cloud)",
            Self::Anthropic => "Anthropic Claude API (Cloud)",
            Self::Ollama => "Ollama (Local)",
            Self::OpenAiLocal => "OpenAI-Compatible Server (Local)",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini Cloud",
            Self::Anthropic => "Claude Cloud",
            Self::Ollama => "Local • Ollama",
            Self::OpenAiLocal => "Local • OpenAI-Compat",
        }
    }
}

/// Non-secret AI Assistant preferences stored in `config.json`.
/// API keys are NEVER stored here — they live exclusively in FreeDesktop Secret Service
/// (or an explicit session-only in-memory slot in the GUI).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    pub enabled: bool,
    pub hidden: bool,
    pub provider: AiProviderKind,
    pub gemini_model: String,
    pub anthropic_model: String,
    pub ollama_url: String,
    pub ollama_model: String,
    pub local_openai_url: String,
    pub local_openai_model: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            hidden: false,
            provider: AiProviderKind::Ollama,
            gemini_model: "gemini-3.5-flash-lite".into(),
            anthropic_model: "claude-haiku-5-5".into(),
            ollama_url: "http://127.0.0.1:11434".into(),
            ollama_model: "gemma4:12b".into(),
            local_openai_url: "http://127.0.0.1:8080".into(),
            local_openai_model: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralSettings {
    pub paused: bool,
    /// UI color scheme preference (`system`, `light`, `dark`).
    #[serde(default)]
    pub theme: ThemePreference,
    /// Material You seed accent color (`purple` default, `blue`, `emerald`, `amber`).
    #[serde(default)]
    pub accent: AccentColor,
    /// Interval in seconds between periodic age/size/trash sweeps.
    pub sweep_interval_secs: u64,
    /// Debounce delay in milliseconds after an inotify event before evaluating.
    pub debounce_ms: u64,
    /// Send desktop notifications when rules trigger Notify actions or App Sweep finds leftovers.
    pub notifications_enabled: bool,
    /// Show a live Filbert status icon & quick-actions menu in the top menu bar / system tray
    /// (`org.kde.StatusNotifierItem`).
    #[serde(default = "default_true")]
    pub show_tray_icon: bool,
    /// Use native OS/Wayland compositor window decorations instead of Filbert's custom M3 headerbar.
    #[serde(default)]
    pub use_native_decorations: bool,
    /// Global filename/glob ignore patterns (e.g. partial downloads, temp files).
    pub ignore_patterns: Vec<String>,
    /// Maximum number of activity log entries to keep.
    pub max_activity_entries: usize,
    /// Minimum seconds before re-evaluating a newly written file if it's still changing.
    pub settle_delay_ms: u64,
}

impl Default for GeneralSettings {
    fn default() -> Self {
        Self {
            paused: false,
            theme: ThemePreference::System,
            accent: AccentColor::Purple,
            sweep_interval_secs: 60,
            debounce_ms: 800,
            notifications_enabled: true,
            show_tray_icon: true,
            use_native_decorations: false,
            ignore_patterns: vec![
                "*.part".into(),
                "*.crdownload".into(),
                "*.download".into(),
                "*.tmp".into(),
                ".~lock.*".into(),
                "*.swp".into(),
            ],
            max_activity_entries: 1000,
            settle_delay_ms: 500,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderWatch {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Legacy v1 nested rules (migrated into `Config::automations` on load).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

impl FolderWatch {
    pub fn new(path: PathBuf) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        Self {
            id: Uuid::new_v4().to_string(),
            name,
            path,
            enabled: true,
            rules: Vec::new(),
        }
    }
}

/// Which watched folder(s) a top-level automation applies to.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum RuleScope {
    /// Applies to every enabled watched folder.
    #[default]
    AllWatched,
    /// Applies to specific watched folder IDs.
    Folders {
        #[serde(default)]
        folder_ids: Vec<String>,
    },
}

impl RuleScope {
    pub fn includes_folder(&self, folder_id: &str) -> bool {
        match self {
            Self::AllWatched => true,
            Self::Folders { folder_ids } => folder_ids.iter().any(|id| id == folder_id),
        }
    }

    pub fn is_all_watched(&self) -> bool {
        matches!(self, Self::AllWatched)
    }

    pub fn folder_ids(&self) -> &[String] {
        match self {
            Self::AllWatched => &[],
            Self::Folders { folder_ids } => folder_ids,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOrigin {
    #[default]
    User,
    Ai,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub id: String,
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Which watched folder(s) this automation monitors.
    #[serde(default)]
    pub scope: RuleScope,
    pub root_group: ConditionGroup,
    #[serde(default)]
    pub actions: Vec<Action>,
    /// Optional note / rationale for the rule.
    #[serde(default)]
    pub description: String,
    /// Stop descending deeper than this when DescendSubfolders is used.
    #[serde(default = "default_max_depth")]
    pub max_subfolder_depth: u32,
    /// Provenance marker distinguishing user-authored rules from AI-proposed rules.
    #[serde(default)]
    pub origin: RuleOrigin,
    /// Set to true once the user has explicitly confirmed enabling an AI-proposed rule.
    #[serde(default)]
    pub ai_confirmed: bool,
    /// Explicit per-rule opt-in allowing `AI Smart Match` conditions to use a configured
    /// cloud provider (with PII-scrubbed text/metadata only — never raw images).
    /// Defaults to `false` (local Ollama / localhost only).
    #[serde(default)]
    pub ai_smart_match_allow_cloud: bool,
}

impl Rule {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            name: name.into(),
            enabled: true,
            scope: RuleScope::AllWatched,
            root_group: ConditionGroup::default(),
            actions: Vec::new(),
            description: String::new(),
            max_subfolder_depth: default_max_depth(),
            origin: RuleOrigin::User,
            ai_confirmed: false,
            ai_smart_match_allow_cloud: false,
        }
    }

    pub fn has_trash_action(&self) -> bool {
        self.actions.iter().any(|a| matches!(a, Action::MoveToTrash))
    }

    pub fn uses_ai_smart_match(&self) -> bool {
        group_uses_ai_smart_match(&self.root_group)
    }

    /// Format a compact human-readable label for this rule's folder scope.
    pub fn scope_label(&self, folders: &[FolderWatch]) -> String {
        match &self.scope {
            RuleScope::AllWatched => "All folders".into(),
            RuleScope::Folders { folder_ids } => {
                let names: Vec<&str> = folder_ids
                    .iter()
                    .filter_map(|id| folders.iter().find(|f| &f.id == id).map(|f| f.name.as_str()))
                    .collect();
                match names.len() {
                    0 => "No folder selected".into(),
                    1 => names[0].to_string(),
                    2 => format!("{} + {}", names[0], names[1]),
                    n => format!("{} + {} more", names[0], n - 1),
                }
            }
        }
    }

    /// Validate a rule and return user-friendly error messages (used for UI highlighting).
    pub fn validate(&self) -> Vec<RuleValidationError> {
        let mut errors = Vec::new();
        if self.name.trim().is_empty() {
            errors.push(RuleValidationError {
                location: "name".into(),
                message: "Rule name cannot be empty.".into(),
            });
        }
        validate_group(&self.root_group, "root", &mut errors);
        if self.actions.is_empty() {
            errors.push(RuleValidationError {
                location: "actions".into(),
                message: "Add at least one action.".into(),
            });
        }
        for (idx, action) in self.actions.iter().enumerate() {
            validate_action(action, idx, &mut errors);
        }
        // Check invalid combination: ContinueMatching alongside Move/SortIntoSubfolder/Trash.
        let has_continue = self
            .actions
            .iter()
            .any(|a| matches!(a, Action::ContinueMatching));
        let moves_away = self.actions.iter().any(|a| {
            matches!(
                a,
                Action::Move { .. }
                    | Action::SortIntoSubfolder { .. }
                    | Action::MoveToTrash
                    | Action::Ignore
            )
        });
        if has_continue && moves_away {
            errors.push(RuleValidationError {
                location: "actions".into(),
                message:
                    "\"Continue matching rules\" cannot be combined with Move, Sort into subfolder, Move to Trash, or Ignore."
                        .into(),
            });
        }
        let has_ignore = self.actions.iter().any(|a| matches!(a, Action::Ignore));
        if has_ignore && self.actions.len() > 1 {
            errors.push(RuleValidationError {
                location: "actions".into(),
                message: "\"Ignore\" should be the sole action in a rule.".into(),
            });
        }
        errors
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleValidationError {
    pub location: String,
    pub message: String,
}

fn group_uses_ai_smart_match(group: &ConditionGroup) -> bool {
    group.items.iter().any(|item| match item {
        ConditionNode::Leaf(c) => c.target == ConditionTarget::AiSmartMatch,
        ConditionNode::Group(sub) => group_uses_ai_smart_match(sub),
    })
}

fn validate_group(group: &ConditionGroup, path: &str, errors: &mut Vec<RuleValidationError>) {
    if group.items.is_empty() {
        errors.push(RuleValidationError {
            location: format!("group:{path}"),
            message: "Condition group has no conditions.".into(),
        });
    }
    for (idx, item) in group.items.iter().enumerate() {
        let child_path = format!("{path}.{idx}");
        match item {
            ConditionNode::Leaf(cond) => {
                if matches!(cond.target, ConditionTarget::PassesShellScript)
                    && cond.value.trim().is_empty()
                {
                    errors.push(RuleValidationError {
                        location: format!("cond:{child_path}"),
                        message: "Shell script command cannot be empty.".into(),
                    });
                } else if matches!(cond.target, ConditionTarget::AiSmartMatch) {
                    let trimmed = cond.value.trim();
                    if trimmed.is_empty() {
                        errors.push(RuleValidationError {
                            location: format!("cond:{child_path}"),
                            message: "Describe what AI Smart Match should look for.".into(),
                        });
                    } else if trimmed.chars().count() > 280 {
                        errors.push(RuleValidationError {
                            location: format!("cond:{child_path}"),
                            message: "AI Smart Match description must be 280 characters or fewer.".into(),
                        });
                    }
                } else if matches!(
                    cond.operator,
                    Operator::Matches
                        | Operator::DoesNotMatch
                        | Operator::ContainsMatch
                        | Operator::DoesNotContainMatch
                ) {
                    if cond.value.is_empty() {
                        errors.push(RuleValidationError {
                            location: format!("cond:{child_path}"),
                            message: "Match pattern cannot be empty.".into(),
                        });
                    } else if let Err(e) = crate::pattern::compile_match_pattern(&cond.value) {
                        errors.push(RuleValidationError {
                            location: format!("cond:{child_path}"),
                            message: format!("Invalid pattern: {e}"),
                        });
                    }
                } else if matches!(cond.operator, Operator::MatchesRegex) {
                    if let Err(e) = regex::RegexBuilder::new(&cond.value)
                        .size_limit(crate::pattern::REGEX_SIZE_LIMIT)
                        .dfa_size_limit(crate::pattern::REGEX_SIZE_LIMIT)
                        .build()
                    {
                        errors.push(RuleValidationError {
                            location: format!("cond:{child_path}"),
                            message: format!("Invalid regex: {e}"),
                        });
                    }
                } else if matches!(
                    cond.target,
                    ConditionTarget::Size | ConditionTarget::SubfileCount
                ) && cond.value.trim().parse::<f64>().is_err()
                {
                    errors.push(RuleValidationError {
                        location: format!("cond:{child_path}"),
                        message: "Expected a numeric value.".into(),
                    });
                } else if matches!(
                    cond.target,
                    ConditionTarget::DateAdded
                        | ConditionTarget::DateModified
                        | ConditionTarget::DateAccessed
                        | ConditionTarget::DateLastMatched
                ) && matches!(
                    cond.operator,
                    Operator::OlderThan | Operator::NewerThan | Operator::InTheLast
                ) && cond.value.trim().parse::<u64>().is_err()
                {
                    errors.push(RuleValidationError {
                        location: format!("cond:{child_path}"),
                        message: "Expected a whole number for the time threshold.".into(),
                    });
                }
            }
            ConditionNode::Group(sub) => validate_group(sub, &child_path, errors),
        }
    }
}

fn validate_action(action: &Action, idx: usize, errors: &mut Vec<RuleValidationError>) {
    let loc = format!("action:{idx}");
    match action {
        Action::Move { destination, .. } | Action::Copy { destination, .. }
            if destination.as_os_str().is_empty() =>
        {
            errors.push(RuleValidationError {
                location: loc,
                message: "Destination folder is required.".into(),
            });
        }
        Action::Rename { pattern, .. } if pattern.trim().is_empty() => {
            errors.push(RuleValidationError {
                location: loc,
                message: "Rename pattern cannot be empty.".into(),
            });
        }
        Action::SortIntoSubfolder { pattern, .. } if pattern.trim().is_empty() => {
            errors.push(RuleValidationError {
                location: loc,
                message: "Subfolder pattern cannot be empty.".into(),
            });
        }
        Action::RunShellScript { command } if command.trim().is_empty() => {
            errors.push(RuleValidationError {
                location: loc,
                message: "Shell command cannot be empty.".into(),
            });
        }
        Action::OpenWithApp { app } if app.trim().is_empty() => {
            errors.push(RuleValidationError {
                location: loc,
                message: "Application command is required.".into(),
            });
        }
        _ => {}
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    All,
    Any,
    None,
}

impl MatchMode {
    pub fn label(self) -> &'static str {
        match self {
            MatchMode::All => "All",
            MatchMode::Any => "Any",
            MatchMode::None => "None",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionGroup {
    pub id: String,
    pub mode: MatchMode,
    #[serde(default)]
    pub items: Vec<ConditionNode>,
}

impl Default for ConditionGroup {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            mode: MatchMode::All,
            items: vec![ConditionNode::Leaf(Condition::default())],
        }
    }
}

impl ConditionGroup {
    pub fn new(mode: MatchMode, items: Vec<ConditionNode>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            mode,
            items,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConditionNode {
    Leaf(Condition),
    Group(ConditionGroup),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Condition {
    pub id: String,
    pub target: ConditionTarget,
    pub operator: Operator,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub size_unit: SizeUnit,
    #[serde(default)]
    pub time_unit: TimeUnit,
}

impl Default for Condition {
    fn default() -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            target: ConditionTarget::Extension,
            operator: Operator::Is,
            value: "pdf".into(),
            case_sensitive: false,
            size_unit: SizeUnit::Megabytes,
            time_unit: TimeUnit::Days,
        }
    }
}

impl Condition {
    pub fn new(target: ConditionTarget, operator: Operator, value: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            target,
            operator,
            value: value.into(),
            case_sensitive: false,
            size_unit: SizeUnit::Megabytes,
            time_unit: TimeUnit::Days,
        }
    }

    pub fn with_time(
        target: ConditionTarget,
        operator: Operator,
        value: impl Into<String>,
        unit: TimeUnit,
    ) -> Self {
        Self {
            time_unit: unit,
            ..Self::new(target, operator, value)
        }
    }

    pub fn with_size(
        target: ConditionTarget,
        operator: Operator,
        value: impl Into<String>,
        unit: SizeUnit,
    ) -> Self {
        Self {
            size_unit: unit,
            ..Self::new(target, operator, value)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConditionTarget {
    Name,
    Extension,
    FullName,
    Kind,
    Size,
    DateAdded,
    DateModified,
    DateAccessed,
    DateLastMatched,
    Tags,
    Comment,
    SourceUrl,
    PdfMetadata,
    Contents,
    AiSmartMatch,
    IsHidden,
    IsLocked,
    IsDirectory,
    SubfileCount,
    PassesShellScript,
}

impl ConditionTarget {
    pub const ALL: &'static [ConditionTarget] = &[
        Self::Name,
        Self::Extension,
        Self::FullName,
        Self::Kind,
        Self::Size,
        Self::DateAdded,
        Self::DateModified,
        Self::DateAccessed,
        Self::DateLastMatched,
        Self::Tags,
        Self::Comment,
        Self::SourceUrl,
        Self::PdfMetadata,
        Self::Contents,
        Self::AiSmartMatch,
        Self::IsHidden,
        Self::IsLocked,
        Self::IsDirectory,
        Self::SubfileCount,
        Self::PassesShellScript,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::Extension => "Extension",
            Self::FullName => "Full Name",
            Self::Kind => "Kind",
            Self::Size => "Size",
            Self::DateAdded => "Date Added",
            Self::DateModified => "Date Modified",
            Self::DateAccessed => "Date Accessed",
            Self::DateLastMatched => "Date Last Matched",
            Self::Tags => "Tags",
            Self::Comment => "Comment",
            Self::SourceUrl => "Source URL",
            Self::PdfMetadata => "PDF Info",
            Self::Contents => "Contents",
            Self::AiSmartMatch => "AI Smart Match",
            Self::IsHidden => "Is Hidden",
            Self::IsLocked => "Is Locked (Read-Only)",
            Self::IsDirectory => "Is Folder",
            Self::SubfileCount => "Subfile Count",
            Self::PassesShellScript => "Passes Shell Script",
        }
    }

    pub fn operators(self) -> &'static [Operator] {
        match self {
            Self::Name
            | Self::Extension
            | Self::FullName
            | Self::Comment
            | Self::SourceUrl => &[
                Operator::Is,
                Operator::IsNot,
                Operator::Contains,
                Operator::DoesNotContain,
                Operator::StartsWith,
                Operator::EndsWith,
                Operator::Matches,
                Operator::DoesNotMatch,
                Operator::MatchesRegex,
                Operator::IsBlank,
                Operator::IsNotBlank,
            ],
            Self::PdfMetadata => &[
                Operator::Contains,
                Operator::DoesNotContain,
                Operator::MatchesRegex,
                Operator::IsBlank,
                Operator::IsNotBlank,
            ],
            Self::Tags => &[
                Operator::Contains,
                Operator::DoesNotContain,
                Operator::Is,
                Operator::IsNot,
                Operator::IsBlank,
                Operator::IsNotBlank,
            ],
            Self::Contents => &[
                Operator::Contains,
                Operator::DoesNotContain,
                Operator::ContainsMatch,
                Operator::DoesNotContainMatch,
                Operator::MatchesRegex,
            ],
            Self::AiSmartMatch => &[Operator::Matches, Operator::DoesNotMatch],
            Self::Kind => &[Operator::Is, Operator::IsNot],
            Self::Size | Self::SubfileCount => &[
                Operator::GreaterThan,
                Operator::LessThan,
                Operator::Equals,
            ],
            Self::DateAdded | Self::DateModified | Self::DateAccessed => &[
                Operator::OlderThan,
                Operator::NewerThan,
                Operator::InTheLast,
                Operator::IsToday,
                Operator::Before,
                Operator::After,
            ],
            Self::DateLastMatched => &[
                Operator::IsBlank,
                Operator::IsNotBlank,
                Operator::OlderThan,
                Operator::NewerThan,
                Operator::InTheLast,
                Operator::IsToday,
            ],
            Self::IsHidden | Self::IsLocked | Self::IsDirectory => {
                &[Operator::IsTrue, Operator::IsFalse]
            }
            Self::PassesShellScript => &[Operator::ExitsZero, Operator::ExitsNonZero],
        }
    }

    pub fn is_date(self) -> bool {
        matches!(
            self,
            Self::DateAdded | Self::DateModified | Self::DateAccessed | Self::DateLastMatched
        )
    }

    pub fn is_size(self) -> bool {
        matches!(self, Self::Size)
    }

    pub fn is_bool(self) -> bool {
        matches!(self, Self::IsHidden | Self::IsLocked | Self::IsDirectory)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operator {
    Is,
    IsNot,
    Contains,
    DoesNotContain,
    StartsWith,
    EndsWith,
    Matches,
    DoesNotMatch,
    ContainsMatch,
    DoesNotContainMatch,
    MatchesRegex,
    IsBlank,
    IsNotBlank,
    GreaterThan,
    LessThan,
    Equals,
    OlderThan,
    NewerThan,
    InTheLast,
    IsToday,
    Before,
    After,
    IsTrue,
    IsFalse,
    ExitsZero,
    ExitsNonZero,
}

impl Operator {
    pub fn label(self) -> &'static str {
        match self {
            Self::Is => "is",
            Self::IsNot => "is not",
            Self::Contains => "contains",
            Self::DoesNotContain => "does not contain",
            Self::StartsWith => "starts with",
            Self::EndsWith => "ends with",
            Self::Matches => "matches pattern",
            Self::DoesNotMatch => "does not match pattern",
            Self::ContainsMatch => "contains match",
            Self::DoesNotContainMatch => "does not contain match",
            Self::MatchesRegex => "matches regex",
            Self::IsBlank => "is blank / never",
            Self::IsNotBlank => "is not blank",
            Self::GreaterThan => "is greater than",
            Self::LessThan => "is less than",
            Self::Equals => "equals",
            Self::OlderThan => "is older than",
            Self::NewerThan => "is newer than",
            Self::InTheLast => "is in the last",
            Self::IsToday => "is today",
            Self::Before => "is before",
            Self::After => "is after",
            Self::IsTrue => "is true",
            Self::IsFalse => "is false",
            Self::ExitsZero => "succeeds (exit 0)",
            Self::ExitsNonZero => "fails (non-zero)",
        }
    }

    pub fn label_for_target(self, target: ConditionTarget) -> &'static str {
        if target == ConditionTarget::AiSmartMatch {
            return match self {
                Self::Matches => "looks like",
                Self::DoesNotMatch => "does not look like",
                other => other.label(),
            };
        }
        self.label()
    }

    pub fn needs_value(self) -> bool {
        !matches!(
            self,
            Self::IsBlank | Self::IsNotBlank | Self::IsToday | Self::IsTrue | Self::IsFalse
        )
    }

    pub fn uses_pattern(self) -> bool {
        matches!(
            self,
            Self::Matches | Self::DoesNotMatch | Self::ContainsMatch | Self::DoesNotContainMatch
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SizeUnit {
    Bytes,
    Kilobytes,
    #[default]
    Megabytes,
    Gigabytes,
}

impl SizeUnit {
    pub const ALL: &'static [SizeUnit] = &[
        Self::Bytes,
        Self::Kilobytes,
        Self::Megabytes,
        Self::Gigabytes,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Bytes => "B",
            Self::Kilobytes => "KB",
            Self::Megabytes => "MB",
            Self::Gigabytes => "GB",
        }
    }

    pub fn multiplier(self) -> u64 {
        match self {
            Self::Bytes => 1,
            Self::Kilobytes => 1_024,
            Self::Megabytes => 1_024 * 1_024,
            Self::Gigabytes => 1_024 * 1_024 * 1_024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeUnit {
    Minutes,
    Hours,
    #[default]
    Days,
    Weeks,
    Months,
}

impl TimeUnit {
    pub const ALL: &'static [TimeUnit] = &[
        Self::Minutes,
        Self::Hours,
        Self::Days,
        Self::Weeks,
        Self::Months,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Minutes => "minutes",
            Self::Hours => "hours",
            Self::Days => "days",
            Self::Weeks => "weeks",
            Self::Months => "months",
        }
    }

    pub fn to_seconds(self, n: u64) -> i64 {
        let secs_per = match self {
            Self::Minutes => 60_i64,
            Self::Hours => 3_600,
            Self::Days => 86_400,
            Self::Weeks => 7 * 86_400,
            Self::Months => 30 * 86_400,
        };
        (n as i64).saturating_mul(secs_per)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollisionPolicy {
    #[default]
    Rename,
    Replace,
    Skip,
    TrashIfDuplicate,
}

impl CollisionPolicy {
    pub const ALL: &'static [CollisionPolicy] = &[
        Self::Rename,
        Self::Replace,
        Self::Skip,
        Self::TrashIfDuplicate,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Rename => "Rename (append number)",
            Self::Replace => "Replace existing",
            Self::Skip => "Skip if exists",
            Self::TrashIfDuplicate => "Move to Trash if identical duplicate",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveFormat {
    #[default]
    Zip,
    TarGz,
}

impl ArchiveFormat {
    pub const ALL: &'static [ArchiveFormat] = &[Self::Zip, Self::TarGz];

    pub fn label(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::TarGz => ".tar.gz",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Action {
    Move {
        destination: PathBuf,
        #[serde(default)]
        collision: CollisionPolicy,
    },
    Copy {
        destination: PathBuf,
        #[serde(default)]
        collision: CollisionPolicy,
    },
    Rename {
        pattern: String,
        #[serde(default)]
        collision: CollisionPolicy,
    },
    SortIntoSubfolder {
        pattern: String,
        #[serde(default)]
        collision: CollisionPolicy,
    },
    MoveToTrash,
    AddTags {
        tags: Vec<String>,
    },
    RemoveTags {
        tags: Vec<String>,
    },
    SetComment {
        comment: String,
    },
    Archive {
        format: ArchiveFormat,
        #[serde(default)]
        remove_original: bool,
    },
    Unarchive {
        #[serde(default)]
        remove_archive: bool,
    },
    SetLocked {
        locked: bool,
    },
    RunShellScript {
        command: String,
    },
    OpenWithDefault,
    OpenWithApp {
        app: String,
    },
    Notify {
        title: String,
        body: String,
    },
    Pause {
        millis: u64,
    },
    DescendSubfolders,
    ContinueMatching,
    Ignore,
}

impl Action {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Move { .. } => "move",
            Self::Copy { .. } => "copy",
            Self::Rename { .. } => "rename",
            Self::SortIntoSubfolder { .. } => "sort_into_subfolder",
            Self::MoveToTrash => "move_to_trash",
            Self::AddTags { .. } => "add_tags",
            Self::RemoveTags { .. } => "remove_tags",
            Self::SetComment { .. } => "set_comment",
            Self::Archive { .. } => "archive",
            Self::Unarchive { .. } => "unarchive",
            Self::SetLocked { .. } => "set_locked",
            Self::RunShellScript { .. } => "run_shell_script",
            Self::OpenWithDefault => "open_with_default",
            Self::OpenWithApp { .. } => "open_with_app",
            Self::Notify { .. } => "notify",
            Self::Pause { .. } => "pause",
            Self::DescendSubfolders => "descend_subfolders",
            Self::ContinueMatching => "continue_matching",
            Self::Ignore => "ignore",
        }
    }

    pub const KIND_KEYS: &'static [(&'static str, &'static str)] = &[
        ("move", "Move to folder"),
        ("copy", "Copy to folder"),
        ("rename", "Rename"),
        ("sort_into_subfolder", "Sort into subfolder"),
        ("move_to_trash", "Move to Trash"),
        ("add_tags", "Add tags (XDG xattr)"),
        ("remove_tags", "Remove tags"),
        ("set_comment", "Set comment (XDG xattr)"),
        ("archive", "Archive (compress)"),
        ("unarchive", "Unarchive (extract)"),
        ("set_locked", "Lock / Unlock file"),
        ("run_shell_script", "Run shell script"),
        ("open_with_default", "Open with default app"),
        ("open_with_app", "Open with application"),
        ("notify", "Send desktop notification"),
        ("pause", "Pause briefly"),
        ("descend_subfolders", "Run rules on subfolder contents"),
        ("continue_matching", "Continue matching rules"),
        ("ignore", "Ignore (skip subsequent rules)"),
    ];

    pub fn default_for_kind(kind: &str) -> Self {
        match kind {
            "move" => Self::Move {
                destination: dirs::document_dir().unwrap_or_else(|| PathBuf::from("~/Documents")),
                collision: CollisionPolicy::Rename,
            },
            "copy" => Self::Copy {
                destination: dirs::document_dir().unwrap_or_else(|| PathBuf::from("~/Documents")),
                collision: CollisionPolicy::Rename,
            },
            "rename" => Self::Rename {
                pattern: "{date_modified:%Y-%m-%d}_{name}.{ext}".into(),
                collision: CollisionPolicy::Rename,
            },
            "sort_into_subfolder" => Self::SortIntoSubfolder {
                pattern: "{date_modified:%Y}/{date_modified:%m}".into(),
                collision: CollisionPolicy::Rename,
            },
            "move_to_trash" => Self::MoveToTrash,
            "add_tags" => Self::AddTags {
                tags: vec!["Sorted".into()],
            },
            "remove_tags" => Self::RemoveTags {
                tags: vec!["Inbox".into()],
            },
            "set_comment" => Self::SetComment {
                comment: "Organized by Filbert".into(),
            },
            "archive" => Self::Archive {
                format: ArchiveFormat::Zip,
                remove_original: false,
            },
            "unarchive" => Self::Unarchive {
                remove_archive: false,
            },
            "set_locked" => Self::SetLocked { locked: true },
            "run_shell_script" => Self::RunShellScript {
                command: "echo \"Matched $FILBERT_FILE\"".into(),
            },
            "open_with_default" => Self::OpenWithDefault,
            "open_with_app" => Self::OpenWithApp {
                app: "xdg-open".into(),
            },
            "notify" => Self::Notify {
                title: "Filbert".into(),
                body: "Processed {fullname} ({rule})".into(),
            },
            "pause" => Self::Pause { millis: 1000 },
            "descend_subfolders" => Self::DescendSubfolders,
            "continue_matching" => Self::ContinueMatching,
            "ignore" => Self::Ignore,
            _ => Self::Notify {
                title: "Filbert".into(),
                body: "Processed {fullname}".into(),
            },
        }
    }

    pub fn summary(&self) -> String {
        match self {
            Self::Move { destination, .. } => format!("Move → {}", abbreviate_path(destination)),
            Self::Copy { destination, .. } => format!("Copy → {}", abbreviate_path(destination)),
            Self::Rename { pattern, .. } => format!("Rename → {pattern}"),
            Self::SortIntoSubfolder { pattern, .. } => format!("Sort into subfolder → {pattern}"),
            Self::MoveToTrash => "Move to Trash".into(),
            Self::AddTags { tags } => format!("Add tags: {}", tags.join(", ")),
            Self::RemoveTags { tags } => format!("Remove tags: {}", tags.join(", ")),
            Self::SetComment { comment } => format!("Set comment: {comment}"),
            Self::Archive {
                format,
                remove_original,
            } => {
                if *remove_original {
                    format!("Archive ({}, remove original)", format.label())
                } else {
                    format!("Archive ({})", format.label())
                }
            }
            Self::Unarchive { remove_archive } => {
                if *remove_archive {
                    "Unarchive (trash archive)".into()
                } else {
                    "Unarchive".into()
                }
            }
            Self::SetLocked { locked } => {
                if *locked {
                    "Lock file (read-only)".into()
                } else {
                    "Unlock file (writable)".into()
                }
            }
            Self::RunShellScript { command } => {
                let first = command.lines().next().unwrap_or("");
                format!("Run script: {first}")
            }
            Self::OpenWithDefault => "Open with default app".into(),
            Self::OpenWithApp { app } => format!("Open with {app}"),
            Self::Notify { title, .. } => format!("Notify: {title}"),
            Self::Pause { millis } => format!("Pause {millis} ms"),
            Self::DescendSubfolders => "Run rules on subfolder contents".into(),
            Self::ContinueMatching => "Continue matching rules".into(),
            Self::Ignore => "Ignore file".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TrashConfig {
    pub enabled: bool,
    pub max_age_enabled: bool,
    pub max_age_days: u32,
    pub max_size_enabled: bool,
    pub max_size_mb: u64,
    /// Check interval in minutes when daemon runs periodic sweeps.
    pub check_interval_mins: u64,
    /// Send a desktop notification when items are permanently purged.
    pub notify_on_purge: bool,
    pub last_sweep_at: Option<Timestamp>,
}

impl Default for TrashConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_age_enabled: true,
            max_age_days: 30,
            max_size_enabled: false,
            max_size_mb: 5120,
            check_interval_mins: 60,
            notify_on_purge: true,
            last_sweep_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSweepConfig {
    /// Periodically detect newly uninstalled Flatpaks/RPMs/AppImages and notify.
    pub enabled: bool,
    pub scan_flatpak: bool,
    pub scan_rpm: bool,
    pub scan_appimage: bool,
    pub scan_xdg_orphans: bool,
    /// Extra directories to scan for AppImages (defaults to ~/Applications, ~/Downloads).
    pub appimage_dirs: Vec<PathBuf>,
    pub check_interval_mins: u64,
    pub notify_on_detect: bool,
    /// App names/IDs the user explicitly chose to ignore in App Sweep.
    pub ignored_ids: Vec<String>,
}

impl Default for AppSweepConfig {
    fn default() -> Self {
        let mut appimage_dirs = Vec::new();
        if let Some(home) = dirs::home_dir() {
            appimage_dirs.push(home.join("Applications"));
            appimage_dirs.push(home.join(".local/bin"));
        }
        Self {
            enabled: true,
            scan_flatpak: true,
            scan_rpm: true,
            scan_appimage: true,
            scan_xdg_orphans: false,
            appimage_dirs,
            check_interval_mins: 30,
            notify_on_detect: true,
            ignored_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RuleTemplate {
    pub name: &'static str,
    pub summary: &'static str,
    pub build: fn() -> Rule,
}

pub fn builtin_templates() -> Vec<RuleTemplate> {
    vec![
        RuleTemplate {
            name: "Trash Old eBay / Shipping Labels",
            summary: "Move 4×6 or eBay shipping label PDFs older than 24 hours to Trash (works offline)",
            build: || Rule {
                id: Uuid::new_v4().to_string(),
                name: "Trash Old eBay Shipping Labels".into(),
                enabled: false,
                description: "Catches 4×6 thermal shipping labels, eBay PDFs, and downloads from ebay.com older than 24 hours.".into(),
                max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                root_group: ConditionGroup::new(
                    MatchMode::All,
                    vec![
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Kind,
                            Operator::Is,
                            "pdf",
                        )),
                        ConditionNode::Group(ConditionGroup::new(
                            MatchMode::Any,
                            vec![
                                ConditionNode::Leaf(Condition::new(
                                    ConditionTarget::PdfMetadata,
                                    Operator::Contains,
                                    "4x6 shipping label",
                                )),
                                ConditionNode::Leaf(Condition::new(
                                    ConditionTarget::PdfMetadata,
                                    Operator::Contains,
                                    "eBay",
                                )),
                                ConditionNode::Leaf(Condition::new(
                                    ConditionTarget::SourceUrl,
                                    Operator::Contains,
                                    "ebay.com",
                                )),
                            ],
                        )),
                        ConditionNode::Leaf(Condition::with_time(
                            ConditionTarget::DateModified,
                            Operator::OlderThan,
                            "24",
                            TimeUnit::Hours,
                        )),
                    ],
                ),
                actions: vec![Action::MoveToTrash],
            },
        },
        RuleTemplate {
            name: "Trash Old eBay Labels (AI Smart Match)",
            summary: "Use local Ollama AI vision to recognize any rasterized/UUID eBay label PDF older than 24h",
            build: || Rule {
                id: Uuid::new_v4().to_string(),
                name: "Trash Old eBay Labels (AI)".into(),
                enabled: false,
                description: "Uses local Ollama vision to catch UUID-named or scanned eBay/USPS shipping label PDFs older than 24 hours.".into(),
                max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                root_group: ConditionGroup::new(
                    MatchMode::All,
                    vec![
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Kind,
                            Operator::Is,
                            "pdf",
                        )),
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::AiSmartMatch,
                            Operator::Matches,
                            "eBay shipping label",
                        )),
                        ConditionNode::Leaf(Condition::with_time(
                            ConditionTarget::DateModified,
                            Operator::OlderThan,
                            "24",
                            TimeUnit::Hours,
                        )),
                    ],
                ),
                actions: vec![Action::MoveToTrash],
            },
        },
        RuleTemplate {
            name: "Ignore Incomplete Downloads",
            summary: "Skip .part, .crdownload, and .tmp files before other rules run",
            build: || Rule {
                id: Uuid::new_v4().to_string(),
                name: "Ignore Incomplete Downloads".into(),
                enabled: true,
                description: "Prevents other rules from touching active browser downloads.".into(),
                max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                root_group: ConditionGroup::new(
                    MatchMode::Any,
                    vec![
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Extension,
                            Operator::Is,
                            "part",
                        )),
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Extension,
                            Operator::Is,
                            "crdownload",
                        )),
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Extension,
                            Operator::Is,
                            "tmp",
                        )),
                    ],
                ),
                actions: vec![Action::Ignore],
            },
        },
        RuleTemplate {
            name: "Sort Images by Year / Month",
            summary: "File PNG, JPG, WebP, and HEIC images into Pictures/YYYY/MM",
            build: || {
                let pictures = dirs::picture_dir()
                    .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Pictures"));
                Rule {
                    id: Uuid::new_v4().to_string(),
                    name: "Sort Images by Year / Month".into(),
                    enabled: true,
                    description: "Moves images into Pictures organized by modification date.".into(),
                    max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                    root_group: ConditionGroup::new(
                        MatchMode::All,
                        vec![ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Kind,
                            Operator::Is,
                            "image",
                        ))],
                    ),
                    actions: vec![
                        Action::Move {
                            destination: pictures,
                            collision: CollisionPolicy::TrashIfDuplicate,
                        },
                        Action::SortIntoSubfolder {
                            pattern: "{date_modified:%Y}/{date_modified:%m}".into(),
                            collision: CollisionPolicy::Rename,
                        },
                    ],
                }
            },
        },
        RuleTemplate {
            name: "Trash Old Installers",
            summary: "Move .rpm, .flatpak, .AppImage, and .iso installers older than 14 days to Trash",
            build: || Rule {
                id: Uuid::new_v4().to_string(),
                name: "Trash Old Installers".into(),
                enabled: true,
                description: "Keeps Downloads tidy by trashing stale installers.".into(),
                max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                root_group: ConditionGroup::new(
                    MatchMode::All,
                    vec![
                        ConditionNode::Group(ConditionGroup::new(
                            MatchMode::Any,
                            vec![
                                ConditionNode::Leaf(Condition::new(
                                    ConditionTarget::Kind,
                                    Operator::Is,
                                    "installer",
                                )),
                                ConditionNode::Leaf(Condition::new(
                                    ConditionTarget::Kind,
                                    Operator::Is,
                                    "disk_image",
                                )),
                            ],
                        )),
                        ConditionNode::Leaf(Condition::with_time(
                            ConditionTarget::DateModified,
                            Operator::OlderThan,
                            "14",
                            TimeUnit::Days,
                        )),
                    ],
                ),
                actions: vec![
                    Action::Notify {
                        title: "Filbert cleaned installer".into(),
                        body: "Moved {fullname} to Trash".into(),
                    },
                    Action::MoveToTrash,
                ],
            },
        },
        RuleTemplate {
            name: "File Invoices & Receipts",
            summary: "Match PDFs containing 'invoice' or 'receipt', rename by date, and file",
            build: || {
                let docs = dirs::document_dir()
                    .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Documents"));
                Rule {
                    id: Uuid::new_v4().to_string(),
                    name: "File Invoices & Receipts".into(),
                    enabled: true,
                    description: "Detects invoice/receipt PDFs and archives them under Documents/Finance/YYYY.".into(),
                    max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                    root_group: ConditionGroup::new(
                        MatchMode::All,
                        vec![
                            ConditionNode::Leaf(Condition::new(
                                ConditionTarget::Extension,
                                Operator::Is,
                                "pdf",
                            )),
                            ConditionNode::Group(ConditionGroup::new(
                                MatchMode::Any,
                                vec![
                                    ConditionNode::Leaf(Condition::new(
                                        ConditionTarget::Name,
                                        Operator::Contains,
                                        "invoice",
                                    )),
                                    ConditionNode::Leaf(Condition::new(
                                        ConditionTarget::Name,
                                        Operator::Contains,
                                        "receipt",
                                    )),
                                    ConditionNode::Leaf(Condition::new(
                                        ConditionTarget::Contents,
                                        Operator::Contains,
                                        "invoice",
                                    )),
                                ],
                            )),
                        ],
                    ),
                    actions: vec![
                        Action::Rename {
                            pattern: "{date_modified:%Y-%m-%d}_{name|slug}.{ext}".into(),
                            collision: CollisionPolicy::Rename,
                        },
                        Action::AddTags {
                            tags: vec!["Finance".into()],
                        },
                        Action::Move {
                            destination: docs.join("Finance"),
                            collision: CollisionPolicy::Rename,
                        },
                        Action::SortIntoSubfolder {
                            pattern: "{date_modified:%Y}".into(),
                            collision: CollisionPolicy::Rename,
                        },
                    ],
                }
            },
        },
        RuleTemplate {
            name: "Sort Videos into Videos",
            summary: "Move downloaded MP4, MKV, MOV, and WebM files into ~/Videos",
            build: || {
                let videos = dirs::video_dir()
                    .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Videos"));
                Rule {
                    id: Uuid::new_v4().to_string(),
                    name: "Sort Videos into Videos".into(),
                    enabled: true,
                    description: "Automatically moves finished video files to your Videos folder.".into(),
                    max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                    root_group: ConditionGroup::new(
                        MatchMode::All,
                        vec![
                            ConditionNode::Leaf(Condition::new(
                                ConditionTarget::Kind,
                                Operator::Is,
                                "video",
                            )),
                            ConditionNode::Leaf(Condition::with_size(
                                ConditionTarget::Size,
                                Operator::GreaterThan,
                                "5",
                                SizeUnit::Megabytes,
                            )),
                        ],
                    ),
                    actions: vec![Action::Move {
                        destination: videos,
                        collision: CollisionPolicy::TrashIfDuplicate,
                    }],
                }
            },
        },
        RuleTemplate {
            name: "Auto-Extract Archives",
            summary: "Extract .zip and .tar.gz archives and move the archive to Trash",
            build: || Rule {
                id: Uuid::new_v4().to_string(),
                name: "Auto-Extract Archives".into(),
                enabled: false,
                description: "Disabled by default — enable if you want archives extracted automatically.".into(),
                max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                root_group: ConditionGroup::new(
                    MatchMode::All,
                    vec![ConditionNode::Leaf(Condition::new(
                        ConditionTarget::Kind,
                        Operator::Is,
                        "archive",
                    ))],
                ),
                actions: vec![Action::Unarchive {
                    remove_archive: true,
                }],
            },
        },
        RuleTemplate {
            name: "Archive Stale Screenshots",
            summary: "Compress screenshot PNGs older than 30 days into dated zip files",
            build: || Rule {
                id: Uuid::new_v4().to_string(),
                name: "Archive Stale Screenshots".into(),
                enabled: false,
                description: "Compresses older Screenshot files to save space.".into(),
                max_subfolder_depth: 2,
                origin: RuleOrigin::User,
                ai_confirmed: false,
                ai_smart_match_allow_cloud: false,
                scope: RuleScope::AllWatched,
                root_group: ConditionGroup::new(
                    MatchMode::All,
                    vec![
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Name,
                            Operator::StartsWith,
                            "Screenshot",
                        )),
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Extension,
                            Operator::Is,
                            "png",
                        )),
                        ConditionNode::Leaf(Condition::with_time(
                            ConditionTarget::DateModified,
                            Operator::OlderThan,
                            "30",
                            TimeUnit::Days,
                        )),
                    ],
                ),
                actions: vec![Action::Archive {
                    format: ArchiveFormat::Zip,
                    remove_original: true,
                }],
            },
        },
    ]
}

fn default_starter_rules() -> Vec<Rule> {
    let mut rules = Vec::new();
    for tpl in builtin_templates().into_iter().take(4) {
        let mut r = (tpl.build)();
        // Start starter rules disabled except "Ignore Incomplete Downloads" so a user never
        // gets surprised by files moving the second they install!
        if r.name != "Ignore Incomplete Downloads" {
            r.enabled = false;
        }
        rules.push(r);
    }
    rules
}

pub fn abbreviate_path(path: &std::path::Path) -> String {
    if let Some(home) = dirs::home_dir() {
        if let Ok(rel) = path.strip_prefix(&home) {
            let rel_str = rel.to_string_lossy();
            if rel_str.is_empty() {
                return "~".into();
            }
            return format!("~/{rel_str}");
        }
    }
    path.to_string_lossy().to_string()
}

fn default_true() -> bool {
    true
}

fn default_max_depth() -> u32 {
    3
}
