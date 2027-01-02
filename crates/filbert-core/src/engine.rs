use crate::actions::{execute_actions, ActionExecContext};
use crate::ai_privacy::redact_filename;
use crate::config::{
    Action, AiProviderKind, AiSettings, Condition, ConditionGroup, ConditionNode, ConditionTarget,
    Config, FolderWatch, MatchMode, Operator, Rule,
};
use crate::fingerprint::{
    ai_cache_key, extract_origin_domain, scrub_document_text, SmartMatchRequest,
    SmartMatchResponse,
};
use crate::metadata::{run_command_with_stdin_timeout, FileKind, FileMetadata};
use crate::pattern::{match_pattern, matches_glob};
use crate::store::{ActivityEntry, ActivityStatus, AiClassificationEntry, AppState};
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

/// Summary preview of a single automation across all folders in its `RuleScope`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleScopePreview {
    pub folder_count: usize,
    pub scanned_files: usize,
    pub matched_files: Vec<(String, PathBuf)>,
    pub ai_pending_files: usize,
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

/// Optional runtime evaluation context for `ConditionTarget::AiSmartMatch`.
/// When `spawn_worker` is `true`, cache misses invoke the isolated `filbert-ai-worker` binary
/// and persist verdicts into `state.ai_classification_cache` (keeping `filbert-core` and
/// `filbert-daemon` 100% network-free and keyring-free).
pub struct AiEvalContext<'a> {
    pub ai_settings: &'a AiSettings,
    pub state: &'a mut AppState,
    pub allow_cloud: bool,
    pub spawn_worker: bool,
}

#[derive(Serialize)]
struct WorkerInputPayload<'a> {
    request: &'a SmartMatchRequest,
    settings: &'a AiSettings,
}

#[derive(Deserialize)]
struct WorkerOutputPayload {
    ok: bool,
    response: Option<SmartMatchResponse>,
    error: Option<String>,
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
    evaluate_rule_with_ai(rule, meta, last_matched, text_cache, allow_shell, None)
}

/// Full rule evaluator supporting optional cached / worker-backed `AI Smart Match`.
pub fn evaluate_rule_with_ai(
    rule: &Rule,
    meta: &FileMetadata,
    last_matched: Option<Timestamp>,
    text_cache: &mut Option<Option<String>>,
    allow_shell: bool,
    mut ai_ctx: Option<&mut AiEvalContext<'_>>,
) -> EvaluationResult {
    let mut captures = HashMap::new();
    let mut traces = Vec::new();
    let matched = eval_group(
        &rule.root_group,
        meta,
        last_matched,
        text_cache,
        allow_shell,
        &mut ai_ctx,
        &mut captures,
        &mut traces,
    );
    EvaluationResult {
        matched,
        traces,
        captures,
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_group(
    group: &ConditionGroup,
    meta: &FileMetadata,
    last_matched: Option<Timestamp>,
    text_cache: &mut Option<Option<String>>,
    allow_shell: bool,
    ai_ctx: &mut Option<&mut AiEvalContext<'_>>,
    captures: &mut HashMap<String, String>,
    traces: &mut Vec<ConditionTrace>,
) -> bool {
    if group.items.is_empty() {
        return false;
    }

    // For MatchMode::All, evaluate cheap metadata/filename conditions before spawning
    // an AI Smart Match worker so non-matching files never trigger an LLM call.
    let mut results = vec![false; group.items.len()];
    let mut cheap_failed = false;

    // Pass 1: non-AI items first when in All mode; otherwise evaluate in exact order.
    let defer_ai = group.mode == MatchMode::All
        && group
            .items
            .iter()
            .any(|n| matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::AiSmartMatch));

    let indices: Vec<usize> = if defer_ai {
        let mut order: Vec<usize> = (0..group.items.len())
            .filter(|&i| !matches!(&group.items[i], ConditionNode::Leaf(c) if c.target == ConditionTarget::AiSmartMatch))
            .collect();
        order.extend(
            (0..group.items.len())
                .filter(|&i| matches!(&group.items[i], ConditionNode::Leaf(c) if c.target == ConditionTarget::AiSmartMatch)),
        );
        order
    } else {
        (0..group.items.len()).collect()
    };

    for idx in indices {
        let node = &group.items[idx];
        let mut local_caps = HashMap::new();
        let ok = match node {
            ConditionNode::Leaf(cond) => {
                if defer_ai && cheap_failed && cond.target == ConditionTarget::AiSmartMatch {
                    let tr = ConditionTrace {
                        description: format_condition_description(cond),
                        matched: false,
                        actual: "(skipped — earlier condition did not match)".into(),
                        error: None,
                    };
                    traces.push(tr);
                    false
                } else {
                    let tr = eval_condition(
                        cond,
                        meta,
                        last_matched,
                        text_cache,
                        allow_shell,
                        ai_ctx,
                        &mut local_caps,
                    );
                    let ok = tr.matched;
                    traces.push(tr);
                    if !ok && cond.target != ConditionTarget::AiSmartMatch {
                        cheap_failed = true;
                    }
                    ok
                }
            }
            ConditionNode::Group(sub) => {
                let mut sub_traces = Vec::new();
                let ok = eval_group(
                    sub,
                    meta,
                    last_matched,
                    text_cache,
                    allow_shell,
                    ai_ctx,
                    &mut local_caps,
                    &mut sub_traces,
                );
                traces.push(ConditionTrace {
                    description: format!(
                        "{} of nested group ({} items)",
                        sub.mode.label(),
                        sub.items.len()
                    ),
                    matched: ok,
                    actual: if ok {
                        "group matched".into()
                    } else {
                        "group did not match".into()
                    },
                    error: None,
                });
                traces.extend(sub_traces);
                if !ok {
                    cheap_failed = true;
                }
                ok
            }
        };
        if ok && group.mode != MatchMode::None {
            captures.extend(local_caps);
        }
        results[idx] = ok;
    }

    match group.mode {
        MatchMode::All => results.into_iter().all(|r| r),
        MatchMode::Any => results.into_iter().any(|r| r),
        MatchMode::None => results.into_iter().all(|r| !r),
    }
}

fn format_condition_description(cond: &Condition) -> String {
    let op_label = cond.operator.label_for_target(cond.target);
    if !cond.operator.needs_value() {
        return format!("{} {op_label}", cond.target.label());
    }
    match cond.target {
        ConditionTarget::Kind => {
            let want = cond.value.trim().to_lowercase();
            let label = crate::metadata::FileKind::ALL
                .iter()
                .find(|k| k.key() == want || k.label().eq_ignore_ascii_case(&want))
                .map(|k| k.label())
                .unwrap_or(cond.value.trim());
            format!("{} {op_label} {label}", cond.target.label())
        }
        ConditionTarget::Size => format!(
            "{} {op_label} {} {}",
            cond.target.label(),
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
                "{} {op_label} {} {}",
                cond.target.label(),
                cond.value.trim(),
                cond.time_unit.label()
            )
        }
        ConditionTarget::SubfileCount => format!(
            "{} {op_label} {}",
            cond.target.label(),
            cond.value.trim()
        ),
        _ => format!("{} {op_label} \"{}\"", cond.target.label(), cond.value),
    }
}

