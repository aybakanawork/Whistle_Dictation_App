mod agreement;
mod live;
mod typing;

// Starts or stops live dictation from any app. Change this to use another shortcut.
const HOTKEY: &str = "CommandOrControl+Shift+Space";

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

// Resolved at compile time from the crate root.
// ponytail: dev-only paths. Release bundles do not ship vendor/ or fixtures/ yet.
const VENDOR_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/cactus");
const FIXTURE_WAV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/test_16k_mono.wav");

// The only WAV format Whistle accepts here. Anything else is rejected before cactus.exe starts.
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const REQUIRED_RATE: u32 = 16_000;
const REQUIRED_CHANNELS: u16 = 1;
const REQUIRED_BITS: u16 = 16;

// Languages cactus.exe --audio-language accepts for Whistle. "auto" is handled by the UI by omitting the flag.
const WHISTLE_LANGUAGES: [&str; 7] = ["en", "de", "fr", "es", "it", "nl", "pl"];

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
struct TranscriptResult {
    text: String,
    language: String,
    ttft_ms: f64,
    decode_tps: f64,
    raw: String,
    stderr: String,
}

struct WavFormat {
    tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
}

/// Reads the fmt chunk of a RIFF/WAVE file. Only the header is read, not the audio.
fn read_wav_format(path: &Path) -> Result<WavFormat, String> {
    let mut f = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;

    let mut riff = [0u8; 12];
    f.read_exact(&mut riff)
        .map_err(|_| "Not a WAV file: it is shorter than a RIFF header.".to_string())?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err("Not a WAV file: missing RIFF/WAVE header.".to_string());
    }

    loop {
        let mut head = [0u8; 8];
        f.read_exact(&mut head)
            .map_err(|_| "Malformed WAV file: no fmt chunk found.".to_string())?;
        let size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;

        if &head[0..4] == b"fmt " {
            if !(16..=1024).contains(&size) {
                return Err(format!("Malformed WAV file: fmt chunk has size {size}."));
            }
            let mut fmt = vec![0u8; size as usize];
            f.read_exact(&mut fmt)
                .map_err(|_| "Malformed WAV file: truncated fmt chunk.".to_string())?;

            let mut tag = u16::from_le_bytes([fmt[0], fmt[1]]);
            // WAVE_FORMAT_EXTENSIBLE keeps the real format in the first two bytes of the SubFormat GUID.
            if tag == WAVE_FORMAT_EXTENSIBLE && size >= 26 {
                tag = u16::from_le_bytes([fmt[24], fmt[25]]);
            }
            return Ok(WavFormat {
                tag,
                channels: u16::from_le_bytes([fmt[2], fmt[3]]),
                rate: u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]),
                bits: u16::from_le_bytes([fmt[14], fmt[15]]),
            });
        }

        // RIFF chunks are word-aligned: an odd size is followed by one pad byte.
        f.seek(SeekFrom::Current((size + (size & 1)) as i64))
            .map_err(|e| format!("Malformed WAV file: {e}"))?;
    }
}

fn validate_whistle_wav(fmt: &WavFormat) -> Result<(), String> {
    if fmt.tag == WAVE_FORMAT_PCM
        && fmt.channels == REQUIRED_CHANNELS
        && fmt.rate == REQUIRED_RATE
        && fmt.bits == REQUIRED_BITS
    {
        return Ok(());
    }
    let tag_note = if fmt.tag == WAVE_FORMAT_PCM {
        String::new()
    } else {
        format!(", format tag 0x{:04X}", fmt.tag)
    };
    Err(format!(
        "Unsupported WAV format: detected {} Hz, {} ch, {}-bit{tag_note}. Whistle requires {REQUIRED_RATE} Hz, mono, {REQUIRED_BITS}-bit PCM WAV.",
        fmt.rate, fmt.channels, fmt.bits
    ))
}

/// Runs cactus.exe with whistle.cact on one audio file and parses its JSON stdout.
/// Shared by the fixture and file commands. Blocking: call from spawn_blocking.
fn run_whistle(
    audio: &Path,
    language: Option<&str>,
    threads: Option<u32>,
) -> Result<TranscriptResult, String> {
    if let Some(lang) = language {
        if !WHISTLE_LANGUAGES.contains(&lang) {
            return Err(format!("Unsupported language code: {lang}."));
        }
    }

    let vendor = Path::new(VENDOR_DIR);
    let mut cmd = Command::new(vendor.join("cactus.exe"));
    cmd.arg("--model").arg(vendor.join("whistle.cact")).arg("--audio").arg(audio);
    if let Some(lang) = language {
        cmd.arg("--audio-language").arg(lang);
    }
    if let Some(n) = threads {
        cmd.arg("--threads").arg(n.to_string());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW: stop a console window from flashing when the runner starts.
        cmd.creation_flags(0x0800_0000);
    }

    let out = cmd
        .output()
        .map_err(|e| format!("failed to start cactus.exe: {e}"))?;

    let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();

    if !out.status.success() {
        return Err(format!("cactus.exe exited with {}\n{stderr}", out.status));
    }

    let parsed: RunnerOutput = serde_json::from_str(&raw)
        .map_err(|e| format!("could not parse cactus.exe output: {e}\n{raw}"))?;

    Ok(TranscriptResult {
        text: parsed.text.trim().to_string(),
        language: parsed.language,
        ttft_ms: parsed.ttft_ms,
        decode_tps: parsed.decode_tps,
        raw,
        stderr,
    })
}

/// Runs the Cactus native runner on the fixture clip.
/// ponytail: no timeout yet. Add one if the runner can hang on bad input.
#[tauri::command]
async fn transcribe_fixture() -> Result<TranscriptResult, String> {
    tauri::async_runtime::spawn_blocking(|| run_whistle(Path::new(FIXTURE_WAV), None, None))
        .await
        .map_err(|e| e.to_string())?
}

/// Validates a user-picked WAV file, then transcribes it with Whistle.
#[tauri::command]
async fn transcribe_audio_file(
    path: String,
    language: Option<String>,
) -> Result<TranscriptResult, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let audio = PathBuf::from(&path);
        let fmt = read_wav_format(&audio)?;
        validate_whistle_wav(&fmt)?;
        run_whistle(&audio, language.as_deref(), None)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_shortcut(HOTKEY)
                .expect("HOTKEY is not a valid shortcut")
                .with_handler(|app, _shortcut, event| {
                    // Act on the key press only, not the release.
                    if matches!(event.state, tauri_plugin_global_shortcut::ShortcutState::Pressed) {
                        live::toggle_from_hotkey(app.clone());
                    }
                })
                .build(),
        )
        .manage(live::LiveState::new())
        .invoke_handler(tauri::generate_handler![
            transcribe_fixture,
            transcribe_audio_file,
            live::live_start,
            live::live_stop,
            live::live_debug_config,
            live::live_set_debug_audio,
            live::live_inject_config,
            live::live_set_inject
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
