//! Drop-an-example local file fingerprinting, PII document scrubbing, goal parsing,
//! and shared `AI Smart Match` IPC types (`filbert-core`, 100% offline pure Rust).

use crate::ai_privacy::redact_filename;
use crate::config::{
    Action, ArchiveFormat, CollisionPolicy, Condition, ConditionGroup, ConditionNode,
    ConditionTarget, MatchMode, Operator, Rule, RuleOrigin, RuleScope, SizeUnit, TimeUnit,
};
use crate::metadata::{FileKind, FileMetadata, PdfInfo};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use uuid::Uuid;

/// JSON request piped to the isolated `filbert-ai-worker` helper binary on stdin.
/// Never carries API keys or raw filesystem paths outside the local-only `local_page1_png_path`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartMatchRequest {
    pub prompt: String,
    /// When `false` (default), `filbert-ai-worker` ONLY allows loopback local providers
    /// (Ollama / local OpenAI-compatible). Cloud providers are strictly refused.
    pub allow_cloud: bool,
    pub file_kind: String,
    pub file_extension: String,
    pub filename_shape: String,
    pub origin_domain: String,
    pub pdf_metadata_summary: String,
    pub scrubbed_text: String,
    /// Optional local temporary PNG of PDF page 1 — ONLY attached to local Ollama vision calls.
    /// Strictly ignored and never read/sent for any cloud API call.
    #[serde(default)]
    pub local_page1_png_path: Option<String>,
}

/// Strict JSON verdict returned by `filbert-ai-worker` on stdout.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartMatchResponse {
    pub matched: bool,
    pub confidence: f32,
    pub reason: String,
    pub provider_label: String,
}

/// Compute a deterministic cache key for `(file_sha256, prompt, provider_mode)`.
pub fn ai_cache_key(
    file_sha256: &str,
    prompt: &str,
    allow_cloud: bool,
    provider_tag: &str,
) -> String {
    let mut h = Sha256::new();
    h.update(prompt.trim().to_lowercase().as_bytes());
    let prompt_digest = h.finalize();
    let mut prompt_hex = String::with_capacity(16);
    for b in &prompt_digest[..8] {
        prompt_hex.push_str(&format!("{b:02x}"));
    }
    let scope = if allow_cloud { "cloud" } else { "local" };
    format!("{file_sha256}|{prompt_hex}|{scope}|{provider_tag}")
}

/// Parse only the clean domain host from `user.xdg.origin.url` (e.g. `ship.ebay.com`),
/// stripping paths, query strings, tokens, and credentials.
pub fn extract_origin_domain(source_url: &str) -> Option<String> {
    let trimmed = source_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let after_scheme = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed);
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .trim();
    // Strip userinfo if present
    let host_port = authority.rsplit('@').next().unwrap_or(authority);
    let host = host_port
        .split(':')
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches("www.")
        .to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') || host.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    Some(host)
}

/// Return a compact registrable-ish domain suffix (e.g. `ship.ebay.com` -> `ebay.com`).
pub fn root_domain(host: &str) -> String {
    let parts: Vec<&str> = host.split('.').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
    } else {
        host.to_string()
    }
}

/// Scrub personal information (addresses, ZIP codes, emails, phones, tracking/account numbers,
/// dollar amounts, home paths) from extracted document or OCR text before any AI inspection.
pub fn scrub_document_text(raw: &str) -> String {
    static RE_EMAIL: OnceLock<Regex> = OnceLock::new();
    static RE_PHONE: OnceLock<Regex> = OnceLock::new();
    static RE_LONG_DIGITS: OnceLock<Regex> = OnceLock::new();
    static RE_STREET: OnceLock<Regex> = OnceLock::new();
    static RE_PO_BOX: OnceLock<Regex> = OnceLock::new();
    static RE_STATE_ZIP: OnceLock<Regex> = OnceLock::new();
    static RE_AMOUNT: OnceLock<Regex> = OnceLock::new();
    static RE_HOME: OnceLock<Regex> = OnceLock::new();

    let mut out = raw.to_string();

    if let Some(home) = dirs::home_dir() {
        let home_str = home.to_string_lossy();
        if !home_str.is_empty() {
            out = out.replace(home_str.as_ref(), "~");
        }
    }
    if let Ok(user) = std::env::var("USER") {
        if user.len() >= 3 {
            out = out.replace(&user, "[USER]");
        }
    }

    let re_home = RE_HOME.get_or_init(|| Regex::new(r"/home/[A-Za-z0-9._-]+").unwrap());
    out = re_home.replace_all(&out, "/home/[USER]").into_owned();

    let re_email =
        RE_EMAIL.get_or_init(|| Regex::new(r"(?i)[A-Z0-9._%+-]+@[A-Z0-9.-]+\.[A-Z]{2,}").unwrap());
    out = re_email.replace_all(&out, "[EMAIL]").into_owned();

    let re_phone = RE_PHONE.get_or_init(|| {
        Regex::new(r"(?x)\b(?:\+?1[-.\s]?)?(?:\(\d{3}\)|\d{3})[-.\s]\d{3}[-.\s]\d{4}\b").unwrap()
    });
    out = re_phone.replace_all(&out, "[PHONE]").into_owned();

    let re_po_box =
        RE_PO_BOX.get_or_init(|| Regex::new(r"(?i)\bP\.?\s*O\.?\s*BOX\s+[A-Z0-9-]+\b").unwrap());
    out = re_po_box.replace_all(&out, "[ADDRESS]").into_owned();

    let re_street = RE_STREET.get_or_init(|| {
        Regex::new(
            r"(?i)\b\d{1,6}\s+(?:[NESW]\.?\s+)?[A-Z0-9][A-Z0-9\s.'-]{1,32}\s+(?:ST|STREET|AVE|AVENUE|RD|ROAD|DR|DRIVE|LN|LANE|BLVD|BOULEVARD|CT|COURT|WAY|PL|PLACE|PKWY|CIR|CIRCLE|TER|TERRACE)\b\.?(?:\s+(?:APT|STE|SUITE|UNIT|#)\s*[A-Z0-9-]+)?",
        )
        .unwrap()
    });
    out = re_street.replace_all(&out, "[ADDRESS]").into_owned();

    let re_state_zip = RE_STATE_ZIP
        .get_or_init(|| Regex::new(r"\b[A-Z]{2}\s+\d{5}(?:-\d{4})?\b").unwrap());
    out = re_state_zip.replace_all(&out, "[STATE_ZIP]").into_owned();

    let re_long_digits =
        RE_LONG_DIGITS.get_or_init(|| Regex::new(r"\b(?:\d[\s-]?){6,}\d\b").unwrap());
    out = re_long_digits.replace_all(&out, "[ID]").into_owned();

    let re_amount =
        RE_AMOUNT.get_or_init(|| Regex::new(r"[$€£]\s?\d{1,3}(?:,\d{3})*(?:\.\d{2})?").unwrap());
    out = re_amount.replace_all(&out, "[AMOUNT]").into_owned();

    // Collapse whitespace noise while preserving readable lines and cap length at 3000 chars.
    let mut cleaned_lines = Vec::new();
    for line in out.lines() {
        let trimmed = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if !trimmed.is_empty() {
            cleaned_lines.push(trimmed);
        }
    }
    let joined = cleaned_lines.join("\n");
    if joined.chars().count() > 3000 {
        joined.chars().take(3000).collect()
    } else {
        joined
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClueKind {
    FileType,
    Origin,
    Pdf,
    Text,
    AiFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExampleClue {
    pub label: String,
    pub kind: ClueKind,
}

/// Strictly redacted structural fingerprint of a dropped example file, safe to share
/// with optional cloud AI refinement (never includes personal names, addresses, or tracking IDs).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RedactedExampleSummary {
    pub kind: String,
    pub extension: String,
    pub filename_shape: String,
    pub origin_domain: Option<String>,
    pub pdf_producer: Option<String>,
    pub pdf_creator: Option<String>,
    pub pdf_pages: Option<u32>,
    pub pdf_page_size: Option<String>,
    pub is_shipping_label_pdf: bool,
    pub has_text_layer: bool,
    pub recognized_markers: Vec<String>,
}

/// Local inspection of a user-dropped example file.
#[derive(Debug, Clone)]
pub struct ExampleInspection {
    pub path: PathBuf,
    pub meta: FileMetadata,
    pub origin_domain: Option<String>,
    pub pdf_info: Option<PdfInfo>,
    pub has_text_layer: bool,
    pub text_diagnostic: Option<String>,
    pub scrubbed_text: String,
    pub recognized_markers: Vec<String>,
    pub clues: Vec<ExampleClue>,
}

impl ExampleInspection {
    pub fn redacted_summary(&self) -> RedactedExampleSummary {
        RedactedExampleSummary {
            kind: self.meta.kind.key().to_string(),
            extension: self.meta.extension.to_lowercase(),
            filename_shape: redact_filename(&self.meta.full_name),
            origin_domain: self.origin_domain.clone(),
            pdf_producer: self
                .pdf_info
                .as_ref()
                .map(|p| p.producer.clone())
                .filter(|s| !s.is_empty()),
            pdf_creator: self
                .pdf_info
                .as_ref()
                .map(|p| p.creator.clone())
                .filter(|s| !s.is_empty()),
            pdf_pages: self.pdf_info.as_ref().and_then(|p| p.pages),
            pdf_page_size: self.pdf_info.as_ref().and_then(|p| p.page_size_label()),
            is_shipping_label_pdf: self
                .pdf_info
                .as_ref()
                .is_some_and(PdfInfo::is_shipping_label_size),
            has_text_layer: self.has_text_layer,
            recognized_markers: self.recognized_markers.clone(),
        }
    }
}

/// Recognized structural document/carrier/vendor markers (generic platform/document strings,
/// never personal names).
const RECOGNIZED_DOC_MARKERS: &[&str] = &[
    "USPS GROUND ADVANTAGE",
    "USPS PRIORITY MAIL",
    "PRIORITY MAIL",
    "FIRST-CLASS PACKAGE",
    "UNITED STATES POSTAL SERVICE",
    "Pitney Bowes",
    "eBay",
    "UPS GROUND",
    "FedEx",
    "DHL",
    "Amazon",
    "Shipping Label",
    "Return Label",
    "Invoice",
    "Receipt",
    "Statement",
    "Tax Return",
    "Form W-2",
    "Form 1099",
    "Boarding Pass",
    "Order Confirmation",
];

const KNOWN_LABEL_PRODUCERS: &[&str] = &[
    "Pitney Bowes",
    "eBay",
    "Endicia",
    "Stamps.com",
    "EasyPost",
    "Shippo",
    "Pirate Ship",
    "USPS",
    "UPS",
    "FedEx",
];

pub fn inspect_example_file(path: &Path) -> std::io::Result<ExampleInspection> {
    let meta = FileMetadata::from_path(path)?;
    let origin_domain = extract_origin_domain(&meta.source_url);
    let pdf_info = meta.read_pdf_info();

    let (has_text_layer, scrubbed_text, text_diagnostic) = match meta.read_text_preview_detailed() {
        Ok(raw) if !raw.trim().is_empty() => (true, scrub_document_text(&raw), None),
        Ok(_) => (false, String::new(), None),
        Err(reason) => (false, String::new(), Some(reason.to_string())),
    };

    let mut combined_for_markers = scrubbed_text.clone();
    if let Some(ref pi) = pdf_info {
        combined_for_markers.push('\n');
        combined_for_markers.push_str(&pi.searchable_summary());
    }
    let lower_combined = combined_for_markers.to_lowercase();
    let mut recognized_markers = Vec::new();
    for &marker in RECOGNIZED_DOC_MARKERS {
        if lower_combined.contains(&marker.to_lowercase()) {
            recognized_markers.push(marker.to_string());
        }
    }

    let mut clues = Vec::new();
    clues.push(ExampleClue {
        label: if meta.extension.is_empty() {
            meta.kind.label().to_string()
        } else {
            format!("{} (.{})", meta.kind.label(), meta.extension.to_lowercase())
        },
        kind: ClueKind::FileType,
    });

    if let Some(ref dom) = origin_domain {
        clues.push(ExampleClue {
            label: format!("From {dom}"),
            kind: ClueKind::Origin,
        });
    }

    if let Some(ref pi) = pdf_info {
        if let Some(sz) = pi.page_size_label() {
            let pages_note = pi
                .pages
                .map(|n| format!(" · {n} {}", if n == 1 { "page" } else { "pages" }))
                .unwrap_or_default();
            clues.push(ExampleClue {
                label: format!("PDF {sz}{pages_note}"),
                kind: ClueKind::Pdf,
            });
        }
        if !pi.producer.is_empty() {
            clues.push(ExampleClue {
                label: format!("Producer: {}", truncate_clue(&pi.producer, 28)),
                kind: ClueKind::Pdf,
            });
        } else if !pi.creator.is_empty() {
            clues.push(ExampleClue {
                label: format!("Creator: {}", truncate_clue(&pi.creator, 28)),
                kind: ClueKind::Pdf,
            });
        }
    }

    if let Some(first_marker) = recognized_markers.first() {
        clues.push(ExampleClue {
            label: format!("Text: \"{first_marker}\""),
            kind: ClueKind::Text,
        });
    } else if meta.kind == FileKind::Pdf && !has_text_layer {
        clues.push(ExampleClue {
            label: "Image-only PDF (no text layer)".into(),
            kind: ClueKind::AiFallback,
        });
    }

    Ok(ExampleInspection {
        path: path.to_path_buf(),
        meta,
        origin_domain,
        pdf_info,
        has_text_layer,
        text_diagnostic,
        scrubbed_text,
        recognized_markers,
        clues,
    })
}

fn truncate_clue(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let head: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{}…", head.trim_end())
    }
}

/// Confidence assessment returned by the deterministic natural-language parser.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ParseConfidence {
    #[default]
    High,
    Ambiguous {
        reasons: Vec<String>,
    },
}

