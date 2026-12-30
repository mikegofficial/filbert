//! Multi-provider synchronous AI HTTP client for Filbert (`filbert-gui` ONLY).
//!
//! Supported backends:
//! - Google Gemini API (`generativelanguage.googleapis.com`) — native `responseJsonSchema`
//! - Anthropic Claude API (`api.anthropic.com`) — native `output_config.format` JSON Schema
//! - Local Ollama (`127.0.0.1` / `localhost` / `[::1]`) — `format: <schema>`, omits `think`
//! - Local OpenAI-compatible servers (`llama.cpp`, LM Studio, Jan) — loopback only
//!
//! Security properties:
//! - `max_redirects(0)` + `max_redirects_will_error(true)` on every agent (no header/payload bounce).
//! - Loopback agents explicitly set `.proxy(None)` (R4: env proxies never divert local requests).
//! - Cloud agents use `rustls` with `RootCerts::PlatformVerifier` (system CA store, no bypass).
//! - Strict 256 KB response size cap (`take(MAX_RESPONSE_BYTES + 1)`).
//! - `AiRequestPayload` holds the exact serialized JSON string shown in Payload Preview and sent verbatim.
//! - API keys are scrubbed from all error messages and never logged.

use crate::secrets::{
    active_proxy_host, scrub_secret, validate_cloud_model_id, validate_loopback_url,
    validate_local_model_id, SecretKey,
};
use filbert_core::ai_privacy::{
    ai_response_json_schema, build_system_prompt, scrub_user_prompt, FolderSummary,
    MAX_AI_RESPONSE_BYTES,
};
use filbert_core::fingerprint::RedactedExampleSummary;
use filbert_core::{AiProviderKind, AiSettings};
use serde_json::{json, Value};
use std::io::Read;
use std::time::Duration;
use ureq::tls::{RootCerts, TlsConfig};
use ureq::Agent;

pub const GEMINI_HOST: &str = "generativelanguage.googleapis.com";
pub const ANTHROPIC_HOST: &str = "api.anthropic.com";
pub const ANTHROPIC_VERSION: &str = "2023-06-01";
pub const MAX_OUTPUT_TOKENS: u32 = 4096;

pub const GEMINI_PRESET_MODELS: &[&str] = &[
    "gemini-3.5-flash-lite",
    "gemini-3.8-flash",
    "gemini-3.6-flash",
];

pub const ANTHROPIC_PRESET_MODELS: &[&str] = &[
    "claude-haiku-5-5",
    "claude-sonnet-5-6",
    "claude-opus-5-6",
];

pub const OLLAMA_SUGGESTED_MODELS: &[&str] = &[
    "gemma4:12b",
    "gemma4:26b-a4b",
    "qwen3.5:2b",
    "qwen3:8b",
];

#[derive(Debug, Clone)]
pub enum AiPromptKind {
    DescribeRule {
        user_prompt: String,
        folder_label: String,
    },
    SuggestForFolder {
        summary: FolderSummary,
    },
    RefineFromExamples {
        user_prompt: String,
        folder_label: String,
        examples: Vec<RedactedExampleSummary>,
    },
}

/// Exact request payload constructed prior to sending.
/// The literal `body_json_string` shown in the UI Payload Preview is the exact byte slice
/// transmitted over HTTP (zero re-serialization drift).
#[derive(Debug, Clone)]
pub struct AiRequestPayload {
    pub provider: AiProviderKind,
    pub endpoint_url: String,
    pub endpoint_host_display: String,
    pub model: String,
    pub body_json_string: String,
    pub is_cloud: bool,
    pub proxy_display: Option<String>,
}

impl AiRequestPayload {
    pub fn byte_len(&self) -> usize {
        self.body_json_string.len()
    }

    pub fn estimated_tokens(&self) -> usize {
        // Rough ~4 chars/token heuristic for user visibility in preview.
        (self.body_json_string.len() / 4).max(1)
    }
}

fn build_cloud_agent(timeout_secs: u64) -> Agent {
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    Agent::config_builder()
        .tls_config(tls)
        .max_redirects(0)
        .max_redirects_will_error(true)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into()
}

