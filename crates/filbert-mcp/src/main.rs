//! Optional privacy-first stdio MCP server for Filbert (`filbert-mcp`).
//!
//! Speaks newline-delimited JSON-RPC 2.0 (Model Context Protocol stdio transport)
//! with zero async runtime, zero HTTP/TLS, and zero keyring dependencies.
//!
//! Privacy & safety guarantees:
//! - Every tool accepts only `folder_id` from `list_folders` (never raw filesystem paths).
//! - Folder summaries and activity logs are strictly redacted via `filbert_core::ai_privacy`
//!   (no file contents, no real filenames, no xattrs, no `/home/<user>` paths).
//! - `stage_rule` runs every proposal through `parse_and_sanitize_rules`, forces
//!   `enabled = false`, `origin = RuleOrigin::Ai`, and `ai_confirmed = false`, and notifies
//!   the offline `filbert-daemon` to reload config.
//! - Exposes NO destructive or execution tools (`enable_rule`, `run_now`, `delete_rule`,
//!   `empty_trash`, `clean_app_sweep`, or `undo_entry`).

use filbert_core::ai_privacy::{
    ai_response_json_schema, build_folder_summary, build_system_prompt, generic_folder_label,
    parse_and_sanitize_rules, redact_filename, sanitize_display_text, SanitizedProposal,
    MAX_AI_RESPONSE_BYTES,
};
use filbert_core::config::{RuleOrigin, RuleScope};
use filbert_core::ipc::{send_request, IpcRequest, IpcResponse};
use filbert_core::store::StorePaths;
use serde_json::{json, Value};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;

const MAX_MCP_REQUEST_BYTES: usize = MAX_AI_RESPONSE_BYTES; // 256 KiB per JSON-RPC message
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";

fn main() {
    let paths = StorePaths::default_xdg();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = stdout.lock();

    loop {
        let mut line = String::new();
        let read_res = reader
            .by_ref()
            .take((MAX_MCP_REQUEST_BYTES + 1) as u64)
            .read_line(&mut line);

        match read_res {
            Ok(0) => break, // EOF
            Ok(_) => {
                if line.len() > MAX_MCP_REQUEST_BYTES {
                    // Drain remainder of oversized line so the stream stays framed.
                    if !line.ends_with('\n') {
                        let mut discard = String::new();
                        while reader.read_line(&mut discard).unwrap_or(0) > 0 {
                            if discard.ends_with('\n') {
                                break;
                            }
                            discard.clear();
                        }
                    }
                    let err = jsonrpc_error(
                        Value::Null,
                        -32600,
                        "MCP request exceeded 256 KiB safety limit.",
                    );
                    let _ = write_json_line(&mut writer, &err);
                    continue;
                }
                if line.trim().is_empty() {
                    continue;
                }
                if let Some(resp) = handle_rpc_line(&line, &paths) {
                    if let Err(e) = write_json_line(&mut writer, &resp) {
                        eprintln!("filbert-mcp: stdout write error: {e}");
                        break;
                    }
                }
            }
            Err(e) => {
                eprintln!("filbert-mcp: stdin read error: {e}");
                break;
            }
        }
    }
}

fn write_json_line(writer: &mut impl Write, value: &Value) -> io::Result<()> {
    let encoded = serde_json::to_string(value)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    writer.write_all(encoded.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        },
    })
}

fn tool_ok(payload: Value) -> Value {
    let text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into());
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": payload,
        "isError": false,
    })
}

fn tool_err(message: impl Into<String>) -> Value {
    json!({
        "content": [{ "type": "text", "text": message.into() }],
        "isError": true,
    })
}