/// Output of local draft synthesis from a natural-language goal and/or dropped example file(s).
#[derive(Debug, Clone)]
pub struct SynthesizedDraft {
    pub rule: Rule,
    pub clues: Vec<ExampleClue>,
    pub explanation: String,
    pub used_ai_smart_match: bool,
    pub confidence: ParseConfidence,
}

/// Parse plain-English goal + optional dropped example file(s) into a ready-to-review draft
/// automation. Works 100% locally with zero AI calls, parses compound clauses (`unless`/`except`,
/// subfolder grouping, tags, origin domains, relative time windows), and surfaces `ParseConfidence`
/// so ambiguous phrasing can seamlessly hand off to local Ollama when enabled.
pub fn synthesize_draft_from_goal_and_examples(
    goal: &str,
    examples: &[ExampleInspection],
    default_scope: RuleScope,
) -> SynthesizedDraft {
    let goal_trimmed = goal.trim();
    let (positive_raw, negative_raw) = split_exclusion_clause(goal_trimmed);
    let pos_trimmed = positive_raw.trim();
    let pos_lower = pos_trimmed.to_lowercase();

    let mut clues: Vec<ExampleClue> = examples
        .iter()
        .flat_map(|ex| ex.clues.iter().cloned())
        .collect();
    // Deduplicate identical clue labels while preserving order.
    let mut seen_clues = std::collections::HashSet::new();
    clues.retain(|c| seen_clues.insert(c.label.clone()));

    let mut conditions: Vec<ConditionNode> = Vec::new();
    let mut used_ai_smart_match = false;
    let mut matched_concrete_signal = !examples.is_empty();
    let mut explanation_parts: Vec<String> = Vec::new();

    // 1. Determine file kind from examples first, else from positive goal clause.
    let inferred_kind = infer_kind(examples, &pos_lower);
    if let Some(kind) = inferred_kind {
        matched_concrete_signal = true;
        conditions.push(ConditionNode::Leaf(Condition::new(
            ConditionTarget::Kind,
            Operator::Is,
            kind.key(),
        )));
    }

    // 2. Discover fingerprint from dropped example(s) if provided.
    if !examples.is_empty() {
        let shared_root_domain = find_shared_origin_domain(examples);
        let shared_pdf_producer = find_shared_pdf_producer(examples);
        let all_shipping_4x6 = examples.iter().all(|ex| {
            ex.pdf_info
                .as_ref()
                .is_some_and(PdfInfo::is_shipping_label_size)
        });
        let shared_markers = find_shared_markers(examples);
        let shared_prefix = find_shared_filename_prefix(examples);

        if let Some(dom) = shared_root_domain {
            conditions.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::SourceUrl,
                Operator::Contains,
                dom.clone(),
            )));
            explanation_parts.push(format!("Matched by browser download origin ({dom})"));
        } else if let Some(prod) = shared_pdf_producer {
            conditions.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::PdfMetadata,
                Operator::Contains,
                prod.clone(),
            )));
            explanation_parts.push(format!("Matched by PDF producer ({prod})"));
        } else if all_shipping_4x6 {
            conditions.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::PdfMetadata,
                Operator::Contains,
                "4x6 shipping label",
            )));
            explanation_parts.push("Matched by 4×6 shipping label PDF dimensions".into());
        } else if !shared_markers.is_empty() {
            if shared_markers.len() == 1 {
                conditions.push(ConditionNode::Leaf(Condition::new(
                    ConditionTarget::Contents,
                    Operator::Contains,
                    shared_markers[0].clone(),
                )));
            } else {
                let any_items = shared_markers
                    .iter()
                    .take(3)
                    .map(|m| {
                        ConditionNode::Leaf(Condition::new(
                            ConditionTarget::Contents,
                            Operator::Contains,
                            m.clone(),
                        ))
                    })
                    .collect();
                conditions.push(ConditionNode::Group(ConditionGroup::new(
                    MatchMode::Any,
                    any_items,
                )));
            }
            explanation_parts.push(format!(
                "Matched by document text ({})",
                shared_markers.iter().take(2).cloned().collect::<Vec<_>>().join(" / ")
            ));
        } else if examples
            .iter()
            .all(|ex| ex.meta.kind == FileKind::Pdf && !ex.has_text_layer)
        {
            let desc = derive_smart_match_description(pos_trimmed, examples);
            conditions.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::AiSmartMatch,
                Operator::Matches,
                desc.clone(),
            )));
            used_ai_smart_match = true;
            clues.push(ExampleClue {
                label: "Local AI Smart Match (Ollama Vision)".into(),
                kind: ClueKind::AiFallback,
            });
            explanation_parts.push(format!(
                "Image-only PDF has no text layer — using local AI Smart Match for \"{desc}\""
            ));
        } else if let Some(prefix) = shared_prefix {
            conditions.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::Name,
                Operator::StartsWith,
                prefix.clone(),
            )));
            explanation_parts.push(format!("Matched by filename prefix \"{prefix}\""));
        }
    } else if !pos_trimmed.is_empty() {
        // No dropped examples: check for a specific file extension first (e.g. "Move GIF files"
        // should match .gif specifically rather than every .png/.jpg image!), then semantic matchers.
        if let Some(ext) = infer_specific_extension(&pos_lower) {
            matched_concrete_signal = true;
            if ext != "pdf" {
                conditions.retain(|n| {
                    !matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::Kind)
                });
                conditions.push(ConditionNode::Leaf(Condition::new(
                    ConditionTarget::Extension,
                    Operator::Is,
                    ext.clone(),
                )));
                explanation_parts.push(format!("Matched .{ext} files"));
            }
        }

        if let Some((target, op, val, note)) = infer_goal_matcher(&pos_lower, pos_trimmed) {
            matched_concrete_signal = true;
            if target == ConditionTarget::AiSmartMatch {
                used_ai_smart_match = true;
                clues.push(ExampleClue {
                    label: "Local AI Smart Match".into(),
                    kind: ClueKind::AiFallback,
                });
            }
            conditions.push(ConditionNode::Leaf(Condition::new(target, op, val)));
            explanation_parts.push(note);
        }
    }

    // 2b. Positive XDG tag & origin domain matchers ("tagged work", "from amazon.com").
    if let Some(tag) = extract_tag_from_clause(pos_trimmed) {
        matched_concrete_signal = true;
        conditions.push(ConditionNode::Leaf(Condition::new(
            ConditionTarget::Tags,
            Operator::Contains,
            tag.clone(),
        )));
        explanation_parts.push(format!("Tagged \"{tag}\""));
    }
    if let Some(domain) = extract_origin_domain_from_clause(&pos_lower) {
        matched_concrete_signal = true;
        if !conditions.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::SourceUrl)
        }) {
            conditions.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::SourceUrl,
                Operator::Contains,
                domain.clone(),
            )));
            explanation_parts.push(format!("Downloaded from {domain}"));
        }
    }

    // 3. Parse optional age / calendar window threshold ("older than 24 hours", "last month", etc.).
    if let Some((op, num, unit)) = parse_time_threshold(&pos_lower) {
        matched_concrete_signal = true;
        conditions.push(ConditionNode::Leaf(Condition::with_time(
            ConditionTarget::DateModified,
            op,
            num.to_string(),
            unit,
        )));
    } else if pos_lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| matches!(w, "old" | "older" | "stale" | "expired" | "aging"))
    {
        matched_concrete_signal = true;
        let (num, unit) = if pos_lower.contains("label") {
            ("24", TimeUnit::Hours)
        } else {
            ("14", TimeUnit::Days)
        };
        conditions.push(ConditionNode::Leaf(Condition::with_time(
            ConditionTarget::DateModified,
            Operator::OlderThan,
            num,
            unit,
        )));
    }

    // 4. Parse optional size threshold ("larger than 50 MB").
    if let Some((op, num, unit)) = parse_size_threshold(&pos_lower) {
        matched_concrete_signal = true;
        conditions.push(ConditionNode::Leaf(Condition::with_size(
            ConditionTarget::Size,
            op,
            num,
            unit,
        )));
    }

    // 4b. Parse optional negative / exclusion clause ("unless tagged tax", "except final")
    //     into a nested MatchMode::None group so excluded files never match.
    if let Some(ref neg_clause) = negative_raw {
        let (neg_nodes, neg_summary) = parse_negative_clause(neg_clause);
        if !neg_nodes.is_empty() {
            conditions.push(ConditionNode::Group(ConditionGroup::new(
                MatchMode::None,
                neg_nodes,
            )));
            explanation_parts.push(format!("Excluding {neg_summary}"));
        }
    }

    // Guarantee at least one safe, non-surprising condition so the draft is valid.
    let mut ambiguity_reasons = Vec::new();
    if conditions.is_empty() || (!goal_trimmed.is_empty() && !matched_concrete_signal) {
        if conditions.is_empty() {
            let fallback_kind = inferred_kind.unwrap_or(FileKind::Document);
            conditions.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::Kind,
                Operator::Is,
                fallback_kind.key(),
            )));
        }
        if !goal_trimmed.is_empty() && !matched_concrete_signal {
            ambiguity_reasons.push(
                "No specific file type or keyword was recognized offline — defaulted to Documents."
                    .into(),
            );
        }
    }
    if has_unresolved_semantic_clause(&pos_lower) {
        ambiguity_reasons.push(
            "Semantic grouping or vague criteria (e.g. by vendor/client/topic) can be refined with AI."
                .into(),
        );
    }

    // 5. Infer action(s) from positive goal — strictly non-destructive unless user explicitly asked to trash/delete!
    let actions = infer_actions(pos_trimmed, &pos_lower, inferred_kind, examples);

    // 6. Craft a clean, human-readable automation title.
    let name = derive_rule_title(pos_trimmed, examples, &actions, inferred_kind);
    let explanation = if explanation_parts.is_empty() {
        "Built from your goal — click any step to adjust.".into()
    } else {
        explanation_parts.join(" · ")
    };

    let confidence = if ambiguity_reasons.is_empty() {
        ParseConfidence::High
    } else {
        ParseConfidence::Ambiguous {
            reasons: ambiguity_reasons,
        }
    };

    let rule = Rule {
        id: Uuid::new_v4().to_string(),
        name,
        enabled: false, // Always reviewed and explicitly enabled by the user.
        scope: default_scope,
        root_group: ConditionGroup::new(MatchMode::All, conditions),
        actions,
        description: if goal_trimmed.is_empty() {
            explanation.clone()
        } else {
            goal_trimmed.to_string()
        },
        max_subfolder_depth: 3,
        origin: RuleOrigin::User,
        ai_confirmed: false,
        ai_smart_match_allow_cloud: false,
    };

    SynthesizedDraft {
        rule,
        clues,
        explanation,
        used_ai_smart_match,
        confidence,
    }
}