fn eval_condition(
    cond: &Condition,
    meta: &FileMetadata,
    last_matched: Option<Timestamp>,
    text_cache: &mut Option<Option<String>>,
    allow_shell: bool,
    ai_ctx: &mut Option<&mut AiEvalContext<'_>>,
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
        ConditionTarget::PdfMetadata => {
            if meta.kind != FileKind::Pdf {
                return ConditionTrace {
                    description: desc,
                    matched: false,
                    actual: "(not a PDF)".into(),
                    error: None,
                };
            }
            let summary = meta
                .read_pdf_info()
                .map(|pi| pi.searchable_summary())
                .unwrap_or_default();
            if summary.is_empty() && !matches!(cond.operator, Operator::IsBlank | Operator::IsNotBlank)
            {
                return ConditionTrace {
                    description: desc,
                    matched: false,
                    actual: "(no PDF metadata — install poppler-utils)".into(),
                    error: None,
                };
            }
            eval_string_condition(
                &summary,
                cond.operator,
                &cond.value,
                cond.case_sensitive,
                false,
                captures,
            )
        }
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
        ConditionTarget::AiSmartMatch => {
            eval_ai_smart_match(cond, meta, text_cache, ai_ctx)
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

fn eval_ai_smart_match(
    cond: &Condition,
    meta: &FileMetadata,
    text_cache: &mut Option<Option<String>>,
    ai_ctx: &mut Option<&mut AiEvalContext<'_>>,
) -> (bool, String, Option<String>) {
    let prompt = cond.value.trim();
    if prompt.is_empty() {
        return (
            false,
            "(empty description)".into(),
            Some("Enter a short description of what to match".into()),
        );
    }

    let Some(ctx) = ai_ctx.as_deref_mut() else {
        return (
            false,
            "(AI Smart Match — evaluated when testing or running)".into(),
            None,
        );
    };

    let Some(file_sha) = meta.sha256_hex() else {
        return (false, "(cannot hash directory or file)".into(), None);
    };

    let provider_tag = if ctx.allow_cloud {
        format!("{:?}:{}", ctx.ai_settings.provider, active_model_tag(ctx.ai_settings))
    } else {
        format!(
            "local:{:?}:{}",
            if ctx.ai_settings.provider.is_cloud() {
                AiProviderKind::Ollama
            } else {
                ctx.ai_settings.provider
            },
            if ctx.ai_settings.provider == AiProviderKind::OpenAiLocal {
                ctx.ai_settings.local_openai_model.as_str()
            } else {
                ctx.ai_settings.ollama_model.as_str()
            }
        )
    };

    let cache_key = ai_cache_key(&file_sha, prompt, ctx.allow_cloud, &provider_tag);
    if let Some(hit) = ctx.state.lookup_ai_cache(&cache_key) {
        let matched = match cond.operator {
            Operator::DoesNotMatch => !hit.matched,
            _ => hit.matched,
        };
        let label = format!(
            "{} ({:.0}% · {}, cached)",
            hit.reason,
            (hit.confidence * 100.0).clamp(0.0, 100.0),
            hit.provider_label
        );
        return (matched, label, None);
    }

    if !ctx.spawn_worker {
        return (
            false,
            "(not cached yet — run or click Test AI to classify)".into(),
            None,
        );
    }

    // Populate scrubbed text preview (never failing on image-only PDFs).
    if text_cache.is_none() {
        *text_cache = Some(meta.read_text_preview());
    }
    let scrubbed_text = text_cache
        .as_ref()
        .and_then(|o| o.as_deref())
        .map(scrub_document_text)
        .unwrap_or_default();

    let pdf_metadata_summary = meta
        .read_pdf_info()
        .map(|pi| pi.searchable_summary())
        .unwrap_or_default();
    let origin_domain = extract_origin_domain(&meta.source_url).unwrap_or_default();

    // Local Ollama vision ONLY: render temporary page-1 PNG when PDF text is sparse and cloud is off.
    let mut _png_guard = None;
    let local_page1_png_path = if !ctx.allow_cloud
        && meta.kind == FileKind::Pdf
        && scrubbed_text.len() < 80
        && !ctx.ai_settings.provider.is_cloud()
    {
        if let Ok(guard) = meta.render_pdf_page1_png(120) {
            let p = guard.path.to_string_lossy().to_string();
            _png_guard = Some(guard);
            Some(p)
        } else {
            None
        }
    } else {
        None
    };

    let req = SmartMatchRequest {
        prompt: prompt.to_string(),
        allow_cloud: ctx.allow_cloud,
        file_kind: meta.kind.label().to_string(),
        file_extension: meta.extension.to_lowercase(),
        filename_shape: redact_filename(&meta.full_name),
        origin_domain,
        pdf_metadata_summary,
        scrubbed_text,
        local_page1_png_path,
    };

    match invoke_ai_worker(&req, ctx.ai_settings) {
        Ok(resp) => {
            ctx.state.store_ai_cache(
                cache_key,
                AiClassificationEntry {
                    matched: resp.matched,
                    confidence: resp.confidence,
                    reason: resp.reason.clone(),
                    provider_label: resp.provider_label.clone(),
                    classified_at: Timestamp::now(),
                },
            );
            let matched = match cond.operator {
                Operator::DoesNotMatch => !resp.matched,
                _ => resp.matched,
            };
            let label = format!(
                "{} ({:.0}% · {})",
                resp.reason,
                (resp.confidence * 100.0).clamp(0.0, 100.0),
                resp.provider_label
            );
            (matched, label, None)
        }
        Err(err) => (false, "(AI classification unavailable)".into(), Some(err)),
    }
}

fn active_model_tag(s: &AiSettings) -> &str {
    match s.provider {
        AiProviderKind::Gemini => &s.gemini_model,
        AiProviderKind::Anthropic => &s.anthropic_model,
        AiProviderKind::Ollama => &s.ollama_model,
        AiProviderKind::OpenAiLocal => &s.local_openai_model,
    }
}

fn resolve_ai_worker_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join("filbert-ai-worker");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("filbert-ai-worker")
}

fn invoke_ai_worker(
    request: &SmartMatchRequest,
    settings: &AiSettings,
) -> Result<SmartMatchResponse, String> {
    let payload = serde_json::to_vec(&WorkerInputPayload { request, settings })
        .map_err(|e| format!("Failed to encode AI worker request: {e}"))?;
    let bin = resolve_ai_worker_binary();
    let cmd = Command::new(&bin);
    let out = run_command_with_stdin_timeout(
        cmd,
        &payload,
        std::time::Duration::from_secs(30),
        128 * 1024,
    )
    .map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "filbert-ai-worker helper not installed (run ./install.sh)".into()
        } else {
            format!("AI worker failed: {e}")
        }
    })?;

    let parsed: WorkerOutputPayload = serde_json::from_slice(&out.stdout).map_err(|_| {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if stderr.is_empty() {
            "AI worker returned an invalid response".into()
        } else {
            stderr
        }
    })?;

    if parsed.ok {
        parsed
            .response
            .ok_or_else(|| "AI worker returned empty classification".into())
    } else {
        Err(parsed
            .error
            .unwrap_or_else(|| "AI classification failed".into()))
    }
}

