use crate::actions::{execute_actions, ActionExecContext};
use crate::config::{
    Condition, ConditionGroup, ConditionNode, ConditionTarget, Config, FolderWatch, MatchMode,
    Operator, Rule,
};
use crate::metadata::FileMetadata;
use crate::pattern::{match_pattern, matches_glob};
use crate::store::{ActivityEntry, ActivityStatus, AppState};
use crate::trash::TrashPaths;
use jiff::civil::Date as CivilDate;
use jiff::tz::TimeZone;
use jiff::Timestamp;
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConditionTrace {
    pub description: String,
    pub matched: bool,
    pub actual: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleTrace {
    pub rule_id: String,
    pub rule_name: String,
    pub enabled: bool,
    pub matched: bool,
    pub conditions: Vec<ConditionTrace>,
    pub captures: HashMap<String, String>,
    pub action_summaries: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEvaluation {
    pub file_path: PathBuf,
    pub file_name: String,
    pub matched_rule_name: Option<String>,
    pub ignored: bool,
    pub rules: Vec<RuleTrace>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderPreview {
    pub folder_id: String,
    pub folder_name: String,
    pub folder_path: PathBuf,
    pub files: Vec<FileEvaluation>,
    pub matched_count: usize,
    pub skipped_ignored_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluationResult {
    pub matched: bool,
    pub traces: Vec<ConditionTrace>,
    pub captures: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderRunReport {
    pub folder_id: String,
    pub folder_name: String,
    pub scanned_files: usize,
    pub matched_files: usize,
    pub actions_executed: usize,
    pub errors: usize,
    #[serde(default)]
    pub settling_files: usize,
}

/// Evaluate a single rule against `meta`, returning condition traces and extracted captures.
pub fn evaluate_rule(
    rule: &Rule,
    meta: &FileMetadata,
    last_matched: Option<Timestamp>,
    text_cache: &mut Option<Option<String>>,
) -> EvaluationResult {
    evaluate_rule_safe(rule, meta, last_matched, text_cache, true)
}

/// Evaluate a rule with explicit control over whether `PassesShellScript` conditions
/// are permitted to spawn a shell. AI dry-run previews always pass `allow_shell = false`.
pub fn evaluate_rule_safe(
    rule: &Rule,
    meta: &FileMetadata,
    last_matched: Option<Timestamp>,
    text_cache: &mut Option<Option<String>>,
    allow_shell: bool,
) -> EvaluationResult {
    let mut captures = HashMap::new();
    let mut traces = Vec::new();
    let matched = eval_group(
        &rule.root_group,
        meta,
        last_matched,
        text_cache,
        allow_shell,
        &mut captures,
        &mut traces,
    );
    EvaluationResult {
        matched,
        traces,
        captures,
    }
}

fn eval_group(
    group: &ConditionGroup,
    meta: &FileMetadata,
    last_matched: Option<Timestamp>,
    text_cache: &mut Option<Option<String>>,
    allow_shell: bool,
    captures: &mut HashMap<String, String>,
    traces: &mut Vec<ConditionTrace>,
) -> bool {
    if group.items.is_empty() {
        return false;
    }
    let mut results = Vec::with_capacity(group.items.len());
    for node in &group.items {
        let mut local_caps = HashMap::new();
        let ok = match node {
            ConditionNode::Leaf(cond) => {
                let tr = eval_condition(
                    cond,
                    meta,
                    last_matched,
                    text_cache,
                    allow_shell,
                    &mut local_caps,
                );
                let ok = tr.matched;
                traces.push(tr);
                ok
            }
            ConditionNode::Group(sub) => {
                let mut sub_traces = Vec::new();
                let ok = eval_group(
                    sub,
                    meta,
                    last_matched,
                    text_cache,
                    allow_shell,
                    &mut local_caps,
                    &mut sub_traces,
                );
                traces.push(ConditionTrace {
                    description: format!("{} of nested group ({} items)", sub.mode.label(), sub.items.len()),
                    matched: ok,
                    actual: if ok { "group matched".into() } else { "group did not match".into() },
                    error: None,
                });
                traces.extend(sub_traces);
                ok
            }
        };
        if ok && group.mode != MatchMode::None {
            captures.extend(local_caps);
        }
        results.push(ok);
    }

    match group.mode {
        MatchMode::All => results.into_iter().all(|r| r),
        MatchMode::Any => results.into_iter().any(|r| r),
        MatchMode::None => results.into_iter().all(|r| !r),
    }
}

fn format_condition_description(cond: &Condition) -> String {
    if !cond.operator.needs_value() {
        return format!("{} {}", cond.target.label(), cond.operator.label());
    }
    match cond.target {
        ConditionTarget::Kind => {
            let want = cond.value.trim().to_lowercase();
            let label = crate::metadata::FileKind::ALL
                .iter()
                .find(|k| k.key() == want || k.label().eq_ignore_ascii_case(&want))
                .map(|k| k.label())
                .unwrap_or(cond.value.trim());
            format!("{} {} {label}", cond.target.label(), cond.operator.label())
        }
        ConditionTarget::Size => format!(
            "{} {} {} {}",
            cond.target.label(),
            cond.operator.label(),
            cond.value.trim(),
            cond.size_unit.label()
        ),
        ConditionTarget::DateAdded
        | ConditionTarget::DateModified
        | ConditionTarget::DateAccessed
        | ConditionTarget::DateLastMatched
            if matches!(
                cond.operator,
                Operator::OlderThan | Operator::NewerThan | Operator::InTheLast
            ) =>
        {
            format!(
                "{} {} {} {}",
                cond.target.label(),
                cond.operator.label(),
                cond.value.trim(),
                cond.time_unit.label()
            )
        }
        ConditionTarget::SubfileCount => format!(
            "{} {} {}",
            cond.target.label(),
            cond.operator.label(),
            cond.value.trim()
        ),
        _ => format!(
            "{} {} \"{}\"",
            cond.target.label(),
            cond.operator.label(),
            cond.value
        ),
    }
}

fn eval_condition(
    cond: &Condition,
    meta: &FileMetadata,
    last_matched: Option<Timestamp>,
    text_cache: &mut Option<Option<String>>,
    allow_shell: bool,
    captures: &mut HashMap<String, String>,
) -> ConditionTrace {
    let desc = format_condition_description(cond);

    let (matched, actual, error) = match cond.target {
        ConditionTarget::Name => eval_string_condition(
            &meta.stem,
            cond.operator,
            &cond.value,
            cond.case_sensitive,
            true,
            captures,
        ),
        ConditionTarget::Extension => eval_string_condition(
            &meta.extension,
            cond.operator,
            &cond.value,
            cond.case_sensitive,
            true,
            captures,
        ),
        ConditionTarget::FullName => eval_string_condition(
            &meta.full_name,
            cond.operator,
            &cond.value,
            cond.case_sensitive,
            true,
            captures,
        ),
        ConditionTarget::Comment => eval_string_condition(
            &meta.comment,
            cond.operator,
            &cond.value,
            cond.case_sensitive,
            true,
            captures,
        ),
        ConditionTarget::SourceUrl => eval_string_condition(
            &meta.source_url,
            cond.operator,
            &cond.value,
            cond.case_sensitive,
            false,
            captures,
        ),
        ConditionTarget::Kind => {
            let actual = meta.kind.key();
            let want = cond.value.trim().to_lowercase();
            let ok = match cond.operator {
                Operator::Is => actual == want || meta.kind.label().to_lowercase() == want,
                Operator::IsNot => actual != want && meta.kind.label().to_lowercase() != want,
                _ => false,
            };
            (ok, meta.kind.label().to_string(), None)
        }
        ConditionTarget::Tags => {
            let joined = meta.tags.join(", ");
            let ok = match cond.operator {
                Operator::IsBlank => meta.tags.is_empty(),
                Operator::IsNotBlank => !meta.tags.is_empty(),
                Operator::Contains => meta
                    .tags
                    .iter()
                    .any(|t| compare_eq(t, &cond.value, cond.case_sensitive)),
                Operator::DoesNotContain => !meta
                    .tags
                    .iter()
                    .any(|t| compare_eq(t, &cond.value, cond.case_sensitive)),
                Operator::Is => compare_eq(&joined, &cond.value, cond.case_sensitive),
                Operator::IsNot => !compare_eq(&joined, &cond.value, cond.case_sensitive),
                _ => false,
            };
            (ok, if joined.is_empty() { "(none)".into() } else { joined }, None)
        }
        ConditionTarget::Contents => {
            let mut fail_reason: Option<&'static str> = None;
            if text_cache.is_none() {
                match meta.read_text_preview_detailed() {
                    Ok(txt) => *text_cache = Some(Some(txt)),
                    Err(reason) => {
                        *text_cache = Some(None);
                        fail_reason = Some(reason);
                    }
                }
            }
            let Some(Some(content)) = text_cache.as_ref() else {
                let reason = fail_reason.unwrap_or_else(|| {
                    meta.read_text_preview_detailed()
                        .err()
                        .unwrap_or("(unreadable or binary)")
                });
                return ConditionTrace {
                    description: desc,
                    matched: false,
                    actual: reason.into(),
                    error: None,
                };
            };
            eval_string_condition(
                content,
                cond.operator,
                &cond.value,
                cond.case_sensitive,
                false,
                captures,
            )
        }
        ConditionTarget::Size => {
            let Ok(num) = cond.value.trim().parse::<f64>() else {
                return ConditionTrace {
                    description: desc,
                    matched: false,
                    actual: crate::metadata::format_bytes(meta.size),
                    error: Some("Invalid numeric size".into()),
                };
            };
            let threshold = (num * cond.size_unit.multiplier() as f64) as u64;
            let ok = match cond.operator {
                Operator::GreaterThan => meta.size > threshold,
                Operator::LessThan => meta.size < threshold,
                Operator::Equals => meta.size == threshold,
                _ => false,
            };
            (ok, crate::metadata::format_bytes(meta.size), None)
        }
        ConditionTarget::SubfileCount => {
            let actual = meta.subfile_count.unwrap_or(0);
            let Ok(threshold) = cond.value.trim().parse::<u64>() else {
                return ConditionTrace {
                    description: desc,
                    matched: false,
                    actual: actual.to_string(),
                    error: Some("Invalid count".into()),
                };
            };
            let ok = meta.is_dir
                && match cond.operator {
                    Operator::GreaterThan => actual > threshold,
                    Operator::LessThan => actual < threshold,
                    Operator::Equals => actual == threshold,
                    _ => false,
                };
            (
                ok,
                if meta.is_dir {
                    format!("{actual} items")
                } else {
                    "(not a folder)".into()
                },
                None,
            )
        }
        ConditionTarget::DateAdded => eval_date_condition(Some(meta.added), cond),
        ConditionTarget::DateModified => eval_date_condition(Some(meta.modified), cond),
        ConditionTarget::DateAccessed => eval_date_condition(Some(meta.accessed), cond),
        ConditionTarget::DateLastMatched => eval_date_condition(last_matched, cond),
        ConditionTarget::IsHidden => eval_bool(meta.is_hidden, cond.operator),
        ConditionTarget::IsLocked => eval_bool(meta.is_locked, cond.operator),
        ConditionTarget::IsDirectory => eval_bool(meta.is_dir, cond.operator),
        ConditionTarget::PassesShellScript => {
            if !allow_shell {
                (
                    false,
                    "(blocked in safe preview)".into(),
                    Some("Shell script conditions are disabled in safe preview mode".into()),
                )
            } else if cond.value.trim().is_empty() {
                (false, "(empty script)".into(), Some("Empty command".into()))
            } else {
                let mut cmd = Command::new("sh");
                cmd.arg("-c")
                    .arg(&cond.value)
                    .env("FILBERT_FILE", &meta.path)
                    .env("FILBERT_NAME", &meta.full_name)
                    .env("FILBERT_EXT", &meta.extension);
                match crate::metadata::run_command_with_timeout(
                    cmd,
                    std::time::Duration::from_secs(15),
                    64 * 1024,
                ) {
                    Ok(out) => {
                        let code = out.status.code().unwrap_or(-1);
                        let ok = match cond.operator {
                            Operator::ExitsZero => out.status.success(),
                            Operator::ExitsNonZero => !out.status.success(),
                            _ => false,
                        };
                        (ok, format!("exit {code}"), None)
                    }
                    Err(e) => (false, "error".into(), Some(e.to_string())),
                }
            }
        }
    };

    ConditionTrace {
        description: desc,
        matched,
        actual,
        error,
    }
}

fn eval_bool(val: bool, op: Operator) -> (bool, String, Option<String>) {
    let ok = match op {
        Operator::IsTrue => val,
        Operator::IsFalse => !val,
        _ => false,
    };
    (ok, val.to_string(), None)
}

fn eval_date_condition(dt: Option<Timestamp>, cond: &Condition) -> (bool, String, Option<String>) {
    let tz = TimeZone::system();
    let actual_str = dt
        .map(|d| d.to_zoned_datetime(tz.clone()).strftime("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "(never)".into());

    match cond.operator {
        Operator::IsBlank => return (dt.is_none(), actual_str, None),
        Operator::IsNotBlank => return (dt.is_some(), actual_str, None),
        _ => {}
    }

    let Some(target_dt) = dt else {
        return (false, actual_str, None);
    };

    let now = Timestamp::now();
    match cond.operator {
        Operator::OlderThan => {
            let Ok(n) = cond.value.trim().parse::<u64>() else {
                return (false, actual_str, Some("Expected a whole number".into()));
            };
            let cutoff = cond.time_unit.to_seconds(n);
            let age = now.duration_since(target_dt).as_secs();
            (age >= cutoff, actual_str, None)
        }
        Operator::NewerThan | Operator::InTheLast => {
            let Ok(n) = cond.value.trim().parse::<u64>() else {
                return (false, actual_str, Some("Expected a whole number".into()));
            };
            let cutoff = cond.time_unit.to_seconds(n);
            let age = now.duration_since(target_dt).as_secs();
            (age <= cutoff, actual_str, None)
        }
        Operator::IsToday => {
            let today = now.to_zoned_datetime(tz.clone()).date();
            let d = target_dt.to_zoned_datetime(tz).date();
            (d == today, actual_str, None)
        }
        Operator::Before => match CivilDate::strptime("%Y-%m-%d", cond.value.trim()) {
            Ok(ref_date) => (target_dt.to_zoned_datetime(tz).date() < ref_date, actual_str, None),
            Err(_) => (false, actual_str, Some("Use YYYY-MM-DD".into())),
        },
        Operator::After => match CivilDate::strptime("%Y-%m-%d", cond.value.trim()) {
            Ok(ref_date) => (target_dt.to_zoned_datetime(tz).date() > ref_date, actual_str, None),
            Err(_) => (false, actual_str, Some("Use YYYY-MM-DD".into())),
        },
        _ => (false, actual_str, None),
    }
}

fn eval_string_condition(
    actual: &str,
    op: Operator,
    value: &str,
    case_sensitive: bool,
    anchored_pattern: bool,
    captures: &mut HashMap<String, String>,
) -> (bool, String, Option<String>) {
    // Collapse newlines/tabs/runs of whitespace so multi-line file contents render cleanly
    // on a single compact line in Live Rule Preview.
    let mut collapsed = String::with_capacity(64);
    let mut prev_ws = false;
    let mut char_count = 0usize;
    let mut truncated = false;
    for ch in actual.trim().chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                if char_count >= 60 {
                    truncated = true;
                    break;
                }
                collapsed.push(' ');
                char_count += 1;
                prev_ws = true;
            }
        } else {
            if char_count >= 60 {
                truncated = true;
                break;
            }
            collapsed.push(ch);
            char_count += 1;
            prev_ws = false;
        }
    }
    let preview = if truncated {
        format!("{}…", collapsed.trim_end())
    } else {
        collapsed
    };

    let (ok, err) = match op {
        Operator::IsBlank => (actual.trim().is_empty(), None),
        Operator::IsNotBlank => (!actual.trim().is_empty(), None),
        Operator::Is => (compare_eq(actual, value, case_sensitive), None),
        Operator::IsNot => (!compare_eq(actual, value, case_sensitive), None),
        Operator::Contains => (contains_cmp(actual, value, case_sensitive), None),
        Operator::DoesNotContain => (!contains_cmp(actual, value, case_sensitive), None),
        Operator::StartsWith => (
            if case_sensitive {
                actual.starts_with(value)
            } else {
                actual.to_lowercase().starts_with(&value.to_lowercase())
            },
            None,
        ),
        Operator::EndsWith => (
            if case_sensitive {
                actual.ends_with(value)
            } else {
                actual.to_lowercase().ends_with(&value.to_lowercase())
            },
            None,
        ),
        Operator::Matches | Operator::ContainsMatch => {
            let anchored = anchored_pattern && op == Operator::Matches;
            match match_pattern(value, actual, case_sensitive, anchored) {
                Ok(Some(caps)) => {
                    captures.extend(caps);
                    (true, None)
                }
                Ok(None) => (false, None),
                Err(e) => (false, Some(e)),
            }
        }
        Operator::DoesNotMatch | Operator::DoesNotContainMatch => {
            let anchored = anchored_pattern && op == Operator::DoesNotMatch;
            match match_pattern(value, actual, case_sensitive, anchored) {
                Ok(Some(_)) => (false, None),
                Ok(None) => (true, None),
                Err(e) => (false, Some(e)),
            }
        }
        Operator::MatchesRegex => match RegexBuilder::new(value)
            .case_insensitive(!case_sensitive)
            .size_limit(crate::pattern::REGEX_SIZE_LIMIT)
            .dfa_size_limit(crate::pattern::REGEX_SIZE_LIMIT)
            .build()
        {
            Ok(re) => {
                if let Some(caps) = re.captures(actual) {
                    for name in re.capture_names().flatten() {
                        if let Some(m) = caps.name(name) {
                            captures.insert(name.to_string(), m.as_str().to_string());
                        }
                    }
                    (true, None)
                } else {
                    (false, None)
                }
            }
            Err(e) => (false, Some(e.to_string())),
        },
        _ => (false, None),
    };

    (ok, preview, err)
}

fn compare_eq(a: &str, b: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        a == b
    } else {
        a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
    }
}

fn contains_cmp(haystack: &str, needle: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        haystack.contains(needle)
    } else {
        haystack.to_lowercase().contains(&needle.to_lowercase())
    }
}

pub fn is_globally_ignored(path: &Path, ignore_patterns: &[String]) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return true;
    };
    ignore_patterns.iter().any(|g| matches_glob(g, name))
}