/// Hint extracted from natural-language source clauses such as `"from downloads"`,
/// `"on desktop"`, `"in documents"`, or `"across all folders"`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceFolderHint {
    AllWatched,
    FolderPath(PathBuf),
}

/// Extract an explicit source/watched folder hint from a plain-English goal so prompts like
/// `"Delete screenshots on Desktop"` or `"Move movie files ... from downloads"` automatically
/// target the right watched folder instead of blindly using the default scope.
pub fn infer_source_folder_from_goal(goal: &str) -> Option<SourceFolderHint> {
    static RE_ALL: OnceLock<Regex> = OnceLock::new();
    static RE_SRC: OnceLock<Regex> = OnceLock::new();

    let lower = goal.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }

    let re_all = RE_ALL.get_or_init(|| {
        Regex::new(r"(?i)\b(?:across|in|from)\s+all\s+(?:watched\s+)?(?:folders|directories)\b|\beverywhere\b")
            .unwrap()
    });
    if re_all.is_match(&lower) {
        return Some(SourceFolderHint::AllWatched);
    }

    // Avoid misreading "put X in Movies" (where "in" introduces destination, not source).
    let starts_with_put = lower.starts_with("put ") || lower.starts_with("place ");
    let has_to = lower.contains(" to ") || lower.contains(" into ");

    let re_src = RE_SRC.get_or_init(|| {
        Regex::new(
            r"(?i)\b(from|in|on|inside|within)\s+(?:the\s+|my\s+)?(~/[A-Za-z0-9._/-]+|downloads?|desktop|documents?|docs|pictures?|photos?|videos?|movies?|music)(?:\s+folder|\s+directory)?\b",
        )
        .unwrap()
    });

    for caps in re_src.captures_iter(goal.trim()) {
        let prep = caps.get(1)?.as_str().to_ascii_lowercase();
        if starts_with_put && !has_to && prep == "in" {
            continue;
        }
        let raw_folder = caps.get(2)?.as_str().trim();
        let resolved = resolve_standard_or_home_folder(raw_folder);
        return Some(SourceFolderHint::FolderPath(resolved));
    }
    None
}