/// Name of the per-folder ignore file (similar to `.gitignore` / `.mouziignore`).
pub const FILBERTIGNORE_FILENAME: &str = ".filbertignore";

/// Parse glob patterns from `<folder_root>/.filbertignore`, ignoring blank lines and `#` comments.
/// Supports full-line comments, inline ` #` comments, and trailing `/` directory patterns.
pub fn load_filbertignore(folder_root: &Path) -> Vec<String> {
    let ignore_path = folder_root.join(FILBERTIGNORE_FILENAME);
    let Ok(raw) = fs::read_to_string(&ignore_path) else {
        return Vec::new();
    };
    raw.lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                return None;
            }
            // Strip inline comments preceded by whitespace (`foo.pdf # keep this`)
            let without_comment = trimmed
                .split(" #")
                .next()
                .map(str::trim)
                .unwrap_or(trimmed);
            if without_comment.is_empty() {
                return None;
            }
            let pat = without_comment.trim_end_matches('/').trim_start_matches("./");
            if pat.is_empty() {
                None
            } else {
                Some(pat.to_string())
            }
        })
        .collect()
}

/// Combine global ignore patterns, `.filbertignore` itself, and patterns loaded from `folder_root`.
pub fn effective_ignore_patterns(folder_root: &Path, global_patterns: &[String]) -> Vec<String> {
    let mut all = Vec::with_capacity(global_patterns.len() + 4);
    all.extend(global_patterns.iter().cloned());
    all.push(FILBERTIGNORE_FILENAME.to_string());
    all.extend(load_filbertignore(folder_root));
    all
}

pub fn is_globally_ignored(path: &Path, ignore_patterns: &[String]) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return true;
    };
    if name == FILBERTIGNORE_FILENAME {
        return true;
    }
    ignore_patterns.iter().any(|g| matches_glob(g, name))
}

/// Check whether `path` matches any pattern in `ignore_patterns` by basename or relative path
/// from `folder_root` (including directory prefix matches for subfolder ignore entries).
pub fn is_ignored_in_folder(path: &Path, folder_root: &Path, ignore_patterns: &[String]) -> bool {
    if is_globally_ignored(path, ignore_patterns) {
        return true;
    }
    if let Ok(rel) = path.strip_prefix(folder_root) {
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        for g in ignore_patterns {
            if g.contains('/') && matches_glob(g, &rel_str) {
                return true;
            }
            if rel_str == *g || rel_str.starts_with(&format!("{g}/")) {
                return true;
            }
            if rel
                .components()
                .filter_map(|c| c.as_os_str().to_str())
                .any(|comp| matches_glob(g, comp))
            {
                return true;
            }
        }
    }
    false
}