/// Process a single JSON-RPC 2.0 line against `paths`. Returns `None` for notifications.
pub(crate) fn handle_rpc_line(raw: &str, paths: &StorePaths) -> Option<Value> {
    let msg: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(e) => {
            return Some(jsonrpc_error(
                Value::Null,
                -32700,
                &format!("Parse error: {e}"),
            ));
        }
    };

    if msg.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        return Some(jsonrpc_error(id, -32600, "Expected jsonrpc: '2.0'."));
    }

    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        let id = msg.get("id").cloned().unwrap_or(Value::Null);
        return Some(jsonrpc_error(id, -32600, "Missing method field."));
    };

    // Notifications carry no `id` and expect no reply.
    let id_opt = msg.get("id").cloned();
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    let Some(id) = id_opt else {
        // Ignore notifications such as notifications/initialized or notifications/cancelled.
        return None;
    };

    match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let negotiated = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                DEFAULT_PROTOCOL_VERSION
            };
            Some(jsonrpc_result(
                id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "filbert-mcp",
                        "version": env!("CARGO_PKG_VERSION")
                    },
                    "instructions": "Privacy-first MCP interface for Filbert. Only redacted folder metadata is exposed (no real filenames, file contents, xattrs, or home paths). Use list_folders -> get_folder_summary + get_rule_schema -> validate_proposals -> stage_rule. Rules staged via MCP are ALWAYS added disabled for human review in the Filbert desktop app."
                }),
            ))
        }
        "ping" => Some(jsonrpc_result(id, json!({}))),
        "tools/list" => Some(jsonrpc_result(id, json!({ "tools": tool_definitions() }))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(jsonrpc_error(id, -32602, "Missing tool name."));
            };
            let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let res = call_tool(name, &args, paths);
            Some(jsonrpc_result(id, res))
        }
        other => Some(jsonrpc_error(
            id,
            -32601,
            &format!("Method not found: {other}"),
        )),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "get_status",
            "description": "Check whether filbert-daemon is running, paused, and how many folders/rules are active.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "list_folders",
            "description": "List watched folders with their folder_id, generic privacy-safe label (e.g. ~/Downloads), enabled state, and rule counts. Never exposes full OS paths.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "get_folder_summary",
            "description": "Return a strictly redacted structural summary of a watched folder (filename shapes, known extensions, size/age buckets, counts). Never exposes real filenames, file contents, or xattrs.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {
                        "type": "string",
                        "description": "Folder ID returned by list_folders."
                    }
                },
                "required": ["folder_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "get_rule_schema",
            "description": "Return Filbert's strict JSON Schema and authoring instructions for safe rule proposals.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "validate_proposals",
            "description": "Dry-run and sanitize candidate Filbert rule proposals against a watched folder without modifying config.json. Blocks shell scripts, app launches, unarchive, traversal, and overwrites.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {
                        "type": "string",
                        "description": "Folder ID returned by list_folders."
                    },
                    "proposals": {
                        "type": "object",
                        "description": "Object matching get_rule_schema ({ \"proposals\": [ ... ] })."
                    },
                    "proposals_json": {
                        "type": "string",
                        "description": "Alternative JSON string matching get_rule_schema."
                    }
                },
                "required": ["folder_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "stage_rule",
            "description": "Sanitize and save a single AI-generated rule into a watched folder. The rule is ALWAYS saved disabled (enabled=false, origin=ai) for human review in Filbert before it can run.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "folder_id": {
                        "type": "string",
                        "description": "Folder ID returned by list_folders."
                    },
                    "proposal": {
                        "type": "object",
                        "description": "A single proposal object from the schema's proposals array."
                    },
                    "proposal_json": {
                        "type": "string",
                        "description": "Alternative JSON string for a single proposal object."
                    }
                },
                "required": ["folder_id"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_automations",
            "description": "List top-level Filbert automations in global priority order with redacted scope labels and action summaries.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "get_activity",
            "description": "Return recent Filbert activity entries with filenames and paths privacy-redacted.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 50,
                        "description": "Maximum number of entries to return (default 20, max 50)."
                    }
                },
                "additionalProperties": false
            }
        }
    ])
}

fn call_tool(name: &str, args: &Value, paths: &StorePaths) -> Value {
    match name {
        "get_status" => tool_get_status(paths),
        "list_folders" => tool_list_folders(paths),
        "list_automations" => tool_list_automations(paths),
        "get_folder_summary" => tool_get_folder_summary(args, paths),
        "get_rule_schema" => tool_ok(json!({
            "system_prompt": build_system_prompt(),
            "response_json_schema": ai_response_json_schema(),
        })),
        "validate_proposals" => tool_validate_proposals(args, paths),
        "stage_rule" => tool_stage_rule(args, paths),
        "get_activity" => tool_get_activity(args, paths),
        other => tool_err(format!("Unknown tool: {other}")),
    }
}