/// Dry-run preview of every entry in a watched folder against all its rules.
pub fn preview_folder(
    folder: &FolderWatch,
    config: &Config,
    state: &AppState,
) -> FolderPreview {
    let mut files = Vec::new();
    let mut matched_count = 0usize;
    let mut skipped_ignored_count = 0usize;

    if let Ok(entries) = fs::read_dir(&folder.path) {
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        paths.sort();

        for p in paths {
            if is_globally_ignored(&p, &config.settings.ignore_patterns) {
                skipped_ignored_count += 1;
                continue;
            }
            let Ok(meta) = FileMetadata::from_path(&p) else {
                continue;
            };
            let last_matched = state.last_matched_for(&p);
            let mut text_cache = None;
            let mut traces = Vec::new();
            let mut matched_rule = None;
            let mut ignored = false;

            for rule in &folder.rules {
                let eval = evaluate_rule(rule, &meta, last_matched, &mut text_cache);
                let summaries: Vec<String> = rule.actions.iter().map(|a| a.summary()).collect();
                let is_match = rule.enabled && eval.matched && matched_rule.is_none() && !ignored;
                traces.push(RuleTrace {
                    rule_id: rule.id.clone(),
                    rule_name: rule.name.clone(),
                    enabled: rule.enabled,
                    matched: eval.matched,
                    conditions: eval.traces,
                    captures: eval.captures,
                    action_summaries: summaries,
                });
                if is_match {
                    if rule
                        .actions
                        .iter()
                        .any(|a| matches!(a, crate::config::Action::Ignore))
                    {
                        ignored = true;
                        matched_rule = Some(rule.name.clone());
                    } else if !rule
                        .actions
                        .iter()
                        .any(|a| matches!(a, crate::config::Action::ContinueMatching))
                    {
                        matched_rule = Some(rule.name.clone());
                        matched_count += 1;
                    }
                }
            }

            files.push(FileEvaluation {
                file_path: p,
                file_name: meta.full_name,
                matched_rule_name: matched_rule,
                ignored,
                rules: traces,
            });
        }
    }

    FolderPreview {
        folder_id: folder.id.clone(),
        folder_name: folder.name.clone(),
        folder_path: folder.path.clone(),
        files,
        matched_count,
        skipped_ignored_count,
    }
}