fn has_word(haystack_lower: &str, word: &str) -> bool {
    haystack_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

/// Detect when a prompt asks for a specific file extension (e.g. `"Move GIF files"`, `".mkv"`,
/// `"Delete zip files"`) without false-matching verbs like `"Zip old logs"` or `"move"` -> `"mov"`.
fn infer_specific_extension(goal_lower: &str) -> Option<String> {
    let first_word = goal_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .find(|s| !s.is_empty())
        .unwrap_or("");

    // Map token -> canonical extension (strictly whole-token matches so "move"/"movie" != "mov").
    const EXT_TOKENS: &[(&str, &str)] = &[
        ("gif", "gif"),
        ("gifs", "gif"),
        ("png", "png"),
        ("pngs", "png"),
        ("jpg", "jpg"),
        ("jpeg", "jpeg"),
        ("webp", "webp"),
        ("svg", "svg"),
        ("svgs", "svg"),
        ("heic", "heic"),
        ("mp4", "mp4"),
        ("mp4s", "mp4"),
        ("mkv", "mkv"),
        ("mkvs", "mkv"),
        ("mov", "mov"),
        ("avi", "avi"),
        ("webm", "webm"),
        ("mp3", "mp3"),
        ("mp3s", "mp3"),
        ("flac", "flac"),
        ("wav", "wav"),
        ("ogg", "ogg"),
        ("m4a", "m4a"),
        ("zip", "zip"),
        ("zips", "zip"),
        ("7z", "7z"),
        ("rar", "rar"),
        ("tgz", "tgz"),
        ("iso", "iso"),
        ("isos", "iso"),
        ("rpm", "rpm"),
        ("rpms", "rpm"),
        ("deb", "deb"),
        ("debs", "deb"),
        ("appimage", "appimage"),
        ("appimages", "appimage"),
        ("csv", "csv"),
        ("csvs", "csv"),
        ("tsv", "tsv"),
        ("xlsx", "xlsx"),
        ("xls", "xls"),
        ("docx", "docx"),
        ("pptx", "pptx"),
        ("epub", "epub"),
        ("epubs", "epub"),
        ("json", "json"),
        ("toml", "toml"),
        ("yaml", "yaml"),
        ("yml", "yml"),
        ("txt", "txt"),
        ("md", "md"),
    ];

    for (tok, ext) in EXT_TOKENS {
        // Don't treat leading verb "zip ..." ("zip old screenshots") as filtering for .zip files.
        if *ext == "zip" && first_word == "zip" && !goal_lower.contains("zip file") {
            continue;
        }
        if has_word(goal_lower, tok) {
            return Some((*ext).to_string());
        }
    }
    None
}

fn infer_kind(examples: &[ExampleInspection], goal_lower: &str) -> Option<FileKind> {
    if !examples.is_empty() {
        let first = examples[0].meta.kind;
        if examples.iter().all(|e| e.meta.kind == first) && first != FileKind::Other {
            return Some(first);
        }
    }
    if has_word(goal_lower, "pdf")
        || has_word(goal_lower, "pdfs")
        || goal_lower.contains("label")
        || goal_lower.contains("invoice")
        || goal_lower.contains("receipt")
    {
        return Some(FileKind::Pdf);
    }
    if goal_lower.contains("screenshot")
        || has_word(goal_lower, "image")
        || has_word(goal_lower, "images")
        || has_word(goal_lower, "photo")
        || has_word(goal_lower, "photos")
        || has_word(goal_lower, "picture")
        || has_word(goal_lower, "pictures")
        || has_word(goal_lower, "png")
        || has_word(goal_lower, "jpg")
        || has_word(goal_lower, "jpeg")
        || has_word(goal_lower, "gif")
        || has_word(goal_lower, "gifs")
        || has_word(goal_lower, "webp")
        || has_word(goal_lower, "heic")
        || has_word(goal_lower, "svg")
    {
        // Note: avoid inferring Image solely from destination "to Pictures" when another kind matched first,
        // so check Video/Audio/Archive/etc. before generic folder nouns if needed — handled below when
        // video/movie/audio/archive keywords appear!
    }
    if has_word(goal_lower, "video")
        || has_word(goal_lower, "videos")
        || has_word(goal_lower, "movie")
        || has_word(goal_lower, "movies")
        || has_word(goal_lower, "film")
        || has_word(goal_lower, "films")
        || has_word(goal_lower, "clip")
        || has_word(goal_lower, "clips")
        || has_word(goal_lower, "mp4")
        || has_word(goal_lower, "mkv")
        || has_word(goal_lower, "mov")
        || has_word(goal_lower, "webm")
        || has_word(goal_lower, "avi")
    {
        return Some(FileKind::Video);
    }
    if has_word(goal_lower, "audio")
        || has_word(goal_lower, "music")
        || has_word(goal_lower, "song")
        || has_word(goal_lower, "songs")
        || has_word(goal_lower, "podcast")
        || has_word(goal_lower, "podcasts")
        || has_word(goal_lower, "mp3")
        || has_word(goal_lower, "flac")
        || has_word(goal_lower, "wav")
        || has_word(goal_lower, "m4a")
    {
        return Some(FileKind::Audio);
    }
    if has_word(goal_lower, "appimage") || has_word(goal_lower, "appimages") {
        return Some(FileKind::AppImage);
    }
    if has_word(goal_lower, "iso")
        || has_word(goal_lower, "isos")
        || goal_lower.contains("disk image")
    {
        return Some(FileKind::DiskImage);
    }
    if goal_lower.contains("installer")
        || has_word(goal_lower, "rpm")
        || has_word(goal_lower, "rpms")
        || has_word(goal_lower, "deb")
        || has_word(goal_lower, "debs")
        || has_word(goal_lower, "flatpak")
    {
        return Some(FileKind::Installer);
    }
    if has_word(goal_lower, "archive")
        || has_word(goal_lower, "archives")
        || has_word(goal_lower, "zip")
        || has_word(goal_lower, "zips")
        || has_word(goal_lower, "tar")
        || has_word(goal_lower, "tarball")
        || has_word(goal_lower, "7z")
        || has_word(goal_lower, "rar")
    {
        return Some(FileKind::Archive);
    }
    if has_word(goal_lower, "spreadsheet")
        || has_word(goal_lower, "spreadsheets")
        || has_word(goal_lower, "csv")
        || has_word(goal_lower, "xlsx")
        || has_word(goal_lower, "xls")
    {
        return Some(FileKind::Spreadsheet);
    }
    if has_word(goal_lower, "presentation")
        || has_word(goal_lower, "presentations")
        || has_word(goal_lower, "slides")
        || has_word(goal_lower, "pptx")
    {
        return Some(FileKind::Presentation);
    }
    if has_word(goal_lower, "ebook")
        || has_word(goal_lower, "ebooks")
        || has_word(goal_lower, "epub")
        || has_word(goal_lower, "docx")
    {
        return Some(FileKind::Document);
    }
    if has_word(goal_lower, "font") || has_word(goal_lower, "fonts") {
        return Some(FileKind::Font);
    }
    if has_word(goal_lower, "text")
        || has_word(goal_lower, "note")
        || has_word(goal_lower, "notes")
        || has_word(goal_lower, "markdown")
        || has_word(goal_lower, "txt")
        || has_word(goal_lower, "log")
        || has_word(goal_lower, "logs")
    {
        return Some(FileKind::Text);
    }
    if goal_lower.contains("screenshot")
        || has_word(goal_lower, "image")
        || has_word(goal_lower, "images")
        || has_word(goal_lower, "photo")
        || has_word(goal_lower, "photos")
        || has_word(goal_lower, "picture")
        || has_word(goal_lower, "pictures")
        || has_word(goal_lower, "png")
        || has_word(goal_lower, "jpg")
        || has_word(goal_lower, "jpeg")
        || has_word(goal_lower, "gif")
        || has_word(goal_lower, "gifs")
        || has_word(goal_lower, "webp")
        || has_word(goal_lower, "heic")
        || has_word(goal_lower, "svg")
    {
        return Some(FileKind::Image);
    }
    if has_word(goal_lower, "document") || has_word(goal_lower, "documents") {
        // Only infer Document kind if "documents" wasn't solely the destination ("to Documents")
        if !goal_lower.contains("to documents") && !goal_lower.contains("into documents") {
            return Some(FileKind::Document);
        }
    }
    None
}

fn find_shared_origin_domain(examples: &[ExampleInspection]) -> Option<String> {
    let first = examples.first()?.origin_domain.as_ref()?;
    let root = root_domain(first);
    if examples
        .iter()
        .all(|e| e.origin_domain.as_ref().is_some_and(|d| root_domain(d) == root))
    {
        Some(root)
    } else {
        None
    }
}

fn find_shared_pdf_producer(examples: &[ExampleInspection]) -> Option<String> {
    for &known in KNOWN_LABEL_PRODUCERS {
        let needle = known.to_lowercase();
        let all_match = examples.iter().all(|e| {
            e.pdf_info.as_ref().is_some_and(|pi| {
                pi.producer.to_lowercase().contains(&needle)
                    || pi.creator.to_lowercase().contains(&needle)
                    || pi.title.to_lowercase().contains(&needle)
            })
        });
        if all_match {
            return Some(known.to_string());
        }
    }
    None
}

fn find_shared_markers(examples: &[ExampleInspection]) -> Vec<String> {
    let Some(first) = examples.first() else {
        return Vec::new();
    };
    first
        .recognized_markers
        .iter()
        .filter(|m| examples.iter().all(|e| e.recognized_markers.contains(m)))
        .cloned()
        .collect()
}

fn find_shared_filename_prefix(examples: &[ExampleInspection]) -> Option<String> {
    if examples.is_empty() {
        return None;
    }
    // Check well-known filename prefixes first (works even for 1 dropped file).
    let stem0 = &examples[0].meta.stem;
    for prefix in [
        "Screenshot",
        "Screen Shot",
        "IMG_",
        "PXL_",
        "DSC_",
        "Invoice",
        "Receipt",
        "Statement",
        "eBay",
        "Shipping",
        "Label",
    ] {
        if examples
            .iter()
            .all(|e| e.meta.stem.to_lowercase().starts_with(&prefix.to_lowercase()))
        {
            return Some(prefix.to_string());
        }
    }
    // For 2+ files, find longest common alpha prefix >= 4 chars (avoiding hex UUIDs).
    if examples.len() >= 2 {
        let mut common = stem0.clone();
        for ex in &examples[1..] {
            let mut next = String::new();
            for (a, b) in common.chars().zip(ex.meta.stem.chars()) {
                if a.eq_ignore_ascii_case(&b) {
                    next.push(a);
                } else {
                    break;
                }
            }
            common = next;
        }
        let trimmed = common.trim_end_matches(['_', '-', ' ']).to_string();
        if trimmed.len() >= 4 && trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
            return Some(trimmed);
        }
    }
    None
}

fn infer_goal_matcher(
    goal_lower: &str,
    goal_raw: &str,
) -> Option<(ConditionTarget, Operator, String, String)> {
    if goal_lower.contains("ebay") && goal_lower.contains("label") {
        return Some((
            ConditionTarget::AiSmartMatch,
            Operator::Matches,
            "eBay shipping label".into(),
            "Using local AI Smart Match so rasterized eBay/USPS labels are recognized automatically".into(),
        ));
    }
    if goal_lower.contains("shipping label") || goal_lower.contains("return label") {
        let label = if goal_lower.contains("return label") {
            "return shipping label"
        } else {
            "shipping label"
        };
        return Some((
            ConditionTarget::AiSmartMatch,
            Operator::Matches,
            label.into(),
            "Using local AI Smart Match for shipping labels (supports image-only PDFs)".into(),
        ));
    }
    if goal_lower.contains("screenshot") {
        return Some((
            ConditionTarget::Name,
            Operator::StartsWith,
            "Screenshot".into(),
            "Matched screenshots by filename prefix".into(),
        ));
    }
    if goal_lower.contains("invoice") {
        return Some((
            ConditionTarget::Contents,
            Operator::Contains,
            "invoice".into(),
            "Matched invoices by document text".into(),
        ));
    }
    if goal_lower.contains("receipt") {
        return Some((
            ConditionTarget::Contents,
            Operator::Contains,
            "receipt".into(),
            "Matched receipts by document text".into(),
        ));
    }
    if goal_lower.contains("medical")
        || goal_lower.contains("tax")
        || goal_lower.contains("meme")
        || goal_lower.contains("boarding pass")
        || goal_lower.contains("contract")
        || goal_lower.contains("resume")
    {
        let subject = extract_subject_phrase(goal_raw);
        return Some((
            ConditionTarget::AiSmartMatch,
            Operator::Matches,
            subject.clone(),
            format!("Using local AI Smart Match for \"{subject}\""),
        ));
    }
    None
}