/// Hard ceiling on recursive subfolder watch & sweep depth so deep project trees remain bounded.
pub const MAX_WATCH_SUBFOLDER_DEPTH: u32 = 5;

/// Resolve rules targeting `folder` in global v2 priority order, falling back gracefully
/// to legacy `folder.rules` if a caller constructed an unmigrated v1 fixture.
pub fn effective_rules_for_folder<'a>(folder: &'a FolderWatch, config: &'a Config) -> Vec<&'a Rule> {
    let mut rules = config.rules_for_folder(&folder.id);
    if !folder.rules.is_empty() {
        for legacy in &folder.rules {
            if !rules.iter().any(|r| r.id == legacy.id) {
                rules.push(legacy);
            }
        }
    }
    rules
}

/// Effective subfolder recursion depth (`0` unless at least one enabled rule targeting `folder`
/// includes `Action::DescendSubfolders`).
pub fn folder_effective_watch_depth(folder: &FolderWatch, config: &Config) -> u32 {
    effective_rules_for_folder(folder, config)
        .into_iter()
        .filter(|r| {
            r.enabled
                && r.actions
                    .iter()
                    .any(|a| matches!(a, Action::DescendSubfolders))
        })
        .map(|r| r.max_subfolder_depth.clamp(1, MAX_WATCH_SUBFOLDER_DEPTH))
        .max()
        .unwrap_or(0)
}

/// Breadth-first discovery of watchable directories under `folder.path` up to
/// `folder_effective_watch_depth(folder, config)`, capped at `max_dirs` so `inotify` watches
/// remain strictly bounded. Never follows symlinks, hidden dot-directories, or `.filbertignore` dirs.
pub fn collect_watch_directories(
    folder: &FolderWatch,
    config: &Config,
    max_dirs: usize,
) -> Vec<PathBuf> {
    if max_dirs == 0 || !folder.path.is_dir() {
        return Vec::new();
    }
    let max_depth = folder_effective_watch_depth(folder, config);
    if max_depth == 0 {
        return vec![folder.path.clone()];
    }

    let ignore_patterns =
        effective_ignore_patterns(&folder.path, &config.settings.ignore_patterns);
    let mut out = vec![folder.path.clone()];
    let mut queue = std::collections::VecDeque::new();
    queue.push_back((folder.path.clone(), 0u32));

    while let Some((dir, depth)) = queue.pop_front() {
        if depth >= max_depth || out.len() >= max_dirs {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        subdirs.sort();

        for sub in subdirs {
            if out.len() >= max_dirs {
                break;
            }
            let Ok(meta) = fs::symlink_metadata(&sub) else {
                continue;
            };
            if !meta.is_dir() || meta.file_type().is_symlink() {
                continue;
            }
            if sub
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with('.'))
            {
                continue;
            }
            if is_ignored_in_folder(&sub, &folder.path, &ignore_patterns) {
                continue;
            }
            out.push(sub.clone());
            queue.push_back((sub, depth + 1));
        }
    }

    out
}

/// Preview a single automation across every watched folder in its `RuleScope`.
/// Uses cached AI verdicts without spawning external workers (instant for live typing).
pub fn preview_rule_across_scope(
    rule: &Rule,
    config: &Config,
    state: &AppState,
    max_files_per_folder: usize,
) -> RuleScopePreview {
    let folders = config.folders_for_rule(rule);
    let mut scanned_files = 0usize;
    let mut matched_files = Vec::new();
    let mut ai_pending_files = 0usize;
    let mut state_clone = state.clone();

    for folder in &folders {
        if !folder.path.is_dir() {
            continue;
        }
        let ignore_patterns =
            effective_ignore_patterns(&folder.path, &config.settings.ignore_patterns);
        let watch_dirs = collect_watch_directories(folder, config, 128);
        let mut paths: Vec<PathBuf> = Vec::new();
        for dir in watch_dirs {
            if let Ok(entries) = fs::read_dir(&dir) {
                let mut dir_files: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.is_file())
                    .collect();
                dir_files.sort();
                paths.extend(dir_files);
                if paths.len() >= max_files_per_folder {
                    break;
                }
            }
        }

        for p in paths.into_iter().take(max_files_per_folder) {
            if is_ignored_in_folder(&p, &folder.path, &ignore_patterns) {
                continue;
            }
            let Ok(meta) = FileMetadata::from_path(&p) else {
                continue;
            };
            scanned_files += 1;
            let last_matched = state_clone.last_matched_for(&p);
            let mut text_cache = None;
            let mut ai_ctx = AiEvalContext {
                ai_settings: &config.ai,
                state: &mut state_clone,
                allow_cloud: rule.ai_smart_match_allow_cloud,
                spawn_worker: false,
            };
            let eval = evaluate_rule_with_ai(
                rule,
                &meta,
                last_matched,
                &mut text_cache,
                false,
                Some(&mut ai_ctx),
            );
            if eval.matched {
                matched_files.push((folder.name.clone(), p));
            } else if eval
                .traces
                .iter()
                .any(|t| t.actual.contains("not cached yet"))
            {
                ai_pending_files += 1;
            }
        }
    }

    RuleScopePreview {
        folder_count: folders.len(),
        scanned_files,
        matched_files,
        ai_pending_files,
    }
}

