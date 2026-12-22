use crate::metadata::{format_bytes, FileMetadata};
use chrono::{DateTime, Local, Utc};
use regex::{Regex, RegexBuilder};
use std::collections::HashMap;

/// Maximum memory budget (1 MiB) for compiled regexes and DFAs to prevent
/// pathological quantifiers (e.g. `(a{100}){100}`) from spiking memory.
pub const REGEX_SIZE_LIMIT: usize = 1 << 20;

/// Built-in pattern token descriptors shown as clickable chips in the Rule Editor.
pub const MATCH_TOKENS: &[(&str, &str)] = &[
    ("{any}", "Anything (.*?)"),
    ("{word}", "Word segment"),
    ("{letters}", "Letters only"),
    ("{digits}", "Digits (0-9)"),
    ("{number}", "Number (1,234.56)"),
    ("{date}", "Date (YYYY-MM-DD)"),
    ("{?vendor:word}", "Capture 'vendor'"),
    ("{?id:digits}", "Capture 'id'"),
    ("{?inv_date:date}", "Capture 'inv_date'"),
];

pub const ACTION_TOKENS: &[(&str, &str)] = &[
    ("{name}", "Filename stem"),
    ("{ext}", "Extension"),
    ("{fullname}", "Full filename"),
    ("{parent}", "Parent folder"),
    ("{kind}", "File kind"),
    ("{counter:3}", "Counter (001)"),
    ("{date_now:%Y-%m-%d}", "Today's date"),
    ("{date_modified:%Y}", "Modified year"),
    ("{date_modified:%m}", "Modified month"),
    ("{date_modified:%Y-%m-%d}", "Modified date"),
    ("{name|slug}", "Slugified name"),
];

/// Compiled Hazel-style match pattern with optional named capture tokens.
pub struct CompiledPattern {
    pub regex: Regex,
    pub capture_names: Vec<String>,
}

/// Compile a Hazel-style match pattern into a Rust Regex.
/// Supports:
/// - `{any}` -> `.*?`
/// - `{word}` -> `[\p{L}\p{N}_-]+`
/// - `{letters}` -> `\p{L}+`
/// - `{digits}` -> `\d+`
/// - `{number}` -> `\d{1,3}(?:,\d{3})*(?:\.\d+)?|\d+(?:\.\d+)?`
/// - `{date}` -> `\d{4}[-_.]\d{2}[-_.]\d{2}|\d{2}[-_.]\d{2}[-_.]\d{4}`
/// - `{date:%Y-%m-%d}` -> regex built from strftime tokens
/// - `{?name:token}` -> named capture group using any built-in token or raw regex
/// - `*` outside braces -> `.*?`
/// All other characters are escaped literally so `.`, `(`, `[` work safely.
pub fn compile_match_pattern(pattern: &str) -> Result<CompiledPattern, String> {
    compile_match_pattern_opts(pattern, false, true)
}

pub fn compile_match_pattern_opts(
    pattern: &str,
    case_sensitive: bool,
    anchored: bool,
) -> Result<CompiledPattern, String> {
    let mut rx = String::new();
    let mut capture_names = Vec::new();
    if anchored {
        rx.push('^');
    }

    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '{' {
            // Find matching closing brace (respecting nested braces like {2,4})
            let start = i + 1;
            let mut depth = 1;
            let mut j = start;
            while j < chars.len() && depth > 0 {
                if chars[j] == '{' {
                    depth += 1;
                } else if chars[j] == '}' {
                    depth -= 1;
                }
                if depth > 0 {
                    j += 1;
                }
            }
            if depth != 0 {
                return Err("Unclosed '{' in pattern.".into());
            }
            let inner: String = chars[start..j].iter().collect();
            let piece = translate_token(&inner, &mut capture_names)?;
            rx.push_str(&piece);
            i = j + 1;
        } else if ch == '*' {
            rx.push_str(".*?");
            i += 1;
        } else if ch == '?' {
            rx.push('.');
            i += 1;
        } else {
            rx.push_str(&regex::escape(&ch.to_string()));
            i += 1;
        }
    }

    if anchored {
        rx.push('$');
    }

    let regex = RegexBuilder::new(&rx)
        .case_insensitive(!case_sensitive)
        .dot_matches_new_line(true)
        .size_limit(REGEX_SIZE_LIMIT)
        .dfa_size_limit(REGEX_SIZE_LIMIT)
        .build()
        .map_err(|e| e.to_string())?;

    Ok(CompiledPattern {
        regex,
        capture_names,
    })
}