fn derive_smart_match_description(goal_trimmed: &str, examples: &[ExampleInspection]) -> String {
    if !goal_trimmed.is_empty() {
        return extract_subject_phrase(goal_trimmed);
    }
    if let Some(ex) = examples.first() {
        if ex
            .pdf_info
            .as_ref()
            .is_some_and(PdfInfo::is_shipping_label_size)
        {
            return "shipping label".into();
        }
        return format!(
            "{} document like {}",
            ex.meta.kind.label(),
            redact_filename(&ex.meta.full_name)
        );
    }
    "matching document".into()
}

fn extract_subject_phrase(goal: &str) -> String {
    static RE_STRIP_LEAD: OnceLock<Regex> = OnceLock::new();
    static RE_STRIP_TAIL: OnceLock<Regex> = OnceLock::new();

    let re_lead = RE_STRIP_LEAD.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:please\s+)?(?:automatically\s+)?(?:trash|delete|remove|move|copy|put|send|sort|file|organize|archive|rename|clean\s+up)\s+(?:all\s+|my\s+|any\s+|old\s+)?",
        )
        .unwrap()
    });
    let re_tail = RE_STRIP_TAIL.get_or_init(|| {
        Regex::new(
            r"(?i)\s+(?:older\s+than|more\s+than|newer\s+than|after|from\s+\S+|in\s+\S+|on\s+\S+|to\s+.*|into\s+.*)$",
        )
        .unwrap()
    });

    let s = re_lead.replace(goal.trim(), "");
    let s = re_tail.replace(&s, "");
    let cleaned = s.trim().trim_matches(['"', '\'', '.']).to_string();
    if cleaned.len() >= 3 {
        cleaned
    } else {
        goal.trim().to_string()
    }
}

/// Split a plain-English goal into `(positive_clause, Option<negative_clause>)` on natural
/// exclusion keywords (`unless`, `except`, `excluding`, `but not`) so negative terms never
/// pollute positive subject, time, or destination extraction.
fn split_exclusion_clause(goal_trimmed: &str) -> (String, Option<String>) {
    static RE_EXCL: OnceLock<Regex> = OnceLock::new();
    let re = RE_EXCL.get_or_init(|| {
        Regex::new(r"(?i)\s+\b(?:unless|except(?:\s+for)?|excluding|but\s+not)\b\s+(.+)$")
            .unwrap()
    });
    if let Some(caps) = re.captures(goal_trimmed) {
        let full_match = caps.get(0).unwrap();
        let pos = goal_trimmed[..full_match.start()]
            .trim()
            .trim_end_matches([',', ';'])
            .trim()
            .to_string();
        let neg = caps.get(1).unwrap().as_str().trim().to_string();
        if !pos.is_empty() && !neg.is_empty() {
            return (pos, Some(neg));
        }
    }
    (goal_trimmed.to_string(), None)
}

