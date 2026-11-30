use std::path::Path;
use std::process::Command;

use serde::{Deserialize, Serialize};

// Resolved at compile time from the crate root.
// ponytail: dev-only paths. Release bundles do not ship vendor/ or fixtures/ yet.
const VENDOR_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/cactus");
const FIXTURE_WAV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/test_16k_mono.wav");

/// The single JSON line cactus.exe prints on stdout.
#[derive(Deserialize)]
struct RunnerOutput {
    #[serde(default)]
    text: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    ttft_ms: f64,
    #[serde(default)]
    decode_tps: f64,
}

/// What the UI receives: the parsed fields plus the raw streams for debugging.
#[derive(Serialize)]
struct Transcript {
    text: String,
    language: String,
    ttft_ms: f64,
    decode_tps: f64,
    raw: String,
    stderr: String,
}

/// Runs the Cactus native runner on the fixture clip and parses its JSON output.
/// ponytail: no timeout yet. Add one if the runner can hang on bad input.
#[tauri::command]
async fn transcribe_fixture() -> Result<Transcript, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let vendor = Path::new(VENDOR_DIR);
        let out = Command::new(vendor.join("cactus.exe"))
            .arg("--model")
            .arg(vendor.join("whistle.cact"))
            .arg("--audio")
            .arg(FIXTURE_WAV)
            .output()
            .map_err(|e| format!("failed to start cactus.exe: {e}"))?;

        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

        if !out.status.success() {
            return Err(format!("cactus.exe exited with {}\n{stderr}", out.status));
        }

        let parsed: RunnerOutput = serde_json::from_str(&raw)
            .map_err(|e| format!("could not parse cactus.exe output: {e}\n{raw}"))?;

        Ok(Transcript {
            text: parsed.text.trim().to_string(),
            language: parsed.language,
            ttft_ms: parsed.ttft_ms,
            decode_tps: parsed.decode_tps,
            raw,
            stderr,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![transcribe_fixture])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
