mod agreement;
mod live;
mod sanitize;
mod typing;

use sanitize::sanitize_transcript_text;

// Starts or stops live dictation from any app. Change this to use another shortcut.
const HOTKEY: &str = "Alt+Space";

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

// Set once in setup(). None means HOTKEY is registered. Some holds the notice the UI shows.
struct HotkeyStatus(Option<String>);

#[tauri::command]
fn hotkey_error(status: State<HotkeyStatus>) -> Option<String> {
    status.0.clone()
}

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
    // Sanitized for display, typing, and LocalAgreement-2.
    text: String,
    // Exactly what cactus.exe returned, trimmed. Shown in the raw view.
    runner_text: String,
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

pub(crate) enum WhistleError {
    Cancelled,
    Failed(String),
}

fn read_pipe(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut reader) = pipe {
            let _ = reader.read_to_end(&mut buf);
        }
        buf
    })
}

/// Runs cactus.exe with whistle.cact on one audio file and parses its JSON stdout.
/// Shared by the fixture, file, and live commands. Blocking: call from a worker thread.
pub(crate) fn run_whistle_cancellable(
    audio: &Path,
    language: Option<&str>,
    threads: Option<u32>,
    allow_commas: bool,
    active_child: Option<&Mutex<Option<Child>>>,
    cancel: Option<&AtomicBool>,
) -> Result<TranscriptResult, WhistleError> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Err(WhistleError::Cancelled);
    }
    if let Some(lang) = language {
        if !WHISTLE_LANGUAGES.contains(&lang) {
            return Err(WhistleError::Failed(format!(
                "Unsupported language code: {lang}."
            )));
        }
    }

    let vendor = Path::new(VENDOR_DIR);
    let mut cmd = Command::new(vendor.join("cactus.exe"));
    cmd.arg("--model")
        .arg(vendor.join("whistle.cact"))
        .arg("--audio")
        .arg(audio)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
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

    let mut child = cmd
        .spawn()
        .map_err(|e| WhistleError::Failed(format!("failed to start cactus.exe: {e}")))?;
    let stdout_handle = read_pipe(child.stdout.take());
    let stderr_handle = read_pipe(child.stderr.take());

    let status = if let Some(slot_mutex) = active_child {
        {
            let mut slot = slot_mutex
                .lock()
                .map_err(|_| WhistleError::Failed("active child lock poisoned".to_string()))?;
            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(WhistleError::Cancelled);
            }
            *slot = Some(child);
        }

        loop {
            let outcome = {
                let mut slot = slot_mutex
                    .lock()
                    .map_err(|_| WhistleError::Failed("active child lock poisoned".to_string()))?;
                match slot.as_mut() {
                    Some(c) => match c.try_wait() {
                        Ok(Some(st)) => {
                            *slot = None;
                            Some(Ok(st))
                        }
                        Ok(None) => {
                            if cancel.is_some_and(|c_flag| c_flag.load(Ordering::SeqCst)) {
                                let _ = c.kill();
                                let _ = c.wait();
                                *slot = None;
                                Some(Err(WhistleError::Cancelled))
                            } else {
                                None
                            }
                        }
                        Err(e) => {
                            *slot = None;
                            Some(Err(WhistleError::Failed(format!(
                                "failed waiting for cactus.exe: {e}"
                            ))))
                        }
                    },
                    None => Some(Err(WhistleError::Cancelled)),
                }
            };
            match outcome {
                Some(Ok(st)) => break st,
                Some(Err(err)) => {
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(err);
                }
                None => thread::sleep(Duration::from_millis(10)),
            }
        }
    } else {
        child
            .wait()
            .map_err(|e| WhistleError::Failed(format!("failed waiting for cactus.exe: {e}")))?
    };

    let stdout_bytes = stdout_handle.join().unwrap_or_default();
    let stderr_bytes = stderr_handle.join().unwrap_or_default();

    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Err(WhistleError::Cancelled);
    }

    let raw = String::from_utf8_lossy(&stdout_bytes).trim().to_string();
    let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

    if !status.success() {
        return Err(WhistleError::Failed(format!(
            "cactus.exe exited with {status}\n{stderr}"
        )));
    }

    let parsed: RunnerOutput = serde_json::from_str(&raw).map_err(|e| {
        WhistleError::Failed(format!("could not parse cactus.exe output: {e}\n{raw}"))
    })?;

    Ok(TranscriptResult {
        text: sanitize_transcript_text(parsed.text.trim(), allow_commas),
        runner_text: parsed.text.trim().to_string(),
        language: parsed.language,
        ttft_ms: parsed.ttft_ms,
        decode_tps: parsed.decode_tps,
        raw,
        stderr,
    })
}

/// Runs cactus.exe with whistle.cact on one audio file and parses its JSON stdout.
/// Shared by the fixture and file commands. Blocking: call from spawn_blocking.
fn run_whistle(
    audio: &Path,
    language: Option<&str>,
    threads: Option<u32>,
    allow_commas: bool,
) -> Result<TranscriptResult, String> {
    match run_whistle_cancellable(audio, language, threads, allow_commas, None, None) {
        Ok(res) => Ok(res),
        Err(WhistleError::Cancelled) => Err("cactus.exe run was cancelled.".to_string()),
        Err(WhistleError::Failed(msg)) => Err(msg),
    }
}

/// Runs the Cactus native runner on the fixture clip.
/// ponytail: no timeout yet. Add one if the runner can hang on bad input.
#[tauri::command]
async fn transcribe_fixture(app: AppHandle) -> Result<TranscriptResult, String> {
    let allow_commas = live::commas_enabled(&app);
    tauri::async_runtime::spawn_blocking(move || {
        run_whistle(Path::new(FIXTURE_WAV), None, None, allow_commas)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Validates a user-picked WAV file, then transcribes it with Whistle.
#[tauri::command]
async fn transcribe_audio_file(
    app: AppHandle,
    path: String,
    language: Option<String>,
) -> Result<TranscriptResult, String> {
    let allow_commas = live::commas_enabled(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let audio = PathBuf::from(&path);
        let fmt = read_wav_format(&audio)?;
        validate_whistle_wav(&fmt)?;
        run_whistle(&audio, language.as_deref(), None, allow_commas)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(live::LiveState::new())
        .setup(|app| {
            // Registration fails if another app already owns HOTKEY. Keep the app running and show a notice.
            let hotkey_error = app
                .global_shortcut()
                .on_shortcut(HOTKEY, |handle, _shortcut, event| {
                    // Act on the key press only, not the release.
                    if matches!(event.state, tauri_plugin_global_shortcut::ShortcutState::Pressed) {
                        live::toggle_from_hotkey(handle.clone());
                    }
                })
                .err()
                .map(|e| {
                    format!("Alt+Space is not available: {e}. Another app may be using it. Use the Start button instead.")
                });
            app.manage(HotkeyStatus(hotkey_error));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            transcribe_fixture,
            transcribe_audio_file,
            hotkey_error,
            live::live_start,
            live::live_stop,
            live::live_is_running,
            live::live_debug_config,
            live::live_set_debug_audio,
            live::live_debug_files,
            live::live_inject_config,
            live::live_set_inject,
            live::live_commas_config,
            live::live_set_commas
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app, event| {
        // Release the shortcut on exit so no registration outlives the app.
        if let tauri::RunEvent::Exit = event {
            let _ = app.global_shortcut().unregister_all();
        }
    });
}