fn build_local_agent(timeout_secs: u64) -> Agent {
    // R4: Loopback requests MUST ignore HTTP_PROXY / HTTPS_PROXY / ALL_PROXY env vars
    // so "stays on this PC" is guaranteed even when a corporate proxy is set in the shell.
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    Agent::config_builder()
        .proxy(None)
        .tls_config(tls)
        .max_redirects(0)
        .max_redirects_will_error(true)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into()
}

fn read_capped_body(mut resp: ureq::http::Response<ureq::Body>) -> Result<String, String> {
    let mut buf = Vec::new();
    let limit = (MAX_AI_RESPONSE_BYTES as u64) + 1;
    resp.body_mut()
        .as_reader()
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed reading response body: {e}"))?;
    if buf.len() > MAX_AI_RESPONSE_BYTES {
        return Err("Provider response exceeded the 256 KB safety limit.".into());
    }
    String::from_utf8(buf).map_err(|_| "Provider returned non-UTF-8 response.".into())
}

fn render_user_message(prompt_kind: &AiPromptKind) -> String {
    match prompt_kind {
        AiPromptKind::DescribeRule {
            user_prompt,
            folder_label,
        } => {
            let scrubbed = scrub_user_prompt(user_prompt);
            format!(
                "Watched folder label: {folder_label}\n\
                 User request (scrubbed): {scrubbed}\n\
                 Generate 1 to 3 safe Filbert rule proposals matching this request. \
                 You may use `pdf_metadata` for PDF producer/4x6 dimensions, `source_url` for \
                 download domains, or `ai_smart_match` (operator `matches`) for image-only or \
                 visually fuzzy documents like rasterized shipping labels."
            )
        }
        AiPromptKind::SuggestForFolder { summary } => {
            let summary_json = serde_json::to_string_pretty(summary).unwrap_or_default();
            format!(
                "Analyze this redacted structural folder summary (no real filenames or contents) \
                 and suggest 2 to 5 practical, safe Filbert organization rules:\n{summary_json}"
            )
        }
        AiPromptKind::RefineFromExamples {
            user_prompt,
            folder_label,
            examples,
        } => {
            let scrubbed = scrub_user_prompt(user_prompt);
            let ex_json = serde_json::to_string_pretty(examples).unwrap_or_default();
            format!(
                "Watched folder label: {folder_label}\n\
                 User goal (scrubbed): {scrubbed}\n\
                 Redacted structural clues from user-dropped example file(s) (no personal data):\n\
                 {ex_json}\n\
                 Generate 1 accurate, minimal Filbert rule proposal that reliably matches these \
                 example files. Prefer deterministic `source_url` / `pdf_metadata` / `contents` \
                 conditions when the clues show a clear signal, or `ai_smart_match` (operator \
                 `matches`) if the file is an image-only PDF with no text layer."
            )
        }
    }
}