fn translate_token(inner: &str, capture_names: &mut Vec<String>) -> Result<String, String> {
    if let Some(rest) = inner.strip_prefix('?') {
        let (cap_name, spec) = rest
            .split_once(':')
            .ok_or_else(|| format!("Custom capture '{{{inner}}}' needs ':type', e.g. {{?vendor:word}}"))?;
        let cap_name = cap_name.trim();
        if cap_name.is_empty()
            || !cap_name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!("Invalid capture name '{cap_name}'. Use letters, digits, or '_'."));
        }
        let sub = token_body_to_regex(spec.trim(), true)?;
        capture_names.push(cap_name.to_string());
        Ok(format!("(?P<{cap_name}>{sub})"))
    } else {
        token_body_to_regex(inner.trim(), false)
    }
}

fn token_body_to_regex(spec: &str, allow_raw_regex: bool) -> Result<String, String> {
    if let Some(fmt) = spec.strip_prefix("date:") {
        return Ok(strftime_to_regex(fmt));
    }
    match spec {
        "any" => Ok(".*?".into()),
        "word" => Ok(r"[\p{L}\p{N}_-]+".into()),
        "letters" => Ok(r"\p{L}+".into()),
        "digits" => Ok(r"\d+".into()),
        "number" => Ok(r"(?:\d{1,3}(?:,\d{3})+(?:\.\d+)?|\d+(?:\.\d+)?)".into()),
        "date" => Ok(r"(?:\d{4}[-_.]\d{2}[-_.]\d{2}|\d{2}[-_.]\d{2}[-_.]\d{4})".into()),
        other if allow_raw_regex => {
            // Validate user regex fragment with memory limits.
            RegexBuilder::new(other)
                .size_limit(REGEX_SIZE_LIMIT)
                .dfa_size_limit(REGEX_SIZE_LIMIT)
                .build()
                .map_err(|e| format!("Invalid capture regex '{other}': {e}"))?;
            Ok(other.to_string())
        }
        other => Err(format!("Unknown token '{{{other}}}'. Try {{word}}, {{digits}}, {{number}}, {{date}}, {{any}}, or {{?name:word}}.")),
    }
}

fn strftime_to_regex(fmt: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && i + 1 < chars.len() {
            match chars[i + 1] {
                'Y' => out.push_str(r"\d{4}"),
                'y' | 'm' | 'd' | 'H' | 'M' | 'S' => out.push_str(r"\d{2}"),
                'b' | 'B' => out.push_str(r"[A-Za-z]{3,9}"),
                '%' => out.push('%'),
                other => {
                    out.push('%');
                    out.push_str(&regex::escape(&other.to_string()));
                }
            }
            i += 2;
        } else {
            out.push_str(&regex::escape(&chars[i].to_string()));
            i += 1;
        }
    }
    out
}

/// Match `text` against a Hazel-style pattern and extract any named captures.
pub fn match_pattern(
    pattern: &str,
    text: &str,
    case_sensitive: bool,
    anchored: bool,
) -> Result<Option<HashMap<String, String>>, String> {
    let compiled = compile_match_pattern_opts(pattern, case_sensitive, anchored)?;
    let Some(caps) = compiled.regex.captures(text) else {
        return Ok(None);
    };
    let mut map = HashMap::new();
    for name in &compiled.capture_names {
        if let Some(m) = caps.name(name) {
            map.insert(name.clone(), m.as_str().to_string());
        }
    }
    Ok(Some(map))
}

/// Match a simple shell-style glob (case-insensitive) such as `*.part` or `.~lock.*`.
pub fn matches_glob(glob: &str, filename: &str) -> bool {
    compile_match_pattern_opts(glob, false, true)
        .map(|c| c.regex.is_match(filename))
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct TemplateContext<'a> {
    pub meta: &'a FileMetadata,
    pub rule_name: &'a str,
    pub folder_name: &'a str,
    pub captures: &'a HashMap<String, String>,
    pub counter: u64,
    pub now: DateTime<Utc>,
}

/// Expand an action template such as `{date_modified:%Y-%m-%d}_{vendor|slug}_{counter:3}.{ext}`.
pub fn expand_template(template: &str, ctx: &TemplateContext<'_>) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '{' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|c| *c == '}') {
                let end = i + 1 + rel_end;
                let expr: String = chars[i + 1..end].iter().collect();
                let resolved = resolve_action_token(&expr, ctx);
                out.push_str(&resolved);
                i = end + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }

    // Avoid accidental trailing dot when `{ext}` is empty (e.g. folders or extensionless files).
    if ctx.meta.extension.is_empty() && template.contains(".{ext}") && out.ends_with('.') {
        out.pop();
    }
    out
}

