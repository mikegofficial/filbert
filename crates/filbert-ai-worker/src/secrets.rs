//! FreeDesktop Secret Service API key storage (with explicit session-only fallback),
//! strict loopback URL validation, and model-ID / proxy helpers for Filbert's AI Assistant.

use filbert_core::AiProviderKind;
use std::collections::HashMap;
use std::fmt;
use zeroize::Zeroizing;

pub const KEYRING_SERVICE: &str = "io.github.mikegofficial.Filbert";

/// Zeroizing API key wrapper whose `Debug` impl never prints the secret value.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretKey(Zeroizing<String>);

impl SecretKey {
    pub fn new(raw: String) -> Self {
        Self(Zeroizing::new(raw))
    }

    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey([REDACTED])")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyStorageBackend {
    EnvVar,
    SecretService,
    SessionOnly,
    None,
}

impl KeyStorageBackend {
    pub fn description(self, provider: AiProviderKind) -> String {
        match self {
            Self::EnvVar => format!("Provided by ${}", env_var_name(provider).unwrap_or("ENV")),
            Self::SecretService => {
                "Stored in FreeDesktop Secret Service (GNOME Keyring / oo7-daemon)".into()
            }
            Self::SessionOnly => {
                "Session only (in-memory; Secret Service unavailable — never written to disk)".into()
            }
            Self::None => "No API key configured".into(),
        }
    }
}

pub fn env_var_name(provider: AiProviderKind) -> Option<&'static str> {
    match provider {
        AiProviderKind::Gemini => Some("GEMINI_API_KEY"),
        AiProviderKind::Anthropic => Some("ANTHROPIC_API_KEY"),
        AiProviderKind::Ollama | AiProviderKind::OpenAiLocal => None,
    }
}

pub fn keyring_account_name(provider: AiProviderKind) -> Option<&'static str> {
    match provider {
        AiProviderKind::Gemini => Some("gemini-api-key"),
        AiProviderKind::Anthropic => Some("anthropic-api-key"),
        AiProviderKind::Ollama | AiProviderKind::OpenAiLocal => None,
    }
}

fn secret_service_attrs(account: &str) -> HashMap<&'static str, &str> {
    let mut attrs = HashMap::with_capacity(3);
    attrs.insert("service", KEYRING_SERVICE);
    attrs.insert("username", account);
    attrs.insert("target", "default");
    attrs
}