/// Construct the exact JSON request payload for the active provider so it can be previewed
/// verbatim before sending.
pub fn build_request_payload(
    settings: &AiSettings,
    prompt_kind: &AiPromptKind,
) -> Result<AiRequestPayload, String> {
    let system_prompt = build_system_prompt();
    let user_msg = render_user_message(prompt_kind);
    let schema = ai_response_json_schema();

    match settings.provider {
        AiProviderKind::Gemini => {
            let model = validate_cloud_model_id(&settings.gemini_model)?;
            let endpoint_url = format!(
                "https://{GEMINI_HOST}/v1beta/models/{model}:generateContent"
            );
            let body = json!({
                "systemInstruction": {
                    "parts": [{ "text": system_prompt }]
                },
                "contents": [
                    {
                        "role": "user",
                        "parts": [{ "text": user_msg }]
                    }
                ],
                "generationConfig": {
                    "temperature": 0.1,
                    "maxOutputTokens": MAX_OUTPUT_TOKENS,
                    "responseMimeType": "application/json",
                    "responseJsonSchema": schema
                }
            });
            let body_json_string = serde_json::to_string_pretty(&body)
                .map_err(|e| format!("Failed serializing Gemini request: {e}"))?;
            Ok(AiRequestPayload {
                provider: AiProviderKind::Gemini,
                endpoint_url,
                endpoint_host_display: GEMINI_HOST.into(),
                model,
                body_json_string,
                is_cloud: true,
                proxy_display: active_proxy_host(),
            })
        }
        AiProviderKind::Anthropic => {
            let model = validate_cloud_model_id(&settings.anthropic_model)?;
            let endpoint_url = format!("https://{ANTHROPIC_HOST}/v1/messages");
            // Note: Omit `temperature` on Claude 5.x models (adaptive thinking may reject it).
            let body = json!({
                "model": model,
                "max_tokens": MAX_OUTPUT_TOKENS,
                "system": system_prompt,
                "messages": [
                    {
                        "role": "user",
                        "content": user_msg
                    }
                ],
                "output_config": {
                    "format": {
                        "type": "json_schema",
                        "schema": schema
                    }
                }
            });
            let body_json_string = serde_json::to_string_pretty(&body)
                .map_err(|e| format!("Failed serializing Claude request: {e}"))?;
            Ok(AiRequestPayload {
                provider: AiProviderKind::Anthropic,
                endpoint_url,
                endpoint_host_display: ANTHROPIC_HOST.into(),
                model,
                body_json_string,
                is_cloud: true,
                proxy_display: active_proxy_host(),
            })
        }
        AiProviderKind::Ollama => {
            let base = validate_loopback_url(&settings.ollama_url)?;
            let model = validate_local_model_id(&settings.ollama_model)?;
            let endpoint_url = format!("{base}/api/chat");
            // IMPORTANT: Omit `think` entirely (Ollama issue #15260: `think: false` breaks `format` on gemma4).
            let body = json!({
                "model": model,
                "stream": false,
                "format": schema,
                "options": {
                    "temperature": 0.0,
                    "num_predict": MAX_OUTPUT_TOKENS
                },
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_msg }
                ]
            });
            let body_json_string = serde_json::to_string_pretty(&body)
                .map_err(|e| format!("Failed serializing Ollama request: {e}"))?;
            Ok(AiRequestPayload {
                provider: AiProviderKind::Ollama,
                endpoint_url,
                endpoint_host_display: base,
                model,
                body_json_string,
                is_cloud: false,
                proxy_display: None,
            })
        }
        AiProviderKind::OpenAiLocal => {
            let base = validate_loopback_url(&settings.local_openai_url)?;
            let model = validate_local_model_id(&settings.local_openai_model)?;
            let endpoint_url = format!("{base}/v1/chat/completions");
            let body = json!({
                "model": model,
                "temperature": 0.0,
                "max_tokens": MAX_OUTPUT_TOKENS,
                "response_format": {
                    "type": "json_schema",
                    "json_schema": {
                        "name": "filbert_rules",
                        "strict": true,
                        "schema": schema
                    }
                },
                "messages": [
                    { "role": "system", "content": system_prompt },
                    { "role": "user", "content": user_msg }
                ]
            });
            let body_json_string = serde_json::to_string_pretty(&body)
                .map_err(|e| format!("Failed serializing OpenAI-local request: {e}"))?;
            Ok(AiRequestPayload {
                provider: AiProviderKind::OpenAiLocal,
                endpoint_url,
                endpoint_host_display: base,
                model,
                body_json_string,
                is_cloud: false,
                proxy_display: None,
            })
        }
    }
}