fn resolve_action_token(expr: &str, ctx: &TemplateContext<'_>) -> String {
    let parts: Vec<&str> = expr.split('|').collect();
    let core = parts[0].trim();
    let mut value = lookup_token_value(core, ctx);

    for modifier in &parts[1..] {
        value = apply_modifier(&value, modifier.trim());
    }
    value
}

fn lookup_token_value(core: &str, ctx: &TemplateContext<'_>) -> String {
    if let Some(fmt) = core.strip_prefix("date_now:") {
        return ctx.now.with_timezone(&Local).format(fmt).to_string();
    }
    if let Some(fmt) = core.strip_prefix("date_modified:") {
        return ctx
            .meta
            .modified
            .with_timezone(&Local)
            .format(fmt)
            .to_string();
    }
    if let Some(fmt) = core.strip_prefix("date_added:") {
        return ctx.meta.added.with_timezone(&Local).format(fmt).to_string();
    }
    if let Some(fmt) = core.strip_prefix("date_accessed:") {
        return ctx
            .meta
            .accessed
            .with_timezone(&Local)
            .format(fmt)
            .to_string();
    }
    if let Some(width_str) = core.strip_prefix("counter:") {
        let width: usize = width_str.parse().unwrap_or(1);
        return format!("{:0width$}", ctx.counter, width = width);
    }

    match core {
        "name" => ctx.meta.stem.clone(),
        "ext" => ctx.meta.extension.clone(),
        "fullname" => ctx.meta.full_name.clone(),
        "parent" => ctx.meta.parent_name.clone(),
        "kind" => ctx.meta.kind.label().to_string(),
        "size" => format_bytes(ctx.meta.size),
        "rule" => ctx.rule_name.to_string(),
        "folder" => ctx.folder_name.to_string(),
        "counter" => ctx.counter.to_string(),
        "date_now" => ctx.now.with_timezone(&Local).format("%Y-%m-%d").to_string(),
        "date_modified" => ctx
            .meta
            .modified
            .with_timezone(&Local)
            .format("%Y-%m-%d")
            .to_string(),
        "date_added" => ctx
            .meta
            .added
            .with_timezone(&Local)
            .format("%Y-%m-%d")
            .to_string(),
        "date_accessed" => ctx
            .meta
            .accessed
            .with_timezone(&Local)
            .format("%Y-%m-%d")
            .to_string(),
        other => ctx
            .captures
            .get(other)
            .cloned()
            .unwrap_or_else(|| format!("{{{other}}}")),
    }
}

fn apply_modifier(val: &str, modifier: &str) -> String {
    if modifier == "lower" {
        return val.to_lowercase();
    }
    if modifier == "upper" {
        return val.to_uppercase();
    }
    if modifier == "trim" {
        return val.trim().to_string();
    }
    if modifier == "title" {
        return val
            .split_whitespace()
            .map(|w| {
                let mut ch = w.chars();
                match ch.next() {
                    Some(first) => first.to_uppercase().to_string() + &ch.as_str().to_lowercase(),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" ");
    }
    if modifier == "slug" {
        let mut out = String::with_capacity(val.len());
        let mut prev_dash = false;
        for ch in val.chars() {
            if ch.is_ascii_alphanumeric() {
                out.push(ch.to_ascii_lowercase());
                prev_dash = false;
            } else if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dash = true;
            }
        }
        return out.trim_end_matches('-').to_string();
    }
    if let Some(n_str) = modifier.strip_prefix("max:") {
        if let Ok(n) = n_str.parse::<usize>() {
            return val.chars().take(n).collect();
        }
    }
    if let Some(rest) = modifier.strip_prefix("replace:") {
        if let Some((from, to)) = rest.split_once(':') {
            return val.replace(from, to);
        }
    }
    val.to_string()
}

/// Returns true if `c` is a Unicode bidirectional override/isolate control character
/// or an ASCII/Unicode control character that should never appear in filenames or UI labels.
pub fn is_unsafe_control_or_bidi(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{200E}' | '\u{200F}' | '\u{061C}'
        )
}

/// Sanitize a single filename component produced by template expansion so `/`, `\0`,
/// `..`, leading dots (dotfiles), or control/bidi characters cannot escape or hide files.
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !is_unsafe_control_or_bidi(*c))
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "untitled".into()
    } else {
        trimmed.to_string()
    }
}