fn secret_service_get(account: &str) -> Option<String> {
    let ss =
        dbus_secret_service::SecretService::connect(dbus_secret_service::EncryptionType::Dh).ok()?;
    let mut search = HashMap::with_capacity(2);
    search.insert("service", KEYRING_SERVICE);
    search.insert("username", account);
    let results = ss.search_items(search).ok()?;
    let item = results
        .unlocked
        .into_iter()
        .chain(results.locked)
        .next()?;
    if item.is_locked().unwrap_or(false) {
        let _ = item.unlock();
    }
    let bytes = Zeroizing::new(item.get_secret().ok()?);
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

fn secret_service_set(account: &str, secret: &str) -> Result<(), String> {
    let ss =
        dbus_secret_service::SecretService::connect(dbus_secret_service::EncryptionType::Dh)
            .map_err(|e| e.to_string())?;
    let collection = ss.get_default_collection().map_err(|e| e.to_string())?;
    collection.ensure_unlocked().map_err(|e| e.to_string())?;
    let label = format!("Filbert API Key ({account})");
    collection
        .create_item(
            &label,
            secret_service_attrs(account),
            secret.as_bytes(),
            true,
            "text/plain",
        )
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn secret_service_delete(account: &str) {
    let Ok(ss) =
        dbus_secret_service::SecretService::connect(dbus_secret_service::EncryptionType::Dh)
    else {
        return;
    };
    let mut search = HashMap::with_capacity(2);
    search.insert("service", KEYRING_SERVICE);
    search.insert("username", account);
    if let Ok(results) = ss.search_items(search) {
        for item in results.unlocked.into_iter().chain(results.locked) {
            let _ = item.delete();
        }
    }
}

/// Load a cloud provider's API key: environment variable first, then Secret Service,
/// then explicit in-memory session fallback. Never spawns subprocesses or reads `config.json`.
pub fn load_api_key(
    provider: AiProviderKind,
    session_keys: &HashMap<AiProviderKind, Zeroizing<String>>,
) -> (Option<SecretKey>, KeyStorageBackend) {
    if let Some(env_name) = env_var_name(provider) {
        if let Ok(val) = std::env::var(env_name) {
            let trimmed = val.trim().to_string();
            if !trimmed.is_empty() {
                return (Some(SecretKey::new(trimmed)), KeyStorageBackend::EnvVar);
            }
        }
    }

    if let Some(account) = keyring_account_name(provider) {
        if let Some(pw) = secret_service_get(account) {
            return (Some(SecretKey::new(pw)), KeyStorageBackend::SecretService);
        }
    }

    if let Some(mem) = session_keys.get(&provider) {
        if !mem.trim().is_empty() {
            return (
                Some(SecretKey::new(mem.as_str().trim().to_string())),
                KeyStorageBackend::SessionOnly,
            );
        }
    }

    (None, KeyStorageBackend::None)
}

/// Persist an API key into FreeDesktop Secret Service. If the keyring daemon is
/// unreachable or locked, falls back explicitly to the zeroizing in-memory `session_keys` map.
/// Never writes secrets to disk.
pub fn save_api_key(
    provider: AiProviderKind,
    raw_key: &str,
    session_keys: &mut HashMap<AiProviderKind, Zeroizing<String>>,
) -> Result<KeyStorageBackend, String> {
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        clear_api_key(provider, session_keys);
        return Ok(KeyStorageBackend::None);
    }
    let Some(account) = keyring_account_name(provider) else {
        return Err("Local providers do not use API keys.".into());
    };

    match secret_service_set(account, trimmed) {
        Ok(()) => {
            session_keys.remove(&provider);
            Ok(KeyStorageBackend::SecretService)
        }
        Err(_) => {
            // Explicit session-only fallback when Secret Service is unavailable.
            session_keys.insert(provider, Zeroizing::new(trimmed.to_string()));
            Ok(KeyStorageBackend::SessionOnly)
        }
    }
}

/// Delete a provider's key from both Secret Service and in-memory session storage.
pub fn clear_api_key(
    provider: AiProviderKind,
    session_keys: &mut HashMap<AiProviderKind, Zeroizing<String>>,
) {
    if let Some(account) = keyring_account_name(provider) {
        secret_service_delete(account);
    }
    session_keys.remove(&provider);
}

/// Scrub any secret key occurrences from an error string before surfacing to UI.
pub fn scrub_secret(msg: &str, key: Option<&SecretKey>) -> String {
    match key {
        Some(k) if !k.expose().is_empty() => msg.replace(k.expose(), "[REDACTED]"),
        _ => msg.to_string(),
    }
}

/// Strict loopback URL validation for local Ollama & OpenAI-compatible endpoints.
///
/// Permits ONLY:
/// - `http` or `https` scheme
/// - Exact host `127.0.0.1`, `[::1]`, or exact lowercase `localhost`
/// - Optional port and clean path (no userinfo, no query string, no fragment)
///
/// Rejects remote hosts, LAN IPs, `localhost.evil.com`, `evil-localhost.com`,
/// `127.0.0.1@evil.com`, decimal/hex IP literals (`2130706433`, `0x7f000001`),
/// query strings, and fragments.
pub fn validate_loopback_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Local server URL cannot be empty.".into());
    }
    if trimmed.contains('#') || trimmed.contains('?') {
        return Err("Local server URL cannot contain query strings or fragments.".into());
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Local server URL cannot contain whitespace or control characters.".into());
    }

    let uri: ureq::http::Uri = trimmed
        .parse()
        .map_err(|_| "Invalid URL syntax.".to_string())?;

    let scheme = uri
        .scheme_str()
        .ok_or_else(|| "URL must start with http:// or https://.".to_string())?;
    if scheme != "http" && scheme != "https" {
        return Err("Only http:// or https:// URLs are allowed.".into());
    }

    if uri.query().is_some() {
        return Err("Local server URL cannot contain query parameters.".into());
    }

    let authority = uri
        .authority()
        .ok_or_else(|| "URL is missing host.".to_string())?;
    if authority.as_str().contains('@') {
        return Err("URL cannot contain userinfo (user@host).".into());
    }

    let host = authority.host();
    let is_loopback = host == "127.0.0.1" || host == "[::1]" || host == "localhost";
    if !is_loopback {
        return Err(format!(
            "Host '{host}' is not allowed — local endpoints are restricted to 127.0.0.1, [::1], or localhost."
        ));
    }

    let path = uri.path().trim_end_matches('/');
    let port_part = authority
        .port_u16()
        .map(|p| format!(":{p}"))
        .unwrap_or_default();
    if path.is_empty() {
        Ok(format!("{scheme}://{host}{port_part}"))
    } else {
        Ok(format!("{scheme}://{host}{port_part}{path}"))
    }
}