fn tool_get_status(paths: &StorePaths) -> Value {
    match send_request(&paths.socket_path, &IpcRequest::GetStatus) {
        Ok(IpcResponse::Status(s)) => tool_ok(json!({
            "running": s.running,
            "paused": s.paused,
            "watched_folders": s.watched_folders,
            "active_rules": s.active_rules,
            "uptime_secs": s.uptime_secs,
            "last_sweep_at": s.last_sweep_at,
            "total_actions_session": s.total_actions_session,
        })),
        Ok(other) => tool_err(format!("Unexpected daemon response: {other:?}")),
        Err(_) => {
            let cfg = paths.load_config();
            let watched_folders = cfg.folders.iter().filter(|f| f.enabled).count();
            let active_rules = cfg.active_rules_count();
            tool_ok(json!({
                "running": false,
                "paused": cfg.settings.paused,
                "watched_folders": watched_folders,
                "active_rules": active_rules,
                "note": "filbert-daemon is not currently reachable."
            }))
        }
    }
}

fn tool_list_folders(paths: &StorePaths) -> Value {
    let cfg = paths.load_config();
    let folders: Vec<Value> = cfg
        .folders
        .iter()
        .map(|f| {
            let scoped = cfg.rules_for_folder(&f.id);
            json!({
                "folder_id": f.id,
                "label": generic_folder_label(&f.path),
                "enabled": f.enabled,
                "rule_count": scoped.len(),
                "active_rule_count": scoped.iter().filter(|r| r.enabled).count(),
            })
        })
        .collect();
    tool_ok(json!({ "folders": folders }))
}

fn tool_list_automations(paths: &StorePaths) -> Value {
    let cfg = paths.load_config();
    let automations: Vec<Value> = cfg
        .automations
        .iter()
        .enumerate()
        .map(|(idx, r)| {
            let scope_labels: Vec<String> = match &r.scope {
                RuleScope::AllWatched => vec!["All watched folders".into()],
                RuleScope::Folders { folder_ids } => folder_ids
                    .iter()
                    .filter_map(|id| {
                        cfg.folders
                            .iter()
                            .find(|f| &f.id == id)
                            .map(|f| generic_folder_label(&f.path))
                    })
                    .collect(),
            };
            let action_summaries: Vec<String> = r
                .actions
                .iter()
                .map(|a| a.kind_name().to_string())
                .collect();
            json!({
                "priority": idx + 1,
                "rule_id": r.id,
                "name": sanitize_display_text(&r.name, 80),
                "enabled": r.enabled,
                "origin": r.origin,
                "uses_ai_smart_match": r.uses_ai_smart_match(),
                "scope_labels": scope_labels,
                "condition_count": r.root_group.items.len(),
                "action_kinds": action_summaries,
            })
        })
        .collect();
    tool_ok(json!({ "automations": automations }))
}

fn tool_get_folder_summary(args: &Value, paths: &StorePaths) -> Value {
    let Some(folder_id) = args.get("folder_id").and_then(Value::as_str) else {
        return tool_err("Missing required string argument: folder_id");
    };
    let cfg = paths.load_config();
    let Some(folder) = cfg.folders.iter().find(|f| f.id == folder_id) else {
        return tool_err(format!("Unknown folder_id: {folder_id}"));
    };
    if !folder.path.is_dir() {
        return tool_err("Watched folder does not currently exist on disk.");
    }
    let summary = build_folder_summary(&folder.path, &cfg.settings.ignore_patterns);
    tool_ok(serde_json::to_value(summary).unwrap_or_else(|_| json!({})))
}

fn extract_json_arg(args: &Value, obj_key: &str, str_key: &str) -> Result<String, String> {
    if let Some(obj) = args.get(obj_key) {
        if obj.is_object() {
            return serde_json::to_string(obj).map_err(|e| format!("Invalid {obj_key}: {e}"));
        }
        return Err(format!("Argument '{obj_key}' must be a JSON object."));
    }
    if let Some(s) = args.get(str_key).and_then(Value::as_str) {
        return Ok(s.to_string());
    }
    Err(format!(
        "Provide either '{obj_key}' (object) or '{str_key}' (JSON string)."
    ))
}

fn proposal_to_summary_json(prop: &SanitizedProposal) -> Value {
    let actions: Vec<String> = prop.rule.actions.iter().map(|a| a.summary()).collect();
    json!({
        "name": prop.rule.name,
        "rationale": prop.rationale,
        "enabled": prop.rule.enabled,
        "origin": prop.rule.origin,
        "match_mode": prop.rule.root_group.mode,
        "condition_count": prop.rule.root_group.items.len(),
        "action_summaries": actions,
        "dry_run_matches": prop.dry_run_matches,
        "safety_notes": prop.safety_notes,
        "requires_trash_confirmation": prop.requires_trash_confirmation,
    })
}