/// Strictly validate that a static or expanded Rename pattern/output represents a single
/// safe filename component (no `/`, `\`, `\0`, `.`, `..`, leading `.`, or control/bidi chars).
pub fn validate_rename_component(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Rename pattern cannot be empty.".into());
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains('\0') {
        return Err("Rename cannot contain path separators or NUL bytes.".into());
    }
    if trimmed == "." || trimmed == ".." || trimmed.starts_with('.') {
        return Err("Rename cannot produce '.', '..', or a hidden dotfile.".into());
    }
    if trimmed.chars().any(is_unsafe_control_or_bidi) {
        return Err("Rename cannot contain control or bidirectional override characters.".into());
    }
    Ok(trimmed.to_string())
}

/// Sanitize a single expanded token value before inserting it into a destination path
/// template so captured tokens can never inject `/`, `\`, `..`, or dotdir segments (`.ssh`).
pub fn sanitize_path_token_value(val: &str) -> String {
    let cleaned: String = val
        .chars()
        .filter(|c| !is_unsafe_control_or_bidi(*c))
        .map(|c| if c == '/' || c == '\\' { '_' } else { c })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "item".into()
    } else {
        trimmed.replace("..", "_")
    }
}

/// Expand a template intended for a destination directory path: literal `/` separators in
/// the template itself are preserved, while every `{token}` expansion is sanitized as a
/// single non-hidden path component (blocking captured tokens from injecting `/`, `..`, or `.ssh`).
pub fn expand_template_safe_path(template: &str, ctx: &TemplateContext<'_>) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        if chars[i] == '{' {
            if let Some(rel_end) = chars[i + 1..].iter().position(|c| *c == '}') {
                let end = i + 1 + rel_end;
                let expr: String = chars[i + 1..end].iter().collect();
                let resolved = resolve_action_token(&expr, ctx);
                out.push_str(&sanitize_path_token_value(&resolved));
                i = end + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Sanitize a relative subfolder path produced by `SortIntoSubfolder`, rejecting `..` traversal
/// and hidden dotdir segments.
pub fn sanitize_relative_subpath(raw: &str) -> std::path::PathBuf {
    let mut pb = std::path::PathBuf::new();
    for seg in raw.split(['/', '\\']) {
        let cleaned: String = seg
            .chars()
            .filter(|c| !is_unsafe_control_or_bidi(*c))
            .collect();
        let trimmed = cleaned.trim().trim_start_matches('.');
        if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
            continue;
        }
        pb.push(trimmed);
    }
    pb
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::FileKind;
    use std::path::PathBuf;

    fn sample_meta() -> FileMetadata {
        FileMetadata {
            path: PathBuf::from("/tmp/Acme Invoice 2026-12-01.pdf"),
            full_name: "Acme Invoice 2026-12-01.pdf".into(),
            stem: "Acme Invoice 2026-12-01".into(),
            extension: "pdf".into(),
            parent_name: "Downloads".into(),
            kind: FileKind::Pdf,
            size: 2048,
            modified: Utc::now(),
            accessed: Utc::now(),
            added: Utc::now(),
            is_dir: false,
            is_symlink: false,
            is_hidden: false,
            is_locked: false,
            tags: vec![],
            comment: String::new(),
            source_url: String::new(),
            subfile_count: None,
        }
    }

    #[test]
    fn match_with_custom_captures() {
        let caps = match_pattern(
            "{?vendor:word} Invoice {?inv_date:date}",
            "Acme Invoice 2026-12-01",
            false,
            true,
        )
        .unwrap()
        .expect("should match");
        assert_eq!(caps.get("vendor").unwrap(), "Acme");
        assert_eq!(caps.get("inv_date").unwrap(), "2026-12-01");
    }

    #[test]
    fn match_numbers_with_commas_and_decimals() {
        let caps = match_pattern(
            "Total: ${?amount:number}",
            "Grand Total: $1,234.56 USD",
            false,
            false,
        )
        .unwrap()
        .expect("should match");
        assert_eq!(caps.get("amount").unwrap(), "1,234.56");
    }

    #[test]
    fn template_expansion_with_modifiers() {
        let meta = sample_meta();
        let mut caps = HashMap::new();
        caps.insert("vendor".into(), "Acme Corp".into());
        let ctx = TemplateContext {
            meta: &meta,
            rule_name: "Invoices",
            folder_name: "Downloads",
            captures: &caps,
            counter: 7,
            now: Utc::now(),
        };
        let out = expand_template("{vendor|slug}_{counter:3}.{ext}", &ctx);
        assert_eq!(out, "acme-corp_007.pdf");
    }
}