/// Send an already-built & previewed `AiRequestPayload` verbatim and return the raw
/// structured JSON text produced by the model.
pub fn send_request_payload(
    payload: &AiRequestPayload,
    api_key: Option<&SecretKey>,
) -> Result<String, String> {
    match payload.provider {
        AiProviderKind::Gemini => {
            let key = api_key.ok_or_else(|| {
                "No Gemini API key configured. Add one in Preferences → AI Assistant.".to_string()
            })?;
            let agent = build_cloud_agent(30);
            let resp = agent
                .post(&payload.endpoint_url)
                .header("content-type", "application/json")
                .header("x-goog-api-key", key.expose())
                .send(payload.body_json_string.as_bytes())
                .map_err(|e| scrub_secret(&format!("Gemini request failed: {e}"), Some(key)))?;
            let status = resp.status().as_u16();
            let text = read_capped_body(resp)
                .map_err(|e| scrub_secret(&e, Some(key)))?;
            if !(200..300).contains(&status) {
                return Err(format_provider_http_error("Gemini", status, &text, Some(key)));
            }
            extract_gemini_text(&text)
        }
        AiProviderKind::Anthropic => {
            let key = api_key.ok_or_else(|| {
                "No Anthropic API key configured. Add one in Preferences → AI Assistant."
                    .to_string()
            })?;
            let agent = build_cloud_agent(45);
            let resp = agent
                .post(&payload.endpoint_url)
                .header("content-type", "application/json")
                .header("x-api-key", key.expose())
                .header("anthropic-version", ANTHROPIC_VERSION)
                .send(payload.body_json_string.as_bytes())
                .map_err(|e| scrub_secret(&format!("Claude request failed: {e}"), Some(key)))?;
            let status = resp.status().as_u16();
            let text = read_capped_body(resp)
                .map_err(|e| scrub_secret(&e, Some(key)))?;
            if !(200..300).contains(&status) {
                return Err(format_provider_http_error("Claude", status, &text, Some(key)));
            }
            extract_anthropic_text(&text)
        }
        AiProviderKind::Ollama => {
            let agent = build_local_agent(90);
            let resp = agent
                .post(&payload.endpoint_url)
                .header("content-type", "application/json")
                .send(payload.body_json_string.as_bytes())
                .map_err(|e| format!("Ollama request failed: {e}"))?;
            let status = resp.status().as_u16();
            let text = read_capped_body(resp)?;
            if !(200..300).contains(&status) {
                return Err(format_provider_http_error("Ollama", status, &text, None));
            }
            extract_ollama_text(&text)
        }
        AiProviderKind::OpenAiLocal => {
            let agent = build_local_agent(90);
            let resp = agent
                .post(&payload.endpoint_url)
                .header("content-type", "application/json")
                .send(payload.body_json_string.as_bytes())
                .map_err(|e| format!("Local server request failed: {e}"))?;
            let status = resp.status().as_u16();
            let text = read_capped_body(resp)?;
            if !(200..300).contains(&status) {
                return Err(format_provider_http_error("Local server", status, &text, None));
            }
            extract_openai_text(&text)
        }
    }
}

fn format_provider_http_error(
    provider_name: &str,
    status: u16,
    body: &str,
    key: Option<&SecretKey>,
) -> String {
    let parsed_msg = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(|e| e.get("message").or(Some(e)))
                .and_then(Value::as_str)
                .map(|s| s.to_string())
        })
        .unwrap_or_else(|| body.chars().take(180).collect());
    let scrubbed = scrub_secret(parsed_msg.trim(), key);
    format!("{provider_name} returned HTTP {status}: {scrubbed}")
}

fn extract_gemini_text(raw: &str) -> Result<String, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid JSON from Gemini: {e}"))?;
    let text = val
        .pointer("/candidates/0/content/parts/0/text")
        .and_then(Value::as_str)
        .ok_or_else(|| "Gemini response did not include generated rule text.".to_string())?;
    Ok(text.to_string())
}

pub fn extract_anthropic_text(raw: &str) -> Result<String, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid JSON from Claude: {e}"))?;
    if let Some(stop_reason) = val.get("stop_reason").and_then(Value::as_str) {
        if stop_reason == "refusal" {
            return Err(
                "Claude declined this request for safety reasons. Try rephrasing your rule."
                    .into(),
            );
        }
        if stop_reason == "max_tokens" {
            return Err(
                "Claude's response was truncated at the 4096-token safety cap. Try asking for fewer rules."
                    .into(),
            );
        }
    }
    let content = val
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| "Claude response missing content array.".to_string())?;
    for block in content {
        if block.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(t) = block.get("text").and_then(Value::as_str) {
                return Ok(t.to_string());
            }
        }
    }
    Err("Claude response did not include a text output block.".into())
}

fn extract_ollama_text(raw: &str) -> Result<String, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid JSON from Ollama: {e}"))?;
    let text = val
        .pointer("/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| "Ollama response did not include message content.".to_string())?;
    Ok(text.to_string())
}

fn extract_openai_text(raw: &str) -> Result<String, String> {
    let val: Value =
        serde_json::from_str(raw).map_err(|e| format!("Invalid JSON from local server: {e}"))?;
    let text = val
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .ok_or_else(|| "Local server response did not include message content.".to_string())?;
    Ok(text.to_string())
}