fn tool_validate_proposals(args: &Value, paths: &StorePaths) -> Value {
    let Some(folder_id) = args.get("folder_id").and_then(Value::as_str) else {
        return tool_err("Missing required string argument: folder_id");
    };
    let raw_json = match extract_json_arg(args, "proposals", "proposals_json") {
        Ok(s) => s,
        Err(e) => return tool_err(e),
    };
    let cfg = paths.load_config();
    let Some(folder) = cfg.folders.iter().find(|f| f.id == folder_id) else {
        return tool_err(format!("Unknown folder_id: {folder_id}"));
    };
    match parse_and_sanitize_rules(&raw_json, &folder.path, &cfg.settings.ignore_patterns) {
        Ok(sanitized) => {
            let items: Vec<Value> = sanitized.iter().map(proposal_to_summary_json).collect();
            tool_ok(json!({
                "valid": true,
                "staged": false,
                "folder_id": folder.id,
                "folder_label": generic_folder_label(&folder.path),
                "proposals": items,
            }))
        }
        Err(e) => tool_err(e),
    }
}

fn tool_stage_rule(args: &Value, paths: &StorePaths) -> Value {
    let Some(folder_id) = args.get("folder_id").and_then(Value::as_str) else {
        return tool_err("Missing required string argument: folder_id");
    };
    let single_raw = match extract_json_arg(args, "proposal", "proposal_json") {
        Ok(s) => s,
        Err(e) => return tool_err(e),
    };
    let single_val: Value = match serde_json::from_str::<Value>(&single_raw) {
        Ok(v) if v.is_object() => v,
        Ok(_) => return tool_err("Proposal must be a single JSON object."),
        Err(e) => return tool_err(format!("Invalid proposal JSON: {e}")),
    };
    let wrapped = match serde_json::to_string(&json!({ "proposals": [single_val] })) {
        Ok(s) => s,
        Err(e) => return tool_err(format!("Failed encoding proposal: {e}")),
    };

    let mut cfg = paths.load_config();
    let Some(folder_idx) = cfg.folders.iter().position(|f| f.id == folder_id) else {
        return tool_err(format!("Unknown folder_id: {folder_id}"));
    };

    let folder_path = cfg.folders[folder_idx].path.clone();
    let ignore_patterns = cfg.settings.ignore_patterns.clone();

    let mut sanitized = match parse_and_sanitize_rules(&wrapped, &folder_path, &ignore_patterns) {
        Ok(list) => list,
        Err(e) => return tool_err(e),
    };
    let mut prop = sanitized.remove(0);

    // Defense-in-depth: always stage disabled, scoped to the target folder, and local-only for AI Smart Match.
    prop.rule.enabled = false;
    prop.rule.origin = RuleOrigin::Ai;
    prop.rule.ai_confirmed = false;
    prop.rule.ai_smart_match_allow_cloud = false;
    prop.rule.scope = RuleScope::Folders {
        folder_ids: vec![folder_id.to_string()],
    };

    let rule_id = prop.rule.id.clone();
    let rule_name = prop.rule.name.clone();
    let summary = proposal_to_summary_json(&prop);

    cfg.automations.push(prop.rule);
    if let Err(e) = paths.save_config(&cfg) {
        return tool_err(format!("Failed saving config: {e}"));
    }

    // Best-effort notify daemon to reload immediately.
    let daemon_notified = send_request(&paths.socket_path, &IpcRequest::ReloadConfig).is_ok();

    tool_ok(json!({
        "staged": true,
        "enabled": false,
        "folder_id": folder_id,
        "folder_label": generic_folder_label(&folder_path),
        "rule_id": rule_id,
        "rule_name": rule_name,
        "daemon_notified": daemon_notified,
        "proposal": summary,
        "message": "Automation staged DISABLED in Filbert. Open the Filbert desktop app to review and enable it."
    }))
}

