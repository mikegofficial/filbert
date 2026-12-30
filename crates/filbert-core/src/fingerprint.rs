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

/// Output of local draft synthesis from a natural-language goal and/or dropped example file(s).
#[derive(Debug, Clone)]
pub struct SynthesizedDraft {
    pub rule: Rule,
    pub clues: Vec<ExampleClue>,
    pub explanation: String,
    pub used_ai_smart_match: bool,
}

/// Parse plain-English goal + optional dropped example file(s) into a ready-to-review draft
/// automation. Works 100% locally with zero AI calls, and automatically proposes local
/// `AI Smart Match` when an image-only PDF lacks deterministic text/origin/metadata clues.
pub fn synthesize_draft_from_goal_and_examples(
    goal: &str,
    examples: &[ExampleInspection],
    default_scope: RuleScope,
) -> SynthesizedDraft {
    let goal_trimmed = goal.trim();
    let goal_lower = goal_trimmed.to_lowercase();

    let mut clues: Vec<ExampleClue> = examples
        .iter()
        .flat_map(|ex| ex.clues.iter().cloned())
        .collect();
    // Deduplicate identical clue labels while preserving order.
    let mut seen_clues = std::collections::HashSet::new();
    clues.retain(|c| seen_clues.insert(c.label.clone()));

    let mut conditions: Vec<ConditionNode> = Vec::new();
    let mut used_ai_smart_match = false;
    let mut explanation_parts: Vec<String> = Vec::new();

    // 1. Determine file kind from examples first, else from goal text.
    let inferred_kind = infer_kind(examples, &goal_lower);
    if let Some(kind) = inferred_kind {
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
            let desc = derive_smart_match_description(goal_trimmed, examples);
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
    } else if !goal_trimmed.is_empty() {
        // No dropped examples: infer semantic / keyword match from plain-English goal.
        if let Some((target, op, val, note)) = infer_goal_matcher(&goal_lower, goal_trimmed) {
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

    // 3. Parse optional age threshold from goal (e.g., "older than 24 hours", "after 7 days").
    //    If the user simply says "old" / "stale" without a number (e.g. "delete old ebay labels"),
    //    add a sensible default age check they can tweak in one click.
    if let Some((op, num, unit)) = parse_time_threshold(&goal_lower) {
        conditions.push(ConditionNode::Leaf(Condition::with_time(
            ConditionTarget::DateModified,
            op,
            num.to_string(),
            unit,
        )));
    } else if goal_lower.split(|c: char| !c.is_alphanumeric()).any(|w| {
        matches!(w, "old" | "older" | "stale" | "expired" | "aging")
    }) {
        let (num, unit) = if goal_lower.contains("label") {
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

    // 4. Parse optional size threshold from goal (e.g., "larger than 50 MB").
    if let Some((op, num, unit)) = parse_size_threshold(&goal_lower) {
        conditions.push(ConditionNode::Leaf(Condition::with_size(
            ConditionTarget::Size,
            op,
            num,
            unit,
        )));
    }

    // Guarantee at least one condition so the draft is immediately valid.
    if conditions.is_empty() {
        conditions.push(ConditionNode::Leaf(Condition::new(
            ConditionTarget::Kind,
            Operator::Is,
            FileKind::Pdf.key(),
        )));
    }

    // 5. Infer action(s) from goal.
    let actions = infer_actions(&goal_lower, inferred_kind, examples);

    // 6. Craft a clean, human-readable automation title.
    let name = derive_rule_title(goal_trimmed, examples, &actions, inferred_kind);
    let explanation = if explanation_parts.is_empty() {
        "Built from your goal — click any pill below to adjust.".into()
    } else {
        explanation_parts.join(" · ")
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
    }
}

fn infer_kind(examples: &[ExampleInspection], goal_lower: &str) -> Option<FileKind> {
    if !examples.is_empty() {
        let first = examples[0].meta.kind;
        if examples.iter().all(|e| e.meta.kind == first) && first != FileKind::Other {
            return Some(first);
        }
    }
    if goal_lower.contains("pdf") || goal_lower.contains("label") || goal_lower.contains("invoice") {
        return Some(FileKind::Pdf);
    }
    if goal_lower.contains("screenshot")
        || goal_lower.contains("image")
        || goal_lower.contains("photo")
        || goal_lower.contains("png")
        || goal_lower.contains("jpg")
    {
        return Some(FileKind::Image);
    }
    if goal_lower.contains("video") || goal_lower.contains("movie") || goal_lower.contains("mp4") {
        return Some(FileKind::Video);
    }
    if goal_lower.contains("audio") || goal_lower.contains("music") || goal_lower.contains("mp3") {
        return Some(FileKind::Audio);
    }
    if goal_lower.contains("installer")
        || goal_lower.contains("rpm")
        || goal_lower.contains("appimage")
        || goal_lower.contains("flatpak")
    {
        return Some(FileKind::Installer);
    }
    if goal_lower.contains("archive") || goal_lower.contains("zip") || goal_lower.contains("tar") {
        return Some(FileKind::Archive);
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
        return format!("{} document like {}", ex.meta.kind.label(), redact_filename(&ex.meta.full_name));
    }
    "matching document".into()
}

fn extract_subject_phrase(goal: &str) -> String {
    static RE_STRIP_LEAD: OnceLock<Regex> = OnceLock::new();
    static RE_STRIP_TAIL: OnceLock<Regex> = OnceLock::new();

    let re_lead = RE_STRIP_LEAD.get_or_init(|| {
        Regex::new(
            r"(?i)^(?:please\s+)?(?:automatically\s+)?(?:trash|delete|remove|move|sort|file|organize|archive|rename|clean\s+up)\s+(?:all\s+|my\s+|any\s+|old\s+)?",
        )
        .unwrap()
    });
    let re_tail = RE_STRIP_TAIL.get_or_init(|| {
        Regex::new(
            r"(?i)\s+(?:older\s+than|newer\s+than|after|from\s+downloads|in\s+downloads|to\s+trash|into\s+.*|to\s+~/.*).*$",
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

fn parse_time_threshold(goal_lower: &str) -> Option<(Operator, u64, TimeUnit)> {
    static RE_TIME: OnceLock<Regex> = OnceLock::new();
    let re = RE_TIME.get_or_init(|| {
        Regex::new(
            r"(?i)(older\s+than|after|past|newer\s+than|in\s+the\s+last)?\s*(\d{1,4})\s*(minutes?|mins?|hours?|hrs?|h|days?|d|weeks?|wks?|w|months?|mos?)\b",
        )
        .unwrap()
    });
    let caps = re.captures(goal_lower)?;
    let qualifier = caps.get(1).map(|m| m.as_str()).unwrap_or("");
    // Require either an age qualifier or "old" in the prompt so "4x6" or dates aren't misread.
    if qualifier.is_empty() && !goal_lower.contains("old") && !goal_lower.contains("age") {
        return None;
    }
    let num: u64 = caps.get(2)?.as_str().parse().ok()?;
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
    let op = if qualifier.contains("newer") {
        Operator::NewerThan
    } else if qualifier.contains("last") {
        Operator::InTheLast
    } else {
        Operator::OlderThan
    };
    Some((op, num, unit))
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

fn infer_actions(
    goal_lower: &str,
    inferred_kind: Option<FileKind>,
    examples: &[ExampleInspection],
) -> Vec<Action> {
    if goal_lower.contains("trash")
        || goal_lower.contains("delete")
        || goal_lower.contains("remove")
        || goal_lower.contains("clean up")
        || goal_lower.contains("discard")
    {
        return vec![Action::MoveToTrash];
    }
    if goal_lower.contains("archive") || goal_lower.contains("zip") {
        return vec![Action::Archive {
            format: ArchiveFormat::Zip,
            remove_original: false,
        }];
    }
    if goal_lower.contains("rename") {
        return vec![Action::Rename {
            pattern: "{date_modified:%Y-%m-%d}_{name}.{ext}".into(),
            collision: CollisionPolicy::Rename,
        }];
    }
    if goal_lower.contains("pictures") || goal_lower.contains("photos") {
        let dest = dirs::picture_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Pictures"));
        return vec![Action::Move {
            destination: dest,
            collision: CollisionPolicy::Rename,
        }];
    }
    if goal_lower.contains("videos") {
        let dest = dirs::video_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Videos"));
        return vec![Action::Move {
            destination: dest,
            collision: CollisionPolicy::Rename,
        }];
    }
    if goal_lower.contains("documents") || goal_lower.contains("finance") || goal_lower.contains("tax")
    {
        let mut dest = dirs::document_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join("Documents"));
        if goal_lower.contains("tax") {
            dest = dest.join("Taxes");
        } else if goal_lower.contains("finance")
            || goal_lower.contains("invoice")
            || goal_lower.contains("receipt")
        {
            dest = dest.join("Finance");
        }
        return vec![Action::Move {
            destination: dest,
            collision: CollisionPolicy::Rename,
        }];
    }
    if goal_lower.contains("sort") || goal_lower.contains("organize") || goal_lower.contains("group")
    {
        return vec![Action::SortIntoSubfolder {
            pattern: "{date_modified:%Y-%m}".into(),
            collision: CollisionPolicy::Rename,
        }];
    }
    // If user only dropped a 4x6 shipping label without typing a goal, Trash is the most useful default.
    if examples
        .iter()
        .any(|e| e.pdf_info.as_ref().is_some_and(PdfInfo::is_shipping_label_size))
    {
        return vec![Action::MoveToTrash];
    }
    match inferred_kind {
        Some(FileKind::Image) => vec![Action::SortIntoSubfolder {
            pattern: "Images/{date_modified:%Y-%m}".into(),
            collision: CollisionPolicy::Rename,
        }],
        Some(FileKind::Pdf) => vec![Action::SortIntoSubfolder {
            pattern: "PDFs/{date_modified:%Y}".into(),
            collision: CollisionPolicy::Rename,
        }],
        _ => vec![Action::MoveToTrash],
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
        if capped.chars().count() <= 54 {
            return capped;
        }
        let short: String = capped.chars().take(52).collect();
        return format!("{}…", short.trim_end());
    }
    let verb = match actions.first() {
        Some(Action::MoveToTrash) => "Trash",
        Some(Action::Move { .. }) => "Move",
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
}