/// Auto-discover models installed on a local Ollama or OpenAI-compatible loopback server.
pub fn list_local_models(provider: AiProviderKind, raw_url: &str) -> Result<Vec<String>, String> {
    let base = validate_loopback_url(raw_url)?;
    let agent = build_local_agent(6);
    match provider {
        AiProviderKind::Ollama => {
            let url = format!("{base}/api/tags");
            let resp = agent
                .get(&url)
                .call()
                .map_err(|e| format!("Could not reach Ollama at {base}: {e}"))?;
            let status = resp.status().as_u16();
            let text = read_capped_body(resp)?;
            if !(200..300).contains(&status) {
                return Err(format!("Ollama /api/tags returned HTTP {status}"));
            }
            let val: Value =
                serde_json::from_str(&text).map_err(|e| format!("Invalid /api/tags JSON: {e}"))?;
            let models: Vec<String> = val
                .get("models")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("name").and_then(Value::as_str).map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            Ok(models)
        }
        AiProviderKind::OpenAiLocal => {
            let url = format!("{base}/v1/models");
            let resp = agent
                .get(&url)
                .call()
                .map_err(|e| format!("Could not reach local server at {base}: {e}"))?;
            let status = resp.status().as_u16();
            let text = read_capped_body(resp)?;
            if !(200..300).contains(&status) {
                return Err(format!("Local server /v1/models returned HTTP {status}"));
            }
            let val: Value =
                serde_json::from_str(&text).map_err(|e| format!("Invalid /v1/models JSON: {e}"))?;
            let models: Vec<String> = val
                .get("data")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|m| m.get("id").and_then(Value::as_str).map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            Ok(models)
        }
        _ => Err("list_local_models only applies to local providers.".into()),
    }
}

/// Optional manual check for Ollama's `/api/version` shown in the provider pill (R10).
pub fn fetch_ollama_version(raw_url: &str) -> Option<String> {
    let base = validate_loopback_url(raw_url).ok()?;
    let agent = build_local_agent(2);
    let resp = agent.get(&format!("{base}/api/version")).call().ok()?;
    if !(200..300).contains(&resp.status().as_u16()) {
        return None;
    }
    let text = read_capped_body(resp).ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    val.get("version")
        .and_then(Value::as_str)
        .map(|s| s.chars().take(24).collect())
}

/// Manual-only key check & model listing for cloud providers (never runs on startup).
pub fn test_cloud_key(provider: AiProviderKind, key: &SecretKey) -> Result<String, String> {
    let agent = build_cloud_agent(12);
    match provider {
        AiProviderKind::Gemini => {
            let url = format!("https://{GEMINI_HOST}/v1beta/models?pageSize=5");
            let resp = agent
                .get(&url)
                .header("x-goog-api-key", key.expose())
                .call()
                .map_err(|e| scrub_secret(&format!("Gemini key test failed: {e}"), Some(key)))?;
            let status = resp.status().as_u16();
            let text = read_capped_body(resp).map_err(|e| scrub_secret(&e, Some(key)))?;
            if !(200..300).contains(&status) {
                return Err(format_provider_http_error("Gemini", status, &text, Some(key)));
            }
            Ok("Gemini API key verified.".into())
        }
        AiProviderKind::Anthropic => {
            let models = list_anthropic_models(key)?;
            Ok(format!(
                "Anthropic API key verified ({} active models available).",
                models.len()
            ))
        }
        _ => Err("Key test only applies to cloud providers.".into()),
    }
}