/// Strict cloud model-ID validation (`^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$`) to prevent
/// URL path/query/fragment injection in Gemini & Claude endpoints.
pub fn validate_cloud_model_id(model: &str) -> Result<String, String> {
    let trimmed = model.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err("Model ID must be between 1 and 64 characters.".into());
    }
    if trimmed.contains("..") {
        return Err("Model ID cannot contain '..'.".into());
    }
    let mut chars = trimmed.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_alphanumeric() {
        return Err("Model ID must start with an ASCII letter or digit.".into());
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')) {
        return Err("Model ID may only contain ASCII letters, digits, '.', '_', or '-'.".into());
    }
    Ok(trimmed.to_string())
}

/// Local model-ID validation (allows `:` and `/` used by Ollama / llama.cpp tags such as `gemma4:12b`).
pub fn validate_local_model_id(model: &str) -> Result<String, String> {
    let trimmed = model.trim();
    if trimmed.is_empty() || trimmed.len() > 128 {
        return Err("Model name must be between 1 and 128 characters.".into());
    }
    if trimmed.contains("..") || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Model name contains invalid characters.".into());
    }
    Ok(trimmed.to_string())
}

/// Detect Anthropic Covered Models (Fable / Mythos) which carry mandatory 30-day retention
/// so Preferences can display an explicit warning if entered as a custom model.
pub fn is_anthropic_covered_model(model: &str) -> bool {
    let lower = model.to_ascii_lowercase();
    lower.contains("fable") || lower.contains("mythos")
}

/// Return the host[:port] of an active outbound HTTPS proxy from the environment, if any,
/// with any embedded credentials stripped (used to surface `via proxy <host>` in Cloud Preview).
pub fn active_proxy_host() -> Option<String> {
    for var in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(uri) = trimmed.parse::<ureq::http::Uri>() {
                if let Some(auth) = uri.authority() {
                    let host = auth.host();
                    if let Some(port) = auth.port_u16() {
                        return Some(format!("{host}:{port}"));
                    }
                    return Some(host.to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_key_debug_is_redacted() {
        let k = SecretKey::new("AIzaSuperSecretKey12345".into());
        let dbg = format!("{k:?}");
        assert_eq!(dbg, "SecretKey([REDACTED])");
        assert!(!dbg.contains("SuperSecret"));
    }

    #[test]
    fn loopback_url_validator_enforces_strict_allowlist() {
        assert_eq!(
            validate_loopback_url("http://127.0.0.1:11434/").unwrap(),
            "http://127.0.0.1:11434"
        );
        assert_eq!(
            validate_loopback_url("http://localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            validate_loopback_url("http://[::1]:1234").unwrap(),
            "http://[::1]:1234"
        );

        for bad in [
            "https://example.com",
            "http://192.168.1.50:11434",
            "http://evil-localhost.com",
            "http://localhost.evil.com",
            "http://127.0.0.1@evil.com:11434",
            "http://user:pass@127.0.0.1:11434",
            "http://2130706433:11434",
            "http://0x7f000001:11434",
            "http://127.0.0.1:11434?foo=bar",
            "http://127.0.0.1:11434#frag",
            "file:///etc/passwd",
            "http://LOCALHOST:11434",
        ] {
            assert!(
                validate_loopback_url(bad).is_err(),
                "Expected loopback validator to reject: {bad}"
            );
        }
    }

    #[test]
    fn cloud_model_id_validator_blocks_injection() {
        assert!(validate_cloud_model_id("gemini-3.5-flash-lite").is_ok());
        assert!(validate_cloud_model_id("claude-haiku-5-5").is_ok());
        assert!(validate_cloud_model_id("claude-opus-5-6").is_ok());

        for bad in [
            "",
            "../../foo",
            "gemini?key=x",
            "gemini#frag",
            "model/slash",
            "model:colon",
            "-leading-dash",
            &"a".repeat(65),
        ] {
            assert!(
                validate_cloud_model_id(bad).is_err(),
                "Expected cloud model validator to reject: {bad}"
            );
        }
    }

    #[test]
    fn anthropic_covered_model_detection() {
        assert!(is_anthropic_covered_model("claude-fable-5-2"));
        assert!(is_anthropic_covered_model("claude-mythos-5-2"));
        assert!(!is_anthropic_covered_model("claude-haiku-5-5"));
        assert!(!is_anthropic_covered_model("claude-sonnet-5-6"));
        assert!(!is_anthropic_covered_model("claude-opus-5-6"));
    }
}