fn extract_tag_from_clause(clause_raw: &str) -> Option<String> {
    static RE_TAG: OnceLock<Regex> = OnceLock::new();
    let re = RE_TAG.get_or_init(|| {
        Regex::new(
            r#"(?i)\b(?:tagged(?:\s+as|\s+with)?|with\s+tag|has\s+tag)\s+["']?([A-Za-z0-9_-]{2,32})["']?"#,
        )
        .unwrap()
    });
    re.captures(clause_raw)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

fn extract_origin_domain_from_clause(clause_lower: &str) -> Option<String> {
    static RE_DOM: OnceLock<Regex> = OnceLock::new();
    const ALLOWED_TLDS: &[&str] = &[
        "com", "org", "net", "io", "gov", "edu", "co", "uk", "de", "ca", "us", "app", "dev",
        "ai", "cc", "shop", "store", "me", "tv", "info", "biz",
    ];
    let re = RE_DOM.get_or_init(|| {
        Regex::new(
            r"(?i)\b(?:downloaded\s+from|from)\s+(?:https?://)?([a-z0-9-]+(?:\.[a-z0-9-]+)+)\b",
        )
        .unwrap()
    });
    for caps in re.captures_iter(clause_lower) {
        let dom = caps.get(1)?.as_str();
        let tld = dom.rsplit('.').next().unwrap_or("");
        if ALLOWED_TLDS.contains(&tld) {
            return Some(root_domain(dom));
        }
    }
    None
}

fn parse_negative_clause(neg_raw: &str) -> (Vec<ConditionNode>, String) {
    let trimmed = neg_raw
        .trim()
        .trim_matches(['"', '\'', '.', '!', ';'])
        .trim();
    let lower = trimmed.to_lowercase();
    let mut items = Vec::new();
    let mut summaries = Vec::new();

    if let Some(tag) = extract_tag_from_clause(trimmed) {
        items.push(ConditionNode::Leaf(Condition::new(
            ConditionTarget::Tags,
            Operator::Contains,
            tag.clone(),
        )));
        summaries.push(format!("tagged \"{tag}\""));
    }
    if let Some((op, num, unit)) = parse_time_threshold(&lower) {
        items.push(ConditionNode::Leaf(Condition::with_time(
            ConditionTarget::DateModified,
            op,
            num.to_string(),
            unit,
        )));
        summaries.push(format!("{} {} {}", op.label(), num, unit.label()));
    }
    if let Some((op, num, unit)) = parse_size_threshold(&lower) {
        items.push(ConditionNode::Leaf(Condition::with_size(
            ConditionTarget::Size,
            op,
            num.clone(),
            unit,
        )));
        summaries.push(format!("size {} {} {}", op.label(), num, unit.label()));
    }
    if let Some(dom) = extract_origin_domain_from_clause(&lower) {
        items.push(ConditionNode::Leaf(Condition::new(
            ConditionTarget::SourceUrl,
            Operator::Contains,
            dom.clone(),
        )));
        summaries.push(format!("from {dom}"));
    }
    if has_word(&lower, "locked") || lower.contains("read-only") {
        items.push(ConditionNode::Leaf(Condition::new(
            ConditionTarget::IsLocked,
            Operator::IsTrue,
            "",
        )));
        summaries.push("locked files".into());
    }
    if has_word(&lower, "hidden") {
        items.push(ConditionNode::Leaf(Condition::new(
            ConditionTarget::IsHidden,
            Operator::IsTrue,
            "",
        )));
        summaries.push("hidden files".into());
    }

    if items.is_empty() {
        if let Some(ext) = infer_specific_extension(&lower) {
            items.push(ConditionNode::Leaf(Condition::new(
                ConditionTarget::Extension,
                Operator::Is,
                ext.clone(),
            )));
            summaries.push(format!(".{ext} files"));
        } else {
            let mut token = trimmed;
            for prefix in [
                "they are ",
                "it is ",
                "files ",
                "file ",
                "named ",
                "called ",
                "name contains ",
                "containing ",
                "with ",
            ] {
                if token.len() > prefix.len() && token[..prefix.len()].eq_ignore_ascii_case(prefix)
                {
                    token = token[prefix.len()..].trim();
                }
            }
            let token = token.trim_matches(['"', '\'']).trim();
            if !token.is_empty() {
                items.push(ConditionNode::Leaf(Condition::new(
                    ConditionTarget::Name,
                    Operator::Contains,
                    token,
                )));
                summaries.push(format!("name containing \"{token}\""));
            }
        }
    }

    (items, summaries.join(" or "))
}

fn has_unresolved_semantic_clause(pos_lower: &str) -> bool {
    static RE_SEMANTIC_BY: OnceLock<Regex> = OnceLock::new();
    let re = RE_SEMANTIC_BY.get_or_init(|| {
        Regex::new(
            r"(?i)\bby\s+(?:vendor|sender|company|merchant|client|customer|author|topic|subject|project)\b",
        )
        .unwrap()
    });
    re.is_match(pos_lower)
}

fn infer_subfolder_grouping(goal_lower: &str) -> Option<String> {
    if goal_lower.contains("by year and month")
        || goal_lower.contains("by year/month")
        || goal_lower.contains("by month")
    {
        Some("{date_modified:%Y-%m}".into())
    } else if goal_lower.contains("by year") {
        Some("{date_modified:%Y}".into())
    } else if goal_lower.contains("by date") || goal_lower.contains("by day") {
        Some("{date_modified:%Y-%m-%d}".into())
    } else if goal_lower.contains("by kind")
        || goal_lower.contains("by file type")
        || goal_lower.contains("by type")
    {
        Some("{kind}".into())
    } else if goal_lower.contains("by extension") || goal_lower.contains("by format") {
        Some("{ext|lower}".into())
    } else {
        None
    }
}

fn word_or_digits_to_u64(s: &str) -> Option<u64> {
    if let Ok(n) = s.parse::<u64>() {
        return Some(n);
    }
    match s.to_ascii_lowercase().as_str() {
        "a" | "an" | "one" => Some(1),
        "two" | "couple" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "seven" => Some(7),
        "eight" => Some(8),
        "nine" => Some(9),
        "ten" => Some(10),
        "eleven" => Some(11),
        "twelve" => Some(12),
        "fourteen" => Some(14),
        "twenty-four" => Some(24),
        "thirty" => Some(30),
        _ => None,
    }
}

fn parse_time_threshold(goal_lower: &str) -> Option<(Operator, u64, TimeUnit)> {
    static RE_TIME: OnceLock<Regex> = OnceLock::new();
    static RE_CALENDAR: OnceLock<Regex> = OnceLock::new();
    if goal_lower.contains("fortnight") {
        return Some((Operator::OlderThan, 2, TimeUnit::Weeks));
    }
    let re = RE_TIME.get_or_init(|| {
        Regex::new(
            r"(?i)\b(older\s+than|more\s+than|over|at\s+least|after|past|newer\s+than|less\s+than|within|in\s+the\s+last)?\s*(\d{1,4}|twenty-four|fourteen|thirty|twelve|eleven|ten|nine|eight|seven|six|five|four|three|two|one|an|a)\s*(minutes?|mins?|hours?|hrs?|h|days?|d|weeks?|wks?|w|months?|mos?)\b(\s+old)?",
        )
        .unwrap()
    });
    for caps in re.captures_iter(goal_lower) {
        let qualifier = caps.get(1).map(|m| m.as_str().trim()).unwrap_or("");
        let num_raw = caps.get(2)?.as_str();
        let has_trailing_old = caps.get(4).is_some();
        // Avoid matching bare "a day" or bare numbers like "4x6" unless an age qualifier or "old" is present.
        if qualifier.is_empty()
            && !has_trailing_old
            && !goal_lower.contains("old")
            && !goal_lower.contains("age")
        {
            continue;
        }
        // If num_raw is "a" or "an", require an explicit age qualifier ("older than a week") or trailing "old" ("a week old").
        if matches!(num_raw, "a" | "an") && qualifier.is_empty() && !has_trailing_old {
            continue;
        }
        let Some(num) = word_or_digits_to_u64(num_raw) else {
            continue;
        };
        let unit_raw = caps.get(3)?.as_str().to_ascii_lowercase();
        let unit = if unit_raw.starts_with("min") {
            TimeUnit::Minutes
        } else if unit_raw.starts_with('h') {
            TimeUnit::Hours
        } else if unit_raw.starts_with('d') {
            TimeUnit::Days
        } else if unit_raw.starts_with('w') {
            TimeUnit::Weeks
        } else {
            TimeUnit::Months
        };
        let op = if qualifier.contains("newer") || qualifier.contains("less") {
            Operator::NewerThan
        } else if qualifier.contains("last") || qualifier.contains("within") {
            Operator::InTheLast
        } else {
            Operator::OlderThan
        };
        return Some((op, num, unit));
    }

    // Natural calendar windows ("today", "yesterday", "last week", "past month", "last quarter")
    let re_cal = RE_CALENDAR.get_or_init(|| {
        Regex::new(r"(?i)\b(today|yesterday|(?:last|past)\s+(?:week|month|quarter|year))\b")
            .unwrap()
    });
    if let Some(caps) = re_cal.captures(goal_lower) {
        let phrase = caps.get(1)?.as_str().to_ascii_lowercase();
        if phrase == "today" {
            return Some((Operator::InTheLast, 24, TimeUnit::Hours));
        } else if phrase == "yesterday" {
            return Some((Operator::InTheLast, 2, TimeUnit::Days));
        } else if phrase.ends_with("week") {
            return Some((Operator::InTheLast, 7, TimeUnit::Days));
        } else if phrase.ends_with("month") {
            return Some((Operator::InTheLast, 30, TimeUnit::Days));
        } else if phrase.ends_with("quarter") {
            return Some((Operator::InTheLast, 90, TimeUnit::Days));
        } else if phrase.ends_with("year") {
            return Some((Operator::InTheLast, 12, TimeUnit::Months));
        }
    }
    None
}

fn parse_size_threshold(goal_lower: &str) -> Option<(Operator, String, SizeUnit)> {
    static RE_SIZE: OnceLock<Regex> = OnceLock::new();
    let re = RE_SIZE.get_or_init(|| {
        Regex::new(
            r"(?i)(larger\s+than|bigger\s+than|over|greater\s+than|smaller\s+than|under|less\s+than)\s*(\d+(?:\.\d+)?)\s*(kb|mb|gb|bytes?)\b",
        )
        .unwrap()
    });
    let caps = re.captures(goal_lower)?;
    let qual = caps.get(1)?.as_str();
    let num = caps.get(2)?.as_str().to_string();
    let unit_str = caps.get(3)?.as_str().to_ascii_lowercase();
    let unit = match unit_str.as_str() {
        "kb" => SizeUnit::Kilobytes,
        "mb" => SizeUnit::Megabytes,
        "gb" => SizeUnit::Gigabytes,
        _ => SizeUnit::Bytes,
    };
    let op = if qual.contains("small") || qual.contains("under") || qual.contains("less") {
        Operator::LessThan
    } else {
        Operator::GreaterThan
    };
    Some((op, num, unit))
}

/// Extract an explicit destination folder phrase from natural language such as:
/// - `"Move movie files to the movies folder from downloads"` -> `Some("movies")`
/// - `"Move GIF files to Pictures"` -> `Some("Pictures")`
/// - `"Copy invoices from Downloads into ~/Documents/Finance/2027"` -> `Some("~/Documents/Finance/2027")`
/// - `"Put mp3 files in Music"` -> `Some("Music")`
fn extract_destination_phrase(goal_raw: &str, goal_lower: &str) -> Option<String> {
    static RE_TO_DEST: OnceLock<Regex> = OnceLock::new();
    static RE_PUT_IN: OnceLock<Regex> = OnceLock::new();
    static RE_TRAIL_CLAUSE: OnceLock<Regex> = OnceLock::new();

    let re_to = RE_TO_DEST.get_or_init(|| Regex::new(r"(?i)\b(?:to|into|onto)\s+(.+)$").unwrap());
    let re_put = RE_PUT_IN.get_or_init(|| {
        Regex::new(r"(?i)^(?:please\s+)?(?:automatically\s+)?(?:put|place)\s+.+?\s+(?:in|inside)\s+(.+)$")
            .unwrap()
    });
    let re_trail = RE_TRAIL_CLAUSE.get_or_init(|| {
        Regex::new(
            r"(?i)\s+(?:from|in|on|inside|within|across|older\s+than|newer\s+than|more\s+than|less\s+than|after|over|under|larger\s+than|bigger\s+than|smaller\s+than|when|if|tagged|with\s+tag|downloaded\s+from|by\s+(?:year|month|date|day|kind|type|file\s+type|extension|format|vendor|sender|company|merchant|client|customer|author|topic|subject|project))\b.*$",
        )
        .unwrap()
    });

    let raw_match = if let Some(caps) = re_to.captures(goal_raw.trim()) {
        caps.get(1).map(|m| m.as_str())
    } else if (goal_lower.starts_with("put ") || goal_lower.starts_with("place "))
        && !goal_lower.contains(" to ")
    {
        re_put
            .captures(goal_raw.trim())
            .and_then(|c| c.get(1).map(|m| m.as_str()))
    } else {
        None
    }?;

    let stripped = re_trail.replace(raw_match, "");
    let mut cand = stripped
        .trim()
        .trim_matches(['"', '\'', '.', ',', ';', '!'])
        .trim();

    for lead in ["the ", "my ", "our ", "a ", "an ", "folder ", "directory "] {
        if cand.len() > lead.len() && cand[..lead.len()].eq_ignore_ascii_case(lead) {
            cand = cand[lead.len()..].trim();
        }
    }
    for tail in [" folder", " directory", " dir"] {
        if cand.len() > tail.len()
            && cand[cand.len() - tail.len()..].eq_ignore_ascii_case(tail)
        {
            cand = cand[..cand.len() - tail.len()].trim();
        }
    }

    let lower_cand = cand.to_ascii_lowercase();
    if cand.is_empty()
        || matches!(
            lower_cand.as_str(),
            "trash" | "the trash" | "recycle bin" | "garbage" | "bin" | "zip"
        )
    {
        return None;
    }

    Some(cand.to_string())
}

/// Resolve a natural folder name or path (including macOS/Linux XDG aliases like `"movies"` ->
/// `~/Movies` if present on disk, else `~/Videos` via `dirs::video_dir()`) into a real `PathBuf`.
pub fn resolve_standard_or_home_folder(dest_raw: &str) -> PathBuf {
    let trimmed = dest_raw.trim().trim_matches('/');
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));

    if dest_raw.trim().starts_with("~/") {
        let rel = dest_raw.trim().trim_start_matches("~/");
        return sanitize_join(&home, rel);
    }
    if dest_raw.trim() == "~" {
        return home;
    }
    if dest_raw.trim().starts_with('/') {
        return PathBuf::from(dest_raw.trim());
    }

    let (first, rest) = match trimmed.split_once('/') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (trimmed, None),
    };

    let base = match first.to_ascii_lowercase().as_str() {
        // macOS/Hazel users frequently say "Movies" while Fedora/XDG uses ~/Videos:
        // honor ~/Movies if the user actually has that directory, otherwise use XDG Videos!
        "movies" | "movie" | "films" | "film" => {
            let movies_dir = home.join("Movies");
            if movies_dir.is_dir() {
                movies_dir
            } else {
                dirs::video_dir().unwrap_or_else(|| home.join("Videos"))
            }
        }
        "videos" | "video" => dirs::video_dir().unwrap_or_else(|| home.join("Videos")),
        "pictures" | "picture" | "photos" | "photo" | "images" => {
            dirs::picture_dir().unwrap_or_else(|| home.join("Pictures"))
        }
        "screenshots" | "screenshot" => {
            let top = home.join("Screenshots");
            if top.is_dir() {
                top
            } else {
                dirs::picture_dir()
                    .unwrap_or_else(|| home.join("Pictures"))
                    .join("Screenshots")
            }
        }
        "gifs" | "gif" => dirs::picture_dir()
            .unwrap_or_else(|| home.join("Pictures"))
            .join("GIFs"),
        "music" | "audio" | "songs" | "podcasts" => {
            dirs::audio_dir().unwrap_or_else(|| home.join("Music"))
        }
        "documents" | "document" | "docs" | "doc" => {
            dirs::document_dir().unwrap_or_else(|| home.join("Documents"))
        }
        "desktop" => dirs::desktop_dir().unwrap_or_else(|| home.join("Desktop")),
        "downloads" | "download" => {
            dirs::download_dir().unwrap_or_else(|| home.join("Downloads"))
        }
        "invoices" | "invoice" => dirs::document_dir()
            .unwrap_or_else(|| home.join("Documents"))
            .join("Invoices"),
        "receipts" | "receipt" => dirs::document_dir()
            .unwrap_or_else(|| home.join("Documents"))
            .join("Receipts"),
        "finance" | "finances" | "statements" => dirs::document_dir()
            .unwrap_or_else(|| home.join("Documents"))
            .join("Finance"),
        "taxes" | "tax" => dirs::document_dir()
            .unwrap_or_else(|| home.join("Documents"))
            .join("Taxes"),
        "archives" | "archive" => {
            if home.join("Archives").is_dir() {
                home.join("Archives")
            } else if home.join("Archive").is_dir() {
                home.join("Archive")
            } else {
                dirs::document_dir()
                    .unwrap_or_else(|| home.join("Documents"))
                    .join("Archives")
            }
        }
        other => {
            // Check case-insensitively against existing directories in $HOME or ~/Documents first.
            find_case_insensitive_subdir(&home, other)
                .or_else(|| {
                    let docs = dirs::document_dir().unwrap_or_else(|| home.join("Documents"));
                    find_case_insensitive_subdir(&docs, other)
                })
                .unwrap_or_else(|| home.join(preserve_or_capitalize_folder(first)))
        }
    };

    match rest {
        Some(sub) if !sub.is_empty() => sanitize_join(&base, sub),
        _ => base,
    }
}