/// Dry-run preview of every entry in a watched folder against all its rules (including descended
/// subfolders when an active `Action::DescendSubfolders` rule applies to `folder`).
pub fn preview_folder(
    folder: &FolderWatch,
    config: &Config,
    state: &AppState,
) -> FolderPreview {
    let mut files = Vec::new();
    let mut matched_count = 0usize;
    let mut skipped_ignored_count = 0usize;
    let rules = effective_rules_for_folder(folder, config);
    let ignore_patterns = effective_ignore_patterns(&folder.path, &config.settings.ignore_patterns);
    let mut state_clone = state.clone();

    let watch_dirs = collect_watch_directories(folder, config, 128);
    for (dir_idx, dir) in watch_dirs.into_iter().enumerate() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        paths.sort();

        for p in paths {
            // Inside descended subdirectories, skip nested directory rows already traversed by watch_dirs
            // so preview lists actionable files cleanly without duplicate folder rows.
            if dir_idx > 0 && p.is_dir() {
                continue;
            }
            if is_ignored_in_folder(&p, &folder.path, &ignore_patterns) {
                skipped_ignored_count += 1;
                continue;
            }
            let Ok(meta) = FileMetadata::from_path(&p) else {
                continue;
            };
            let last_matched = state_clone.last_matched_for(&p);
            let mut text_cache = None;
            let mut traces = Vec::new();
            let mut matched_rule = None;
            let mut ignored = false;

            for rule in &rules {
                let mut ai_ctx = AiEvalContext {
                    ai_settings: &config.ai,
                    state: &mut state_clone,
                    allow_cloud: rule.ai_smart_match_allow_cloud,
                    spawn_worker: false,
                };
                let eval = evaluate_rule_with_ai(
                    rule,
                    &meta,
                    last_matched,
                    &mut text_cache,
                    true,
                    Some(&mut ai_ctx),
                );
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
                    } else if !rule.actions.iter().all(|a| {
                        matches!(
                            a,
                            crate::config::Action::DescendSubfolders
                                | crate::config::Action::ContinueMatching
                        )
                    }) && !rule
                        .actions
                        .iter()
                        .any(|a| matches!(a, crate::config::Action::ContinueMatching))
                    {
                        matched_rule = Some(rule.name.clone());
                        matched_count += 1;
                    }
                }
            }

            let display_name = if dir_idx > 0 {
                p.strip_prefix(&folder.path)
                    .map(|rel| rel.to_string_lossy().into_owned())
                    .unwrap_or(meta.full_name)
            } else {
                meta.full_name
            };

            files.push(FileEvaluation {
                file_path: p,
                file_name: display_name,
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

/// Execute all enabled rules for a single watched folder immediately (used by `RunNow` and CLI `--once`).
pub fn run_folder(
    folder: &FolderWatch,
    config: &Config,
    state: &mut AppState,
    trash: &TrashPaths,
) -> FolderRunReport {
    run_folder_settled(folder, config, state, trash, false)
}

/// Execute a single top-level automation across every folder in its scope immediately,
/// while preserving any higher-priority enabled `Ignore` guard rules (e.g. incomplete downloads).
pub fn run_single_rule(
    rule: &Rule,
    config: &Config,
    state: &mut AppState,
    trash: &TrashPaths,
) -> Vec<FolderRunReport> {
    let mut single_cfg = config.clone();
    let mut isolated_rules = Vec::new();
    for existing in &config.automations {
        if existing.id == rule.id {
            break;
        }
        let is_ignore_guard = existing.enabled
            && !existing.actions.is_empty()
            && existing.actions.iter().all(|a| matches!(a, Action::Ignore));
        if is_ignore_guard {
            isolated_rules.push(existing.clone());
        }
    }
    let mut active_rule = rule.clone();
    active_rule.enabled = true;
    isolated_rules.push(active_rule);
    single_cfg.automations = isolated_rules;

    let mut reports = Vec::new();
    for folder in config.folders_for_rule(rule) {
        if folder.path.is_dir() {
            reports.push(run_folder_settled(folder, &single_cfg, state, trash, false));
        }
    }
    reports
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
    let max_depth = folder_effective_watch_depth(folder, config).max(MAX_WATCH_SUBFOLDER_DEPTH);
    run_folder_at_depth(
        folder,
        &folder.path,
        0,
        max_depth,
        config,
        state,
        trash,
        enforce_settle,
    )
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

    let ignore_patterns = effective_ignore_patterns(&folder.path, &config.settings.ignore_patterns);
    for path in paths {
        if is_ignored_in_folder(&path, &folder.path, &ignore_patterns) {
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
    let rules = effective_rules_for_folder(folder, config);

    for rule in rules {
        if !rule.enabled || rule.actions.is_empty() {
            continue;
        }
        let Ok(meta) = FileMetadata::from_path(&current_path) else {
            break;
        };
        let last_matched = state.last_matched_for(&current_path);
        let mut text_cache = None;
        let eval = {
            let mut ai_ctx = AiEvalContext {
                ai_settings: &config.ai,
                state,
                allow_cloud: rule.ai_smart_match_allow_cloud,
                spawn_worker: true,
            };
            evaluate_rule_with_ai(
                rule,
                &meta,
                last_matched,
                &mut text_cache,
                true,
                Some(&mut ai_ctx),
            )
        };
        if !eval.matched {
            continue;
        }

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

        // Pure traversal rules (`DescendSubfolders`) should recurse silently without polluting
        // Activity or inflating file-organized counts on every sweep.
        let pure_descend_only = outcome.descend_subfolders
            && outcome.error.is_none()
            && outcome.undo_records.is_empty()
            && rule.actions.iter().all(|a| {
                matches!(
                    a,
                    Action::DescendSubfolders | Action::ContinueMatching
                )
            });

        if !pure_descend_only {
            report.matched_files += 1;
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
        }

        // Never follow a directory symlink when descending into subfolders.
        let is_real_dir = fs::symlink_metadata(&outcome.final_path)
            .map(|m| m.is_dir() && !m.file_type().is_symlink())
            .unwrap_or(false);

        let rule_depth_cap = rule.max_subfolder_depth.clamp(1, MAX_WATCH_SUBFOLDER_DEPTH);
        if outcome.descend_subfolders && is_real_dir && depth < max_depth.min(rule_depth_cap) {
            let sub = run_folder_at_depth(
                folder,
                &outcome.final_path,
                depth + 1,
                rule_depth_cap,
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
            ai_smart_match_allow_cloud: false,
            scope: crate::config::RuleScope::AllWatched,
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
            ai_smart_match_allow_cloud: false,
            scope: crate::config::RuleScope::AllWatched,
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
            ai_smart_match_allow_cloud: false,
            scope: crate::config::RuleScope::AllWatched,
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
        assert_eq!(loaded.version, 2);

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

    #[test]
    fn v1_config_migrates_losslessly_into_v2_rule_first_automations() {
        use crate::config::RuleScope;
        let tmp = tempdir().unwrap();
        let store = crate::store::StorePaths::for_base(tmp.path());
        store.ensure_dirs().unwrap();

        let v1_json = r#"{
            "version": 1,
            "folders": [
                {
                    "id": "dl-id",
                    "name": "Downloads",
                    "path": "/tmp/dl",
                    "enabled": true,
                    "rules": [
                        {
                            "id": "r-ebay",
                            "name": "Trash eBay Labels",
                            "enabled": true,
                            "root_group": { "id": "g1", "mode": "all", "items": [] },
                            "actions": [{ "type": "move_to_trash" }]
                        }
                    ]
                },
                {
                    "id": "desk-id",
                    "name": "Desktop",
                    "path": "/tmp/desk",
                    "enabled": true,
                    "rules": [
                        {
                            "id": "r-shot",
                            "name": "Sort Screenshots",
                            "enabled": false,
                            "root_group": { "id": "g2", "mode": "all", "items": [] },
                            "actions": [{ "type": "move_to_trash" }]
                        }
                    ]
                }
            ]
        }"#;
        fs::write(&store.config_file, v1_json).unwrap();

        let cfg = store.load_config();
        assert_eq!(cfg.version, 2);
        assert_eq!(cfg.automations.len(), 2);
        assert!(cfg.folders.iter().all(|f| f.rules.is_empty()));
        assert_eq!(cfg.automations[0].id, "r-ebay");
        assert_eq!(
            cfg.automations[0].scope,
            RuleScope::Folders {
                folder_ids: vec!["dl-id".into()]
            }
        );
        assert_eq!(cfg.automations[1].id, "r-shot");
        assert_eq!(
            cfg.automations[1].scope,
            RuleScope::Folders {
                folder_ids: vec!["desk-id".into()]
            }
        );
        assert_eq!(cfg.rules_for_folder("dl-id").len(), 1);
        assert_eq!(cfg.rules_for_folder("desk-id").len(), 1);
    }

    #[test]
    fn multi_folder_rule_scope_runs_and_respects_global_priority() {
        use crate::config::RuleScope;
        let tmp = tempdir().unwrap();
        let dl_dir = tmp.path().join("Downloads");
        let desk_dir = tmp.path().join("Desktop");
        let trash = TrashPaths::from_root(tmp.path().join("Trash"));
        fs::create_dir_all(&dl_dir).unwrap();
        fs::create_dir_all(&desk_dir).unwrap();
        fs::write(dl_dir.join("label.pdf"), b"pdf1").unwrap();
        fs::write(desk_dir.join("label2.pdf"), b"pdf2").unwrap();

        let f1 = FolderWatch {
            id: "f1".into(),
            name: "Downloads".into(),
            path: dl_dir.clone(),
            enabled: true,
            rules: vec![],
        };
        let f2 = FolderWatch {
            id: "f2".into(),
            name: "Desktop".into(),
            path: desk_dir.clone(),
            enabled: true,
            rules: vec![],
        };

        let mut rule = Rule::new("Trash PDFs Everywhere");
        rule.scope = RuleScope::Folders {
            folder_ids: vec!["f1".into(), "f2".into()],
        };
        rule.root_group = ConditionGroup::new(
            MatchMode::All,
            vec![ConditionNode::Leaf(Condition::new(
                ConditionTarget::Kind,
                Operator::Is,
                "pdf",
            ))],
        );
        rule.actions = vec![Action::MoveToTrash];

        let mut cfg = Config::default();
        cfg.settings.notifications_enabled = false;
        cfg.folders = vec![f1, f2];
        cfg.automations = vec![rule.clone()];

        let mut state = AppState::default();
        let preview = preview_rule_across_scope(&rule, &cfg, &state, 50);
        assert_eq!(preview.folder_count, 2);
        assert_eq!(preview.matched_files.len(), 2);

        let reps = run_single_rule(&rule, &cfg, &mut state, &trash);
        assert_eq!(reps.len(), 2);
        assert_eq!(reps.iter().map(|r| r.actions_executed).sum::<usize>(), 2);
        assert!(!dl_dir.join("label.pdf").exists());
        assert!(!desk_dir.join("label2.pdf").exists());
    }

    #[test]
    fn pdfinfo_parser_detects_4x6_shipping_label_and_producer() {
        let sample = "\
Title:          eBay Shipping Label
Creator:        Pitney Bowes Shipping API
Producer:       Pitney Bowes PDF Engine 2.4
Pages:          1
Page size:      288 x 432 pts
";
        let info = crate::metadata::PdfInfo::parse_pdfinfo_output(sample);
        assert_eq!(info.pages, Some(1));
        assert!(info.is_shipping_label_size());
        let summary = info.searchable_summary();
        assert!(summary.contains("Pitney Bowes"));
        assert!(summary.contains("4x6 shipping label"));
    }

    #[test]
    fn document_scrubber_strips_addresses_tracking_emails_and_amounts() {
        let raw = "SHIP TO: John Doe\n1234 Oak Street Apt 4B\nAustin TX 78701-1234\n\
                   USPS TRACKING #: 9400 1118 9922 3344 5566 77\n\
                   Email: buyer@example.com Phone: (512) 555-0199 Total: $14.95\n\
                   USPS GROUND ADVANTAGE Pitney Bowes";
        let scrubbed = crate::fingerprint::scrub_document_text(raw);
        assert!(!scrubbed.contains("1234 Oak Street"));
        assert!(!scrubbed.contains("78701"));
        assert!(!scrubbed.contains("9400"));
        assert!(!scrubbed.contains("buyer@example.com"));
        assert!(!scrubbed.contains("555-0199"));
        assert!(!scrubbed.contains("$14.95"));
        assert!(scrubbed.contains("USPS GROUND ADVANTAGE"));
        assert!(scrubbed.contains("Pitney Bowes"));
    }

    #[test]
    fn drop_example_fingerprinter_handles_image_only_pdf_with_local_ai_smart_match() {
        use crate::config::RuleScope;
        let tmp = tempdir().unwrap();
        let pdf_path = tmp.path().join("e367dde0-label.pdf");
        fs::write(&pdf_path, b"%PDF-1.4\n%%EOF\n").unwrap();

        let ex = crate::fingerprint::inspect_example_file(&pdf_path).unwrap();
        let draft = crate::fingerprint::synthesize_draft_from_goal_and_examples(
            "Trash eBay labels older than 24 hours",
            &[ex],
            RuleScope::AllWatched,
        );
        assert!(!draft.rule.enabled, "draft rules must start disabled until confirmed");
        assert!(!draft.rule.ai_smart_match_allow_cloud, "cloud AI Smart Match must default false");
        assert!(draft.rule.has_trash_action());
        assert!(draft.used_ai_smart_match);
        // Should contain Kind=pdf, AiSmartMatch, and DateModified older than 24 hours.
        assert_eq!(draft.rule.root_group.items.len(), 3);
    }

    #[test]
    fn ai_smart_match_uses_sha256_cache_without_spawning_worker() {
        let tmp = tempdir().unwrap();
        let pdf_path = tmp.path().join("cached_label.pdf");
        fs::write(&pdf_path, b"%PDF-1.4 mock bytes").unwrap();
        let meta = FileMetadata::from_path(&pdf_path).unwrap();
        let sha = meta.sha256_hex().unwrap();

        let mut cfg = Config::default();
        cfg.ai.provider = AiProviderKind::Ollama;
        cfg.ai.ollama_model = "gemma4:12b".into();

        let mut state = AppState::default();
        let key = ai_cache_key(&sha, "eBay shipping label", false, "local:Ollama:gemma4:12b");
        state.store_ai_cache(
            key,
            AiClassificationEntry {
                matched: true,
                confidence: 0.96,
                reason: "4x6 USPS Ground Advantage shipping label".into(),
                provider_label: "Local • Ollama".into(),
                classified_at: Timestamp::now(),
            },
        );

        let mut rule = Rule::new("Trash eBay Labels");
        rule.root_group = ConditionGroup::new(
            MatchMode::All,
            vec![ConditionNode::Leaf(Condition::new(
                ConditionTarget::AiSmartMatch,
                Operator::Matches,
                "eBay shipping label",
            ))],
        );

        let mut text_cache = None;
        let mut ai_ctx = AiEvalContext {
            ai_settings: &cfg.ai,
            state: &mut state,
            allow_cloud: false,
            spawn_worker: false,
        };
        let eval = evaluate_rule_with_ai(&rule, &meta, None, &mut text_cache, false, Some(&mut ai_ctx));
        assert!(eval.matched);
        assert!(eval.traces[0].actual.contains("cached"));
    }

    #[test]
    fn raw_pdf_fallback_detects_4x6_label_and_producer() {
        let tmp = tempdir().unwrap();
        let pdf_path = tmp.path().join("label.pdf");
        let raw = b"%PDF-1.4\n1 0 obj\n<< /Type /Page /MediaBox [0 0 288 432] >>\nendobj\n2 0 obj\n<< /Producer (eBay Label Service 4.2) /Title (eBay USPS Label) >>\nendobj\n%%EOF\n";
        fs::write(&pdf_path, raw).unwrap();
        let info = crate::metadata::PdfInfo::parse_raw_pdf_fallback(&pdf_path).unwrap();
        assert!(info.is_shipping_label_size());
        assert_eq!(info.producer, "eBay Label Service 4.2");
        assert_eq!(info.title, "eBay USPS Label");
    }

    #[test]
    fn filbertignore_skips_matching_files_and_supports_comments() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        fs::write(
            root.join(FILBERTIGNORE_FILENAME),
            "# Keep work files safe\n\n*.secret # inline comment\nkeep-dir/\nreceipts/tax-*.pdf\n",
        )
        .unwrap();
        let patterns = effective_ignore_patterns(root, &[]);

        // .filbertignore itself is always ignored
        assert!(is_ignored_in_folder(&root.join(".filbertignore"), root, &patterns));
        // Glob + inline comment
        assert!(is_ignored_in_folder(&root.join("notes.secret"), root, &patterns));
        // Directory prefix pattern
        assert!(is_ignored_in_folder(
            &root.join("keep-dir").join("file.pdf"),
            root,
            &patterns
        ));
        // Relative subpath glob
        assert!(is_ignored_in_folder(
            &root.join("receipts").join("tax-2026.pdf"),
            root,
            &patterns
        ));
        // Non-matching files stay untouched
        assert!(!is_ignored_in_folder(&root.join("label.pdf"), root, &patterns));
        assert!(!is_ignored_in_folder(
            &root.join("receipts").join("other.pdf"),
            root,
            &patterns
        ));
    }

    #[test]
    fn run_single_rule_respects_higher_priority_ignore_guards() {
        use crate::config::RuleScope;
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("Downloads");
        let dest = tmp.path().join("Videos");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("keep_me.mp4"), b"protected").unwrap();
        fs::write(src.join("move_me.mp4"), b"regular").unwrap();

        let mut cfg = Config::default();
        cfg.settings.ignore_patterns.clear();
        let fw = FolderWatch::new(src.clone());
        let fid = fw.id.clone();
        cfg.folders = vec![fw];

        let mut guard_rule = Rule::new("Keep Protected Videos");
        guard_rule.enabled = true;
        guard_rule.scope = RuleScope::Folders {
            folder_ids: vec![fid.clone()],
        };
        guard_rule.root_group = ConditionGroup::new(
            MatchMode::All,
            vec![ConditionNode::Leaf(Condition::new(
                ConditionTarget::Name,
                Operator::StartsWith,
                "keep_",
            ))],
        );
        guard_rule.actions = vec![Action::Ignore];

        let mut move_rule = Rule::new("Move Videos");
        move_rule.enabled = false; // Even when paused and triggered via Run Now!
        move_rule.scope = RuleScope::Folders {
            folder_ids: vec![fid],
        };
        move_rule.root_group = ConditionGroup::new(
            MatchMode::All,
            vec![ConditionNode::Leaf(Condition::new(
                ConditionTarget::Kind,
                Operator::Is,
                "video",
            ))],
        );
        move_rule.actions = vec![Action::Move {
            destination: dest.clone(),
            collision: CollisionPolicy::Rename,
        }];

        cfg.automations = vec![guard_rule, move_rule.clone()];

        let mut state = AppState::default();
        let trash = TrashPaths::from_root(tmp.path().join("Trash"));
        let reports = run_single_rule(&move_rule, &cfg, &mut state, &trash);

        assert_eq!(reports.len(), 1);
        assert!(
            src.join("keep_me.mp4").exists(),
            "higher-priority Ignore guard rule must protect keep_me.mp4 during Run Now"
        );
        assert!(
            dest.join("move_me.mp4").exists(),
            "unprotected video should be moved to Videos"
        );
    }

    #[test]
    fn descend_subfolders_watch_discovery_preview_parity_and_quiet_traversal() {
        use crate::config::RuleScope;
        let tmp = tempdir().unwrap();
        let src = tmp.path().join("Downloads");
        let dest = tmp.path().join("Sorted");
        fs::create_dir_all(src.join("SubA")).unwrap();
        fs::create_dir_all(src.join("IgnoredSub")).unwrap();
        fs::create_dir_all(src.join(".hidden")).unwrap();
        fs::create_dir_all(&dest).unwrap();

        // Create symlink directory that must never be watched or traversed
        let outside = tmp.path().join("Outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, src.join("LinkOut")).unwrap();

        fs::write(src.join(".filbertignore"), "IgnoredSub/\n").unwrap();
        fs::write(src.join("SubA/nested_report.txt"), b"hello nested").unwrap();
        fs::write(src.join("IgnoredSub/skip.txt"), b"ignored").unwrap();

        let fid = "f-dl".to_string();
        let folder = FolderWatch {
            id: fid.clone(),
            name: "Downloads".into(),
            path: src.clone(),
            enabled: true,
            rules: Vec::new(),
        };

        let mut descend_rule = Rule::new("Descend Folders");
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

        let mut txt_rule = Rule::new("Move Text");
        txt_rule.enabled = true;
        txt_rule.scope = RuleScope::Folders {
            folder_ids: vec![fid],
        };
        txt_rule.root_group = ConditionGroup::new(
            MatchMode::All,
            vec![ConditionNode::Leaf(Condition::new(
                ConditionTarget::Extension,
                Operator::Is,
                "txt",
            ))],
        );
        txt_rule.actions = vec![Action::Move {
            destination: dest.clone(),
            collision: CollisionPolicy::Rename,
        }];

        let cfg = Config {
            folders: vec![folder.clone()],
            automations: vec![descend_rule, txt_rule.clone()],
            ..Default::default()
        };

        let watched = collect_watch_directories(&folder, &cfg, 32);
        assert_eq!(watched, vec![src.clone(), src.join("SubA")]);

        let mut state = AppState::default();
        let folder_prev = preview_folder(&folder, &cfg, &state);
        assert_eq!(folder_prev.matched_count, 1);
        assert!(folder_prev
            .files
            .iter()
            .any(|f| f.file_name == "SubA/nested_report.txt"));

        let rule_prev = preview_rule_across_scope(&txt_rule, &cfg, &state, 50);
        assert_eq!(rule_prev.matched_files.len(), 1);

        let trash = TrashPaths::from_root(tmp.path().join("Trash"));
        let rep = run_folder(&folder, &cfg, &mut state, &trash);
        assert_eq!(rep.actions_executed, 1);
        assert!(dest.join("nested_report.txt").exists());
        // Pure DescendSubfolders traversal must not pollute activity log (only the 1 moved file!).
        assert_eq!(state.activity.len(), 1);
        assert_eq!(state.activity[0].rule_name, "Move Text");
    }
}