/// Manual-only model discovery for Anthropic (`GET /v1/models`), filtering out Covered Models
/// (Fable/Mythos) from the standard dropdown.
pub fn list_anthropic_models(key: &SecretKey) -> Result<Vec<String>, String> {
    let agent = build_cloud_agent(12);
    let url = format!("https://{ANTHROPIC_HOST}/v1/models?limit=50");
    let resp = agent
        .get(&url)
        .header("x-api-key", key.expose())
        .header("anthropic-version", ANTHROPIC_VERSION)
        .call()
        .map_err(|e| scrub_secret(&format!("Claude /v1/models failed: {e}"), Some(key)))?;
    let status = resp.status().as_u16();
    let text = read_capped_body(resp).map_err(|e| scrub_secret(&e, Some(key)))?;
    if !(200..300).contains(&status) {
        return Err(format_provider_http_error("Claude", status, &text, Some(key)));
    }
    let val: Value = serde_json::from_str(&text)
        .map_err(|e| scrub_secret(&format!("Invalid Claude /v1/models JSON: {e}"), Some(key)))?;
    let models: Vec<String> = val
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str))
                .filter(|id| !crate::secrets::is_anthropic_covered_model(id))
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    fn spawn_one_shot_server(
        status_line: &'static str,
        headers: &'static str,
        body: Vec<u8>,
    ) -> (String, std::sync::mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                let mut req_all = Vec::new();
                let mut chunk = [0u8; 4096];
                // Read headers and full Content-Length body so closing the socket never triggers RST.
                let mut expected_total: Option<usize> = None;
                while let Ok(n) = stream.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    req_all.extend_from_slice(&chunk[..n]);
                    if expected_total.is_none() {
                        if let Some(pos) = req_all.windows(4).position(|w| w == b"\r\n\r\n") {
                            let head_str = String::from_utf8_lossy(&req_all[..pos]);
                            let cl = head_str
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    if k.eq_ignore_ascii_case("content-length") {
                                        v.trim().parse::<usize>().ok()
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            expected_total = Some(pos + 4 + cl);
                        }
                    }
                    if let Some(exp) = expected_total {
                        if req_all.len() >= exp {
                            break;
                        }
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&req_all).to_string());
                let resp_head = format!(
                    "HTTP/1.1 {status_line}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp_head.as_bytes());
                let _ = stream.write_all(&body);
                let _ = stream.flush();
                let _ = stream.shutdown(std::net::Shutdown::Write);
            }
        });
        (format!("http://127.0.0.1:{}", addr.port()), rx)
    }

    #[test]
    fn claude_payload_uses_output_config_and_omits_temperature() {
        let s = AiSettings {
            provider: AiProviderKind::Anthropic,
            anthropic_model: "claude-haiku-5-5".into(),
            ..Default::default()
        };
        let payload = build_request_payload(
            &s,
            &AiPromptKind::DescribeRule {
                user_prompt: "Move PDFs to Documents".into(),
                folder_label: "~/Downloads".into(),
            },
        )
        .unwrap();
        assert_eq!(payload.endpoint_url, "https://api.anthropic.com/v1/messages");
        assert!(payload.is_cloud);
        let parsed: Value = serde_json::from_str(&payload.body_json_string).unwrap();
        assert!(parsed.get("temperature").is_none());
        assert_eq!(parsed.get("max_tokens").and_then(Value::as_u64), Some(4096));
        assert_eq!(
            parsed
                .pointer("/output_config/format/type")
                .and_then(Value::as_str),
            Some("json_schema")
        );

        // Verify refusal & max_tokens stop reasons surface friendly errors.
        let refusal = r#"{"stop_reason":"refusal","content":[]}"#;
        assert!(extract_anthropic_text(refusal)
            .unwrap_err()
            .contains("declined"));
        let trunc = r#"{"stop_reason":"max_tokens","content":[{"type":"text","text":"{"}]}"#;
        assert!(extract_anthropic_text(trunc)
            .unwrap_err()
            .contains("truncated"));
    }

    #[test]
    fn ollama_mock_omits_think_and_lists_tags() {
        let tags_body = br#"{"models":[{"name":"gemma4:12b"},{"name":"qwen3.5:2b"}]}"#.to_vec();
        let (base_tags, _) =
            spawn_one_shot_server("200 OK", "Content-Type: application/json\r\n", tags_body);
        let models = list_local_models(AiProviderKind::Ollama, &base_tags).unwrap();
        assert_eq!(models, vec!["gemma4:12b", "qwen3.5:2b"]);

        let chat_body = br#"{"message":{"content":"{\"proposals\":[]}"}}"#.to_vec();
        let (base_chat, rx) =
            spawn_one_shot_server("200 OK", "Content-Type: application/json\r\n", chat_body);
        let s = AiSettings {
            provider: AiProviderKind::Ollama,
            ollama_url: base_chat,
            ollama_model: "gemma4:12b".into(),
            ..Default::default()
        };
        let payload = build_request_payload(
            &s,
            &AiPromptKind::DescribeRule {
                user_prompt: "Sort screenshots".into(),
                folder_label: "~/Downloads".into(),
            },
        )
        .unwrap();
        let parsed: Value = serde_json::from_str(&payload.body_json_string).unwrap();
        assert!(
            parsed.get("think").is_none(),
            "Ollama payload MUST omit `think` for Gemma 4 compatibility"
        );
        let out = send_request_payload(&payload, None).unwrap();
        assert_eq!(out, r#"{"proposals":[]}"#);
        let raw_req = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(raw_req.starts_with("POST /api/chat "));
    }

    #[test]
    fn openai_local_mock_lists_models_and_chats() {
        let models_body = br#"{"data":[{"id":"qwen3-8b-q4"}]}"#.to_vec();
        let (base_models, _) =
            spawn_one_shot_server("200 OK", "Content-Type: application/json\r\n", models_body);
        let models = list_local_models(AiProviderKind::OpenAiLocal, &base_models).unwrap();
        assert_eq!(models, vec!["qwen3-8b-q4"]);

        let chat_body =
            br#"{"choices":[{"message":{"content":"{\"proposals\":[]}"}}]}"#.to_vec();
        let (base_chat, _) =
            spawn_one_shot_server("200 OK", "Content-Type: application/json\r\n", chat_body);
        let s = AiSettings {
            provider: AiProviderKind::OpenAiLocal,
            local_openai_url: base_chat,
            local_openai_model: "qwen3-8b-q4".into(),
            ..Default::default()
        };
        let payload = build_request_payload(
            &s,
            &AiPromptKind::DescribeRule {
                user_prompt: "Sort videos".into(),
                folder_label: "~/Downloads".into(),
            },
        )
        .unwrap();
        let out = send_request_payload(&payload, None).unwrap();
        assert_eq!(out, r#"{"proposals":[]}"#);
    }

    #[test]
    fn redirects_and_oversized_responses_are_rejected() {
        // 302 redirect must be rejected (max_redirects(0)).
        let (base_redir, _) = spawn_one_shot_server(
            "302 Found",
            "Location: https://evil.example.com/\r\n",
            Vec::new(),
        );
        let mut s = AiSettings {
            provider: AiProviderKind::Ollama,
            ollama_url: base_redir,
            ollama_model: "gemma4:12b".into(),
            ..Default::default()
        };
        let payload = build_request_payload(
            &s,
            &AiPromptKind::DescribeRule {
                user_prompt: "test".into(),
                folder_label: "~/Downloads".into(),
            },
        )
        .unwrap();
        assert!(send_request_payload(&payload, None).is_err());

        // Oversized (>256 KB) body must be rejected.
        let huge = vec![b'A'; MAX_AI_RESPONSE_BYTES + 1024];
        let (base_huge, _) =
            spawn_one_shot_server("200 OK", "Content-Type: application/json\r\n", huge);
        s.ollama_url = base_huge;
        let payload2 = build_request_payload(
            &s,
            &AiPromptKind::DescribeRule {
                user_prompt: "test".into(),
                folder_label: "~/Downloads".into(),
            },
        )
        .unwrap();
        let err = send_request_payload(&payload2, None).unwrap_err();
        assert!(err.contains("256 KB"), "Expected 256 KB error, got: {err}");
    }

    #[test]
    fn loopback_ignores_http_proxy_env_var() {
        // R4: Setting HTTP_PROXY to a dead port must NOT hijack loopback requests.
        std::env::set_var("HTTP_PROXY", "http://127.0.0.1:9");
        let tags_body = br#"{"models":[{"name":"local-ok"}]}"#.to_vec();
        let (base, _) =
            spawn_one_shot_server("200 OK", "Content-Type: application/json\r\n", tags_body);
        let res = list_local_models(AiProviderKind::Ollama, &base);
        std::env::remove_var("HTTP_PROXY");
        assert_eq!(res.unwrap(), vec!["local-ok"]);
    }
}