/// Execute all enabled rules for a single watched folder, updating `state` with activity & undo info.
/// Execute all enabled rules for a single watched folder immediately (used by `RunNow` and CLI `--once`).
pub fn run_folder(
    folder: &FolderWatch,
    config: &Config,
    state: &mut AppState,
    trash: &TrashPaths,
) -> FolderRunReport {
    run_folder_settled(folder, config, state, trash, false)
}

/// Execute all enabled rules for a watched folder, optionally deferring files whose `mtime`
/// is newer than `config.settings.settle_delay_ms` so active non-browser writes (`scp`, `rsync`,
/// screen recordings) are not moved mid-write during background daemon sweeps.
pub fn run_folder_settled(
    folder: &FolderWatch,
    config: &Config,
    state: &mut AppState,
    trash: &TrashPaths,
    enforce_settle: bool,
) -> FolderRunReport {
    run_folder_at_depth(folder, &folder.path, 0, 3, config, state, trash, enforce_settle)
}

fn is_file_still_settling(path: &Path, settle_delay_ms: u64) -> bool {
    if settle_delay_ms == 0 {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.is_dir() {
        return false;
    }
    let Ok(modified) = meta.modified() else {
        return false;
    };
    match std::time::SystemTime::now().duration_since(modified) {
        Ok(age) => age < std::time::Duration::from_millis(settle_delay_ms),
        // Clock skew slightly in the future: treat as settled rather than stalling forever.
        Err(_) => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_folder_at_depth(
    folder: &FolderWatch,
    dir: &Path,
    depth: u32,
    max_depth: u32,
    config: &Config,
    state: &mut AppState,
    trash: &TrashPaths,
    enforce_settle: bool,
) -> FolderRunReport {
    let mut report = FolderRunReport {
        folder_id: folder.id.clone(),
        folder_name: folder.name.clone(),
        scanned_files: 0,
        matched_files: 0,
        actions_executed: 0,
        errors: 0,
        settling_files: 0,
    };

    if !dir.is_dir() {
        return report;
    }

    let Ok(entries) = fs::read_dir(dir) else {
        return report;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
    paths.sort();

    for path in paths {
        if is_globally_ignored(&path, &config.settings.ignore_patterns) {
            continue;
        }
        if enforce_settle && is_file_still_settling(&path, config.settings.settle_delay_ms) {
            report.settling_files += 1;
            continue;
        }
        report.scanned_files += 1;
        let outcome = process_single_path(
            folder,
            &path,
            depth,
            max_depth,
            config,
            state,
            trash,
            enforce_settle,
        );
        report.scanned_files += outcome.scanned_files;
        report.matched_files += outcome.matched_files;
        report.actions_executed += outcome.actions_executed;
        report.errors += outcome.errors;
        report.settling_files += outcome.settling_files;
    }

    report
}

#[allow(clippy::too_many_arguments)]
fn process_single_path(
    folder: &FolderWatch,
    initial_path: &Path,
    depth: u32,
    max_depth: u32,
    config: &Config,
    state: &mut AppState,
    trash: &TrashPaths,
    enforce_settle: bool,
) -> FolderRunReport {
    let mut report = FolderRunReport {
        folder_id: folder.id.clone(),
        folder_name: folder.name.clone(),
        scanned_files: 0,
        matched_files: 0,
        actions_executed: 0,
        errors: 0,
        settling_files: 0,
    };

    let mut current_path = initial_path.to_path_buf();

    for rule in &folder.rules {
        if !rule.enabled || rule.actions.is_empty() {
            continue;
        }
        let Ok(meta) = FileMetadata::from_path(&current_path) else {
            break;
        };
        let last_matched = state.last_matched_for(&current_path);
        let mut text_cache = None;
        let eval = evaluate_rule(rule, &meta, last_matched, &mut text_cache);
        if !eval.matched {
            continue;
        }

        report.matched_files += 1;
        let counter = state.next_counter(&folder.id);
        let exec_ctx = ActionExecContext {
            rule_name: &rule.name,
            folder_name: &folder.name,
            captures: &eval.captures,
            counter,
            trash,
            notifications_enabled: config.settings.notifications_enabled,
        };
        let outcome = execute_actions(&rule.actions, &current_path, &exec_ctx);

        let status = if outcome.error.is_some() {
            report.errors += 1;
            ActivityStatus::Error
        } else if outcome.ignored {
            ActivityStatus::Ignored
        } else if outcome.skipped {
            ActivityStatus::Skipped
        } else {
            report.actions_executed += 1;
            ActivityStatus::Success
        };

        if !outcome.ignored {
            state.bump_rule_match(&rule.id, &outcome.final_path);
            state.record_activity(
                ActivityEntry {
                    id: Uuid::new_v4().to_string(),
                    timestamp: Timestamp::now(),
                    folder_name: folder.name.clone(),
                    rule_id: rule.id.clone(),
                    rule_name: rule.name.clone(),
                    file_path: current_path.clone(),
                    summary: outcome.summaries.join(" • "),
                    status,
                    error: outcome.error.clone(),
                    undo_records: outcome.undo_records,
                },
                config.settings.max_activity_entries,
            );
        }

        // Never follow a directory symlink when descending into subfolders.
        let is_real_dir = fs::symlink_metadata(&outcome.final_path)
            .map(|m| m.is_dir() && !m.file_type().is_symlink())
            .unwrap_or(false);

        if outcome.descend_subfolders
            && is_real_dir
            && depth < max_depth.min(rule.max_subfolder_depth)
        {
            let sub = run_folder_at_depth(
                folder,
                &outcome.final_path,
                depth + 1,
                rule.max_subfolder_depth,
                config,
                state,
                trash,
                enforce_settle,
            );
            report.scanned_files += sub.scanned_files;
            report.matched_files += sub.matched_files;
            report.actions_executed += sub.actions_executed;
            report.errors += sub.errors;
            report.settling_files += sub.settling_files;
        }

        current_path = outcome.final_path;
        if !outcome.continue_matching || outcome.ignored || outcome.error.is_some() {
            break;
        }
    }

    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Action, CollisionPolicy, SizeUnit, TimeUnit};
    use crate::undo::apply_undo;
    use tempfile::tempdir;

    #[test]
    fn nested_conditions_capture_rename_sort_and_undo() {
        let tmp = tempdir().unwrap();
        let watch_dir = tmp.path().join("Downloads");
        let trash = TrashPaths::from_root(tmp.path().join("Trash"));
        fs::create_dir_all(&watch_dir).unwrap();

        let invoice = watch_dir.join("Acme Invoice 2026-12-01.pdf");
        fs::write(&invoice, b"%PDF-1.4 sample invoice bytes").unwrap();
        let partial = watch_dir.join("movie.mp4.part");
        fs::write(&partial, b"incomplete").unwrap();

        let rule = Rule {
            id: "r1".into(),
            name: "File Invoices".into(),
            enabled: true,
            description: String::new(),
            max_subfolder_depth: 2,
            origin: crate::config::RuleOrigin::User,
            ai_confirmed: false,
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
                                Operator::Matches,
                                "{?vendor:word} Invoice {?inv_date:date}",
                            )),
                            ConditionNode::Leaf(Condition::with_size(
                                ConditionTarget::Size,
                                Operator::GreaterThan,
                                "10",
                                SizeUnit::Megabytes,
                            )),
                        ],
                    )),
                ],
            ),
            actions: vec![
                Action::Rename {
                    pattern: "{inv_date}_{vendor|lower}_{counter:3}.{ext}".into(),
                    collision: CollisionPolicy::Rename,
                },
                Action::SortIntoSubfolder {
                    pattern: "Finance/{vendor}".into(),
                    collision: CollisionPolicy::Rename,
                },
            ],
        };

        let folder = FolderWatch {
            id: "f1".into(),
            name: "Downloads".into(),
            path: watch_dir.clone(),
            enabled: true,
            rules: vec![rule],
        };

        let mut cfg = Config::default();
        cfg.settings.notifications_enabled = false;
        let mut state = AppState::default();

        let report = run_folder(&folder, &cfg, &mut state, &trash);
        assert_eq!(report.matched_files, 1);
        assert_eq!(report.errors, 0);

        let moved_to = watch_dir.join("Finance/Acme/2026-12-01_acme_001.pdf");
        assert!(moved_to.exists(), "expected {}", moved_to.display());
        assert!(!invoice.exists());
        assert!(partial.exists(), "global ignore should skip .part");

        // Now undo!
        let entry = state.activity.first().unwrap().clone();
        assert!(entry.can_undo());
        let undo_rep = apply_undo(&entry.undo_records);
        assert!(undo_rep.warnings.is_empty());
        assert!(invoice.exists(), "undo should restore original file");
        assert!(!moved_to.exists());
    }

    #[test]
    fn duplicate_detection_trashes_identical_file() {
        let tmp = tempdir().unwrap();
        let watch_dir = tmp.path().join("Watch");
        let dest_dir = tmp.path().join("Dest");
        let trash = TrashPaths::from_root(tmp.path().join("Trash"));
        fs::create_dir_all(&watch_dir).unwrap();
        fs::create_dir_all(&dest_dir).unwrap();

        fs::write(watch_dir.join("dup.txt"), b"identical content").unwrap();
        fs::write(dest_dir.join("dup.txt"), b"identical content").unwrap();

        let rule = Rule {
            id: "r_dup".into(),
            name: "Dedup Move".into(),
            enabled: true,
            description: String::new(),
            max_subfolder_depth: 1,
            origin: crate::config::RuleOrigin::User,
            ai_confirmed: false,
            root_group: ConditionGroup::new(
                MatchMode::All,
                vec![ConditionNode::Leaf(Condition::with_time(
                    ConditionTarget::DateModified,
                    Operator::NewerThan,
                    "1",
                    TimeUnit::Days,
                ))],
            ),
            actions: vec![Action::Move {
                destination: dest_dir.clone(),
                collision: CollisionPolicy::TrashIfDuplicate,
            }],
        };

        let folder = FolderWatch {
            id: "f_dup".into(),
            name: "Watch".into(),
            path: watch_dir.clone(),
            enabled: true,
            rules: vec![rule],
        };
        let mut cfg = Config::default();
        cfg.settings.notifications_enabled = false;
        let mut state = AppState::default();

        run_folder(&folder, &cfg, &mut state, &trash);
        assert!(!watch_dir.join("dup.txt").exists());
        assert!(dest_dir.join("dup.txt").exists());
        assert!(trash.files.join("dup.txt").exists());
    }

    #[test]
    fn settle_delay_skips_fresh_writes_until_settled() {
        let tmp = tempdir().unwrap();
        let watch_dir = tmp.path().join("Watch");
        let trash = TrashPaths::from_root(tmp.path().join("Trash"));
        fs::create_dir_all(&watch_dir).unwrap();

        let active_file = watch_dir.join("recording.mp4");
        fs::write(&active_file, b"partial chunk").unwrap();

        let rule = Rule {
            id: "r_settle".into(),
            name: "Sort Videos".into(),
            enabled: true,
            description: String::new(),
            max_subfolder_depth: 1,
            origin: crate::config::RuleOrigin::User,
            ai_confirmed: false,
            root_group: ConditionGroup::new(
                MatchMode::All,
                vec![ConditionNode::Leaf(Condition::new(
                    ConditionTarget::Extension,
                    Operator::Is,
                    "mp4",
                ))],
            ),
            actions: vec![Action::SortIntoSubfolder {
                pattern: "Videos".into(),
                collision: CollisionPolicy::Rename,
            }],
        };
        let folder = FolderWatch {
            id: "f_settle".into(),
            name: "Watch".into(),
            path: watch_dir.clone(),
            enabled: true,
            rules: vec![rule],
        };
        let mut cfg = Config::default();
        cfg.settings.notifications_enabled = false;
        cfg.settings.settle_delay_ms = 5_000;
        let mut state = AppState::default();

        // With enforce_settle = true, a just-modified file is deferred.
        let rep1 = run_folder_settled(&folder, &cfg, &mut state, &trash, true);
        assert_eq!(rep1.settling_files, 1);
        assert_eq!(rep1.actions_executed, 0);
        assert!(active_file.exists());

        // Explicit RunNow (`run_folder`) or settle_delay_ms = 0 processes immediately.
        let rep2 = run_folder(&folder, &cfg, &mut state, &trash);
        assert_eq!(rep2.actions_executed, 1);
        assert!(watch_dir.join("Videos/recording.mp4").exists());
    }

    #[test]
    fn corrupt_config_json_creates_backup_instead_of_silent_loss() {
        use crate::store::StorePaths;
        let tmp = tempdir().unwrap();
        let paths = StorePaths::for_base(tmp.path());
        paths.ensure_dirs().unwrap();

        let bad_json = "{ \"version\": 1, trailing_typo! }";
        fs::write(&paths.config_file, bad_json).unwrap();

        let loaded = paths.load_config();
        assert_eq!(loaded.version, 1);

        let backups: Vec<_> = fs::read_dir(&paths.config_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("config.json.corrupt-")
            })
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read_to_string(backups[0].path()).unwrap(), bad_json);
    }

    #[test]
    fn copy_dir_recursive_preserves_symlinks_without_looping() {
        use crate::undo::copy_dir_recursive;
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("src_dir");
        let dst = tmp.path().join("dst_dir");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("hello.txt"), b"hello").unwrap();
        // Self-referential symlink loop inside `src`:
        std::os::unix::fs::symlink(".", src.join("self_loop")).unwrap();

        copy_dir_recursive(&src, &dst).unwrap();
        assert_eq!(fs::read(dst.join("hello.txt")).unwrap(), b"hello");
        let link_meta = fs::symlink_metadata(dst.join("self_loop")).unwrap();
        assert!(link_meta.file_type().is_symlink());
        assert_eq!(
            fs::read_link(dst.join("self_loop")).unwrap(),
            Path::new(".")
        );
    }

    #[test]
    fn extract_archive_skips_tar_symlinks_and_extracts_regular_files() {
        use crate::actions::extract_archive;
        let tmp = tempdir().unwrap();
        let tar_path = tmp.path().join("bundle.tar");
        {
            let f = fs::File::create(&tar_path).unwrap();
            let mut builder = tar::Builder::new(f);

            let data = b"safe payload";
            let mut reg_hdr = tar::Header::new_gnu();
            reg_hdr.set_size(data.len() as u64);
            reg_hdr.set_mode(0o644);
            reg_hdr.set_cksum();
            builder
                .append_data(&mut reg_hdr, "subdir/safe.txt", &data[..])
                .unwrap();

            let mut sym_hdr = tar::Header::new_gnu();
            sym_hdr.set_entry_type(tar::EntryType::Symlink);
            sym_hdr.set_size(0);
            sym_hdr.set_mode(0o777);
            sym_hdr.set_cksum();
            builder
                .append_link(&mut sym_hdr, "subdir/escape_link", "/etc/passwd")
                .unwrap();

            builder.finish().unwrap();
        }

        let out_dir = extract_archive(&tar_path).unwrap();
        assert_eq!(
            fs::read(out_dir.join("subdir/safe.txt")).unwrap(),
            b"safe payload"
        );
        assert!(fs::symlink_metadata(out_dir.join("subdir/escape_link")).is_err());
    }

    #[test]
    fn timed_command_kills_hung_process_group() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("sleep 30");
        let start = std::time::Instant::now();
        let res = crate::metadata::run_command_with_timeout(
            cmd,
            std::time::Duration::from_millis(120),
            1024,
        );
        assert!(res.is_err());
        assert_eq!(res.err().unwrap().kind(), std::io::ErrorKind::TimedOut);
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
    }

    #[test]
    fn trace_descriptions_include_units_and_human_kind_labels() {
        let kind_cond = Condition {
            target: ConditionTarget::Kind,
            operator: Operator::Is,
            value: "pdf".into(),
            ..Condition::default()
        };
        assert_eq!(format_condition_description(&kind_cond), "Kind is PDF");

        let size_cond = Condition {
            target: ConditionTarget::Size,
            operator: Operator::GreaterThan,
            value: "10".into(),
            size_unit: SizeUnit::Megabytes,
            ..Condition::default()
        };
        assert_eq!(
            format_condition_description(&size_cond),
            "Size is greater than 10 MB"
        );

        let date_cond = Condition {
            target: ConditionTarget::DateModified,
            operator: Operator::OlderThan,
            value: "24".into(),
            time_unit: TimeUnit::Hours,
            ..Condition::default()
        };
        assert_eq!(
            format_condition_description(&date_cond),
            "Date Modified is older than 24 hours"
        );
    }

    #[test]
    fn contents_trace_collapses_multiline_whitespace_into_single_line() {
        let tmp = tempdir().unwrap();
        let md_path = tmp.path().join("notes.md");
        fs::write(
            &md_path,
            "# Spotify Dock Preview\n\n\tStep 1:\n\nRun the setup script   now\n",
        )
        .unwrap();

        let mut rule = Rule::new("Test");
        rule.root_group = ConditionGroup {
            mode: MatchMode::All,
            items: vec![ConditionNode::Leaf(Condition {
                target: ConditionTarget::Contents,
                operator: Operator::Contains,
                value: "ebay".into(),
                ..Condition::default()
            })],
            ..ConditionGroup::default()
        };

        let meta = FileMetadata::from_path(&md_path).unwrap();
        let mut cache = None;
        let eval = evaluate_rule(&rule, &meta, None, &mut cache);
        assert!(!eval.matched);
        assert_eq!(eval.traces.len(), 1);
        let actual = &eval.traces[0].actual;
        assert!(!actual.contains('\n'), "actual contained newline: {actual:?}");
        assert!(!actual.contains('\r'), "actual contained CR: {actual:?}");
        assert!(!actual.contains('\t'), "actual contained tab: {actual:?}");
        assert!(actual.starts_with("# Spotify Dock Preview Step 1:"));
    }

    #[test]
    fn read_text_preview_detailed_reports_clear_diagnostics() {
        let tmp = tempdir().unwrap();
        let bin_path = tmp.path().join("blob.bin");
        fs::write(&bin_path, [0u8, 159, 146, 150, 0, 255]).unwrap();
        let bin_meta = FileMetadata::from_path(&bin_path).unwrap();
        assert_eq!(bin_meta.read_text_preview_detailed(), Err("(binary file)"));

        let pdf_path = tmp.path().join("empty.pdf");
        fs::write(&pdf_path, b"%PDF-1.4\n%%EOF\n").unwrap();
        let pdf_meta = FileMetadata::from_path(&pdf_path).unwrap();
        let err = pdf_meta.read_text_preview_detailed().unwrap_err();
        assert_ne!(err, "(unreadable or binary)");
        assert!(
            err.contains("PDF") || err.contains("poppler"),
            "unexpected PDF diagnostic: {err}"
        );
    }
}