fn find_case_insensitive_subdir(parent: &Path, target_lower: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(parent).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.eq_ignore_ascii_case(target_lower) {
                    return Some(p);
                }
            }
        }
    }
    None
}

fn preserve_or_capitalize_folder(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| !matches!(c, '/' | '\\' | '\0'))
        .collect();
    if clean.chars().any(|c| c.is_uppercase()) {
        clean
    } else {
        capitalize_first(&clean)
    }
}

fn sanitize_join(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for seg in rel.split('/') {
        let s = seg.trim();
        if s.is_empty() || s == "." || s == ".." {
            continue;
        }
        out.push(s);
    }
    out
}

fn default_safe_destination_for_kind(kind: Option<FileKind>) -> PathBuf {
    let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("."));
    match kind {
        Some(FileKind::Video) => dirs::video_dir().unwrap_or_else(|| home.join("Videos")),
        Some(FileKind::Image) => dirs::picture_dir().unwrap_or_else(|| home.join("Pictures")),
        Some(FileKind::Audio) => dirs::audio_dir().unwrap_or_else(|| home.join("Music")),
        _ => dirs::document_dir().unwrap_or_else(|| home.join("Documents")),
    }
}

fn is_explicit_destructive_goal(goal_lower: &str) -> bool {
    const DESTRUCTIVE_WORDS: &[&str] = &[
        "trash", "delete", "remove", "discard", "purge", "erase", "cleanup",
    ];
    if DESTRUCTIVE_WORDS.iter().any(|w| has_word(goal_lower, w)) {
        return true;
    }
    goal_lower.contains("clean up")
        || goal_lower.contains("get rid of")
        || goal_lower.contains("throw away")
        || goal_lower.contains("recycle bin")
}

fn append_optional_grouping(mut base: Vec<Action>, sub_pat: Option<String>) -> Vec<Action> {
    if let Some(pattern) = sub_pat {
        base.push(Action::SortIntoSubfolder {
            pattern,
            collision: CollisionPolicy::Rename,
        });
    }
    base
}

fn infer_actions(
    goal_raw: &str,
    goal_lower: &str,
    inferred_kind: Option<FileKind>,
    examples: &[ExampleInspection],
) -> Vec<Action> {
    // 1. Destructive MoveToTrash is ONLY allowed when the user explicitly asks to trash/delete!
    if is_explicit_destructive_goal(goal_lower) {
        return vec![Action::MoveToTrash];
    }

    let stripped_lead = goal_lower
        .trim_start_matches("please ")
        .trim_start_matches("automatically ")
        .trim_start_matches("always ")
        .trim();
    let lead_verb = stripped_lead
        .split(|c: char| !c.is_ascii_alphanumeric())
        .next()
        .unwrap_or("");
    let subfolder_grouping = infer_subfolder_grouping(goal_lower);

    // 2. Explicit Ignore / Skip
    if matches!(lead_verb, "ignore" | "skip")
        || goal_lower.contains("leave alone")
        || goal_lower.contains("do not touch")
        || goal_lower.contains("don't touch")
    {
        return vec![Action::Ignore];
    }

    // 3. Explicit Extract / Unarchive
    if matches!(lead_verb, "extract" | "unzip" | "unarchive" | "unpack") {
        return vec![Action::Unarchive {
            remove_archive: false,
        }];
    }

    // 4. Explicit Compress / Archive (only when the verb is archive/compress/zip and NOT "move zip files to ...")
    let has_dest_clause = extract_destination_phrase(goal_raw, goal_lower).is_some();
    if matches!(lead_verb, "compress")
        || (lead_verb == "zip" && !goal_lower.contains("zip file"))
        || (lead_verb == "archive" && !has_dest_clause && subfolder_grouping.is_none())
        || goal_lower.contains("compress into")
        || goal_lower.contains("into a zip")
    {
        return vec![Action::Archive {
            format: ArchiveFormat::Zip,
            remove_original: false,
        }];
    }

    // 5. Explicit Rename
    if lead_verb == "rename" && !has_word(goal_lower, "move") {
        return vec![Action::Rename {
            pattern: "{date_modified:%Y-%m-%d}_{name}.{ext}".into(),
            collision: CollisionPolicy::Rename,
        }];
    }

    let is_copy = matches!(lead_verb, "copy" | "duplicate" | "backup")
        || goal_lower.starts_with("back up ");
    let is_move = matches!(
        lead_verb,
        "move" | "put" | "send" | "transfer" | "file" | "relocate" | "place" | "archive"
    ) || has_word(goal_lower, "move");

    // 6. Explicit destination phrase ("to the movies folder", "to Documents by year", etc.)
    if let Some(dest_phrase) = extract_destination_phrase(goal_raw, goal_lower) {
        let dest = resolve_standard_or_home_folder(&dest_phrase);
        let base = if is_copy {
            vec![Action::Copy {
                destination: dest,
                collision: CollisionPolicy::Rename,
            }]
        } else {
            vec![Action::Move {
                destination: dest,
                collision: CollisionPolicy::Rename,
            }]
        };
        return append_optional_grouping(base, subfolder_grouping);
    }

    // 7. Implicit destination keywords without "to" (e.g. "file tax documents", "archive receipts by year")
    if goal_lower.contains("tax")
        || goal_lower.contains("finance")
        || goal_lower.contains("invoice")
        || goal_lower.contains("receipt")
    {
        let mut dest = dirs::document_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Documents"));
        if goal_lower.contains("tax") {
            dest = dest.join("Taxes");
        } else if goal_lower.contains("invoice") {
            dest = dest.join("Invoices");
        } else if goal_lower.contains("receipt") {
            dest = dest.join("Receipts");
        } else {
            dest = dest.join("Finance");
        }
        return append_optional_grouping(
            vec![Action::Move {
                destination: dest,
                collision: CollisionPolicy::Rename,
            }],
            subfolder_grouping,
        );
    }

    // 8. If the user said "move" or "copy" without a recognizable target folder, pick the safe
    //    standard folder for that file kind — NEVER MoveToTrash!
    if is_copy {
        return append_optional_grouping(
            vec![Action::Copy {
                destination: default_safe_destination_for_kind(inferred_kind),
                collision: CollisionPolicy::Rename,
            }],
            subfolder_grouping,
        );
    }
    if is_move {
        return append_optional_grouping(
            vec![Action::Move {
                destination: default_safe_destination_for_kind(inferred_kind),
                collision: CollisionPolicy::Rename,
            }],
            subfolder_grouping,
        );
    }

    // 9. Sort / Organize / Group (e.g. "sort downloads by kind", "organize files by year")
    if subfolder_grouping.is_some()
        || has_word(goal_lower, "sort")
        || has_word(goal_lower, "organize")
        || has_word(goal_lower, "group")
    {
        return vec![Action::SortIntoSubfolder {
            pattern: subfolder_grouping.unwrap_or_else(|| "{date_modified:%Y-%m}".into()),
            collision: CollisionPolicy::Rename,
        }];
    }

    // 10. If user ONLY dropped a 4x6 shipping label without typing a non-destructive goal, Trash is expected.
    if goal_raw.trim().is_empty()
        && examples
            .iter()
            .any(|e| e.pdf_info.as_ref().is_some_and(PdfInfo::is_shipping_label_size))
    {
        return vec![Action::MoveToTrash];
    }

    // 11. Safe non-destructive fallback for any other ambiguous prompt or dropped file!
    match inferred_kind {
        Some(FileKind::Video) => vec![Action::Move {
            destination: default_safe_destination_for_kind(Some(FileKind::Video)),
            collision: CollisionPolicy::Rename,
        }],
        Some(FileKind::Audio) => vec![Action::Move {
            destination: default_safe_destination_for_kind(Some(FileKind::Audio)),
            collision: CollisionPolicy::Rename,
        }],
        Some(FileKind::Image) => vec![Action::SortIntoSubfolder {
            pattern: "Images/{date_modified:%Y-%m}".into(),
            collision: CollisionPolicy::Rename,
        }],
        Some(FileKind::Pdf) => vec![Action::SortIntoSubfolder {
            pattern: "PDFs/{date_modified:%Y}".into(),
            collision: CollisionPolicy::Rename,
        }],
        _ => vec![Action::Move {
            destination: default_safe_destination_for_kind(inferred_kind),
            collision: CollisionPolicy::Rename,
        }],
    }
}