fn redact_activity_summary(summary: &str) -> String {
    let actions: Vec<&str> = summary
        .split('•')
        .map(|part| {
            let trimmed = part.trim();
            // Strip any destination/target path or filename after an arrow or colon.
            if let Some(arrow_pos) = trimmed.find("→") {
                trimmed[..arrow_pos].trim()
            } else if let Some(arrow_pos) = trimmed.find("->") {
                trimmed[..arrow_pos].trim()
            } else if let Some(colon_pos) = trimmed.find(':') {
                trimmed[..colon_pos].trim()
            } else {
                trimmed
            }
        })
        .filter(|s| !s.is_empty())
        .map(|s| {
            // Only emit known safe action labels so arbitrary text/filenames can never leak.
            match s {
                "Moved" | "Copied" | "Renamed" | "Sorted" | "Tagged" | "Removed tags"
                | "Updated comment" | "Locked file" | "Unlocked file" | "Archived"
                | "Extracted" | "Moved to Trash" | "Moved duplicate to Trash" | "Ignored file"
                | "Ran shell script" | "Opened with default app" | "Notified"
                | "Descended into subfolder" => s,
                _ if s.starts_with("Skipped") => "Skipped",
                _ if s.starts_with("Rename") => "Renamed",
                _ if s.starts_with("Paused") => "Paused",
                _ if s.starts_with("Opened with") => "Opened with app",
                _ => "Processed",
            }
        })
        .collect();
    if actions.is_empty() {
        "Processed".into()
    } else {
        actions.join(" • ")
    }
}

