//! Isolated `filbert-ai-worker` helper binary.
//!
//! Spawned on-demand by `filbert-daemon` ONLY when an enabled automation uses
//! `ConditionTarget::AiSmartMatch` and the file's SHA-256 misses the local cache.
//! Reads a capped JSON request on stdin, classifies via local Ollama (or opt-in scrubbed cloud),
//! and prints a single JSON verdict line on stdout.

use filbert_ai_worker::smart_match::classify_smart_match;
use filbert_core::fingerprint::{SmartMatchRequest, SmartMatchResponse};
use filbert_core::AiSettings;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Read, Write};

const MAX_STDIN_BYTES: u64 = 512 * 1024;

#[derive(Deserialize)]
struct WorkerInput {
    request: SmartMatchRequest,
    settings: AiSettings,
}

#[derive(Serialize)]
struct WorkerOutput {
    ok: bool,
    response: Option<SmartMatchResponse>,
    error: Option<String>,
}

fn main() {
    let mut raw = Vec::new();
    let read_res = io::stdin()
        .take(MAX_STDIN_BYTES + 1)
        .read_to_end(&mut raw);

    let out = match read_res {
        Err(e) => WorkerOutput {
            ok: false,
            response: None,
            error: Some(format!("Failed reading worker stdin: {e}")),
        },
        Ok(_) if raw.len() as u64 > MAX_STDIN_BYTES => WorkerOutput {
            ok: false,
            response: None,
            error: Some("AI worker input exceeded 512 KiB safety limit.".into()),
        },
        Ok(_) => match serde_json::from_slice::<WorkerInput>(&raw) {
            Ok(input) => match classify_smart_match(&input.request, &input.settings, &HashMap::new())
            {
                Ok(resp) => WorkerOutput {
                    ok: true,
                    response: Some(resp),
                    error: None,
                },
                Err(err) => WorkerOutput {
                    ok: false,
                    response: None,
                    error: Some(err),
                },
            },
            Err(e) => WorkerOutput {
                ok: false,
                response: None,
                error: Some(format!("Invalid worker input JSON: {e}")),
            },
        },
    };

    if let Ok(encoded) = serde_json::to_string(&out) {
        let mut stdout = io::stdout().lock();
        let _ = writeln!(stdout, "{encoded}");
        let _ = stdout.flush();
    }
}