fn derive_rule_title(
    goal_trimmed: &str,
    examples: &[ExampleInspection],
    actions: &[Action],
    inferred_kind: Option<FileKind>,
) -> String {
    if !goal_trimmed.is_empty() {
        let mut chars = goal_trimmed.chars();
        let capped: String = match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => String::new(),
        };
        if capped.chars().count() <= 46 {
            return capped;
        }
        let short: String = capped.chars().take(44).collect();
        return format!("{}…", short.trim_end());
    }
    let verb = match actions.first() {
        Some(Action::MoveToTrash) => "Trash",
        Some(Action::Move { .. }) => "Move",
        Some(Action::Copy { .. }) => "Copy",
        Some(Action::SortIntoSubfolder { .. }) => "Sort",
        Some(Action::Rename { .. }) => "Rename",
        Some(Action::Archive { .. }) => "Archive",
        _ => "Organize",
    };
    if let Some(dom) = find_shared_origin_domain(examples) {
        let site = dom.split('.').next().unwrap_or(&dom);
        let site_cap = capitalize_first(site);
        let kind_lbl = inferred_kind.map(|k| k.label()).unwrap_or("Files");
        return format!("{verb} {site_cap} {kind_lbl}s");
    }
    if examples
        .iter()
        .any(|e| e.pdf_info.as_ref().is_some_and(PdfInfo::is_shipping_label_size))
    {
        return format!("{verb} Shipping Labels");
    }
    let kind_lbl = inferred_kind.map(|k| k.label()).unwrap_or("Files");
    format!("{verb} {kind_lbl}s")
}

fn capitalize_first(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_old_ebay_labels_goal_includes_pdf_ai_age_and_trash() {
        let draft = synthesize_draft_from_goal_and_examples(
            "delete old ebay labels",
            &[],
            RuleScope::AllWatched,
        );
        assert!(!draft.rule.enabled, "draft must start disabled");
        assert!(draft.used_ai_smart_match);
        assert!(matches!(
            draft.rule.actions.first(),
            Some(Action::MoveToTrash)
        ));
        let has_pdf = draft.rule.root_group.items.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::Kind && c.value == "pdf")
        });
        let has_ai = draft.rule.root_group.items.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::AiSmartMatch)
        });
        let has_age = draft.rule.root_group.items.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::DateModified && c.operator == Operator::OlderThan && c.value == "24" && c.time_unit == TimeUnit::Hours)
        });
        assert!(has_pdf, "expected PDF kind condition");
        assert!(has_ai, "expected AI Smart Match condition");
        assert!(has_age, "expected default 24h age condition for 'old'");
    }

    #[test]
    fn move_movie_files_to_movies_folder_from_downloads_moves_to_videos_never_trash() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Move movie files to the movies folder from downloads",
            &[],
            RuleScope::AllWatched,
        );
        let has_video_kind = draft.rule.root_group.items.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::Kind && c.value == "video")
        });
        assert!(has_video_kind, "expected Kind == video (not .mov extension)");

        match draft.rule.actions.first() {
            Some(Action::Move { destination, .. }) => {
                let tail = destination
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("");
                assert!(
                    tail == "Videos" || tail == "Movies",
                    "expected destination to resolve to ~/Videos or ~/Movies, got {}",
                    destination.display()
                );
            }
            other => panic!("expected Action::Move, got {other:?}"),
        }

        let src_hint =
            infer_source_folder_from_goal("Move movie files to the movies folder from downloads");
        assert!(matches!(src_hint, Some(SourceFolderHint::FolderPath(_))));
    }

    #[test]
    fn move_to_custom_folder_never_falls_back_to_trash() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Move 3d model files to MyPrints",
            &[],
            RuleScope::AllWatched,
        );
        assert!(
            !draft.rule.has_trash_action(),
            "non-destructive move prompt must NEVER produce MoveToTrash"
        );
        match draft.rule.actions.first() {
            Some(Action::Move { destination, .. }) => {
                assert!(destination.ends_with("MyPrints"));
            }
            other => panic!("expected Action::Move to MyPrints, got {other:?}"),
        }
    }

    #[test]
    fn delete_zip_files_older_than_a_week_parses_word_number_and_zip_extension() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Delete zip files in downloads older than a week",
            &[],
            RuleScope::AllWatched,
        );
        assert!(matches!(
            draft.rule.actions.first(),
            Some(Action::MoveToTrash)
        ));
        let has_zip = draft.rule.root_group.items.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::Extension && c.value == "zip")
        });
        let has_week = draft.rule.root_group.items.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::DateModified && c.operator == Operator::OlderThan && c.value == "1" && c.time_unit == TimeUnit::Weeks)
        });
        assert!(has_zip, "expected .zip extension condition");
        assert!(has_week, "expected 'older than 1 week' condition");
    }

    #[test]
    fn move_gif_files_to_pictures_matches_gif_extension_not_all_images() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Move GIF files to Pictures",
            &[],
            RuleScope::AllWatched,
        );
        let has_gif = draft.rule.root_group.items.iter().any(|n| {
            matches!(n, ConditionNode::Leaf(c) if c.target == ConditionTarget::Extension && c.value == "gif")
        });
        assert!(has_gif, "expected .gif extension condition");
        assert!(matches!(
            draft.rule.actions.first(),
            Some(Action::Move { .. })
        ));
    }

    #[test]
    fn size_under_phrase_does_not_steal_destination_preposition() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Move screenshots under 5 MB to Pictures",
            &[],
            RuleScope::AllWatched,
        );
        match draft.rule.actions.first() {
            Some(Action::Move { destination, .. }) => {
                assert!(
                    destination.ends_with("Pictures"),
                    "expected destination Pictures, got {}",
                    destination.display()
                );
            }
            other => panic!("expected Action::Move to Pictures, got {other:?}"),
        }
    }

    #[test]
    fn move_zip_files_to_folder_moves_instead_of_compressing() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Move zip files to Archives",
            &[],
            RuleScope::AllWatched,
        );
        assert!(
            matches!(draft.rule.actions.first(), Some(Action::Move { .. })),
            "moving zip files must produce Action::Move, not Action::Archive"
        );
    }

    #[test]
    fn put_mp3_files_in_music_treats_in_as_destination_not_source() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Put mp3 files in Music",
            &[],
            RuleScope::AllWatched,
        );
        assert!(infer_source_folder_from_goal("Put mp3 files in Music").is_none());
        match draft.rule.actions.first() {
            Some(Action::Move { destination, .. }) => {
                assert!(destination.ends_with("Music"));
            }
            other => panic!("expected Action::Move to Music, got {other:?}"),
        }
    }

    #[test]
    fn compound_receipts_last_month_by_year_unless_tagged_tax() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Move receipts from last month to Documents by year unless tagged tax",
            &[],
            RuleScope::AllWatched,
        );
        assert_eq!(draft.confidence, ParseConfidence::High);
        assert!(draft.rule.root_group.items.iter().any(|n| {
            matches!(
                n,
                ConditionNode::Leaf(c)
                    if c.target == ConditionTarget::DateModified
                        && c.operator == Operator::InTheLast
                        && c.value == "30"
                        && c.time_unit == TimeUnit::Days
            )
        }));
        assert!(draft.rule.root_group.items.iter().any(|n| {
            matches!(
                n,
                ConditionNode::Group(g)
                    if g.mode == MatchMode::None
                        && g.items.iter().any(|sub| matches!(
                            sub,
                            ConditionNode::Leaf(c)
                                if c.target == ConditionTarget::Tags && c.value == "tax"
                        ))
            )
        }));
        assert_eq!(draft.rule.actions.len(), 2);
        assert!(
            matches!(&draft.rule.actions[0], Action::Move { destination, .. } if destination.ends_with("Documents"))
        );
        assert!(
            matches!(&draft.rule.actions[1], Action::SortIntoSubfolder { pattern, .. } if pattern == "{date_modified:%Y}")
        );
    }

    #[test]
    fn delete_screenshots_older_than_week_except_final_creates_none_group() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Delete screenshots older than a week except final",
            &[],
            RuleScope::AllWatched,
        );
        assert!(matches!(
            draft.rule.actions.as_slice(),
            [Action::MoveToTrash]
        ));
        assert!(draft.rule.root_group.items.iter().any(|n| {
            matches!(
                n,
                ConditionNode::Group(g)
                    if g.mode == MatchMode::None
                        && g.items.iter().any(|sub| matches!(
                            sub,
                            ConditionNode::Leaf(c)
                                if c.target == ConditionTarget::Name && c.value == "final"
                        ))
            )
        }));
    }

    #[test]
    fn parses_origin_domain_and_positive_tag_conditions() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Move PDFs downloaded from amazon.com tagged work to Finance",
            &[],
            RuleScope::AllWatched,
        );
        assert_eq!(draft.confidence, ParseConfidence::High);
        assert!(draft.rule.root_group.items.iter().any(|n| {
            matches!(
                n,
                ConditionNode::Leaf(c)
                    if c.target == ConditionTarget::SourceUrl && c.value == "amazon.com"
            )
        }));
        assert!(draft.rule.root_group.items.iter().any(|n| {
            matches!(
                n,
                ConditionNode::Leaf(c)
                    if c.target == ConditionTarget::Tags && c.value == "work"
            )
        }));
    }

    #[test]
    fn semantic_by_vendor_clause_marks_parse_confidence_ambiguous() {
        let draft = synthesize_draft_from_goal_and_examples(
            "Archive receipts from last quarter by vendor unless tagged tax",
            &[],
            RuleScope::AllWatched,
        );
        assert!(
            matches!(draft.confidence, ParseConfidence::Ambiguous { .. }),
            "by vendor should flag ParseConfidence::Ambiguous for local Ollama auto-handoff"
        );
    }
}