fn tool_get_activity(args: &Value, paths: &StorePaths) -> Value {
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 50) as usize;

    let entries = match send_request(&paths.socket_path, &IpcRequest::GetActivity { limit }) {
        Ok(IpcResponse::Activity { items: list }) => list,
        _ => paths
            .load_state()
            .activity
            .into_iter()
            .take(limit)
            .collect(),
    };

    let cfg = paths.load_config();
    let redacted: Vec<Value> = entries
        .into_iter()
        .map(|e| {
            let file_name = e
                .file_path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let folder_label = cfg
                .folders
                .iter()
                .find(|f| f.name == e.folder_name)
                .map(|f| generic_folder_label(&f.path))
                .unwrap_or_else(|| generic_folder_label(Path::new(&e.folder_name)));
            json!({
                "timestamp": e.timestamp,
                "folder_label": folder_label,
                "rule_name": sanitize_display_text(&e.rule_name, 80),
                "file_shape": redact_filename(&file_name),
                "status": e.status.label(),
                "summary": redact_activity_summary(&e.summary),
                "has_error": e.error.is_some(),
            })
        })
        .collect();

    tool_ok(json!({ "entries": redacted }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use filbert_core::config::{Config, FolderWatch};
    use filbert_core::store::{ActivityEntry, ActivityStatus, AppState};
    use jiff::Timestamp;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::tempdir;

    fn setup_fixture() -> (tempfile::TempDir, StorePaths, String, PathBuf) {
        let tmp = tempdir().unwrap();
        let watch_dir = tmp.path().join("Downloads");
        fs::create_dir_all(&watch_dir).unwrap();
        fs::write(
            watch_dir.join("Alice_Smith_Secret_2026-12-01.pdf"),
            b"%PDF-1.4 confidential body",
        )
        .unwrap();
        fs::write(
            watch_dir.join("Invoice_99887766_2026-12-02.pdf"),
            b"%PDF-1.4 invoice body",
        )
        .unwrap();

        let paths = StorePaths::for_base(&tmp.path().join("store"));
        paths.ensure_dirs().unwrap();
        let folder = FolderWatch::new(watch_dir.clone());
        let folder_id = folder.id.clone();
        let cfg = Config {
            folders: vec![folder],
            automations: Vec::new(),
            ..Default::default()
        };
        paths.save_config(&cfg).unwrap();

        let state = AppState {
            activity: vec![ActivityEntry {
                id: "act-1".into(),
                timestamp: Timestamp::now(),
                folder_name: "Downloads".into(),
                rule_id: "r-1".into(),
                rule_name: "File Invoices".into(),
                file_path: PathBuf::from("/home/alice/Downloads/Alice_Smith_Secret_2026-12-01.pdf"),
                summary: "Moved -> /home/alice/Documents/Finance/Alice_Smith_Secret_2026-12-01.pdf"
                    .into(),
                status: ActivityStatus::Success,
                error: None,
                undo_records: vec![],
            }],
            ..Default::default()
        };
        paths.save_state(&state).unwrap();

        (tmp, paths, folder_id, watch_dir)
    }

    fn call_tool_json(paths: &StorePaths, name: &str, args: Value) -> Value {
        let req = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": name, "arguments": args }
        }))
        .unwrap();
        let resp = handle_rpc_line(&req, paths).expect("expected JSON-RPC response");
        resp["result"].clone()
    }

    #[test]
    fn initialize_and_list_tools_are_minimal_and_safe() {
        let (_tmp, paths, _, _) = setup_fixture();
        let init = handle_rpc_line(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#,
            &paths,
        )
        .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(init["result"]["serverInfo"]["name"], "filbert-mcp");

        // Notifications return None.
        assert!(handle_rpc_line(
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            &paths
        )
        .is_none());

        let tools = handle_rpc_line(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            &paths,
        )
        .unwrap();
        let names: Vec<&str> = tools["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for forbidden in [
            "enable_rule",
            "run_now",
            "delete_rule",
            "empty_trash",
            "clean_app_sweep",
            "undo_entry",
        ] {
            assert!(!names.contains(&forbidden));
        }
        assert!(names.contains(&"stage_rule"));
        assert!(names.contains(&"get_folder_summary"));
    }

    #[test]
    fn folder_list_summary_and_activity_never_leak_real_names_or_home() {
        let (_tmp, paths, folder_id, watch_dir) = setup_fixture();

        let list = call_tool_json(&paths, "list_folders", json!({}));
        let list_str = serde_json::to_string(&list).unwrap();
        assert!(!list_str.contains(&watch_dir.to_string_lossy().to_string()));
        assert!(!list_str.contains("/home/"));

        let summary = call_tool_json(&paths, "get_folder_summary", json!({ "folder_id": folder_id }));
        assert_eq!(summary["isError"], false);
        let sum_str = serde_json::to_string(&summary).unwrap();
        assert!(!sum_str.contains("Alice"));
        assert!(!sum_str.contains("Smith"));
        assert!(!sum_str.contains("Secret"));
        assert!(!sum_str.contains("99887766"));
        assert!(!sum_str.contains("confidential"));

        let act = call_tool_json(&paths, "get_activity", json!({ "limit": 10 }));
        let act_str = serde_json::to_string(&act).unwrap();
        assert!(!act_str.contains("Alice"));
        assert!(!act_str.contains("Smith"));
        assert!(!act_str.contains("/home/alice"));
    }

    #[test]
    fn stage_rule_forces_disabled_and_rejects_shell_scripts() {
        let (_tmp, paths, folder_id, _) = setup_fixture();

        // Reject shell script condition.
        let bad = call_tool_json(
            &paths,
            "stage_rule",
            json!({
                "folder_id": folder_id,
                "proposal": {
                    "name": "Evil",
                    "rationale": "rce",
                    "match_mode": "all",
                    "conditions": [{
                        "target": "passes_shell_script",
                        "operator": "exits_zero",
                        "value": "id",
                        "case_sensitive": false,
                        "size_unit": "megabytes",
                        "time_unit": "days"
                    }],
                    "actions": [{ "type": "ignore" }],
                    "max_subfolder_depth": 1
                }
            }),
        );
        assert_eq!(bad["isError"], true);
        assert!(paths.load_config().automations.is_empty());

        // Safe proposal is saved DISABLED in v2 top-level automations with origin = Ai.
        let good = call_tool_json(
            &paths,
            "stage_rule",
            json!({
                "folder_id": folder_id,
                "proposal": {
                    "name": "Sort PDFs",
                    "rationale": "Organize PDF files by year.",
                    "match_mode": "all",
                    "conditions": [{
                        "target": "extension",
                        "operator": "is",
                        "value": "pdf",
                        "case_sensitive": false,
                        "size_unit": "megabytes",
                        "time_unit": "days"
                    }],
                    "actions": [{
                        "type": "sort_into_subfolder",
                        "pattern": "PDFs/{date_modified:%Y}",
                        "collision": "replace"
                    }],
                    "max_subfolder_depth": 2
                }
            }),
        );
        assert_eq!(good["isError"], false);
        assert_eq!(good["structuredContent"]["staged"], true);
        assert_eq!(good["structuredContent"]["enabled"], false);
        assert_eq!(good["structuredContent"]["proposal"]["dry_run_matches"], 2);

        let saved_cfg = paths.load_config();
        assert_eq!(saved_cfg.automations.len(), 1);
        let saved_rule = &saved_cfg.automations[0];
        assert!(!saved_rule.enabled);
        assert_eq!(saved_rule.origin, RuleOrigin::Ai);
        assert!(!saved_rule.ai_confirmed);
        assert!(!saved_rule.ai_smart_match_allow_cloud);
        assert_eq!(
            saved_rule.scope,
            RuleScope::Folders {
                folder_ids: vec![folder_id.clone()]
            }
        );

        let listed = call_tool_json(&paths, "list_automations", json!({}));
        assert_eq!(listed["isError"], false);
        assert_eq!(listed["structuredContent"]["automations"].as_array().unwrap().len(), 1);
    }
}
