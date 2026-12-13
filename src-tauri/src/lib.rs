mod agreement;
pub mod cactus_ffi;
mod live;
mod sanitize;
mod typing;
pub mod worker_client;
pub mod worker_protocol;
mod worker_server;

use sanitize::{apply_personal_terms, sanitize_transcript_text};

// Starts or stops live dictation from any app. Change this and HOTKEY_VK together.
const HOTKEY: &str = "F8";
// Virtual-key code of HOTKEY, so the stop-on-input watch ignores the hotkey press itself.
// 0x77 = VK_F8.
pub(crate) const HOTKEY_VK: u16 = 0x77;

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_global_shortcut::GlobalShortcutExt;

use cactus_ffi::WordTimestamp;
use worker_client::WorkerClient;

// Set once in setup(). None means HOTKEY is registered. Some holds the notice the UI shows.
struct HotkeyStatus(Option<String>);

#[tauri::command]
fn hotkey_error(status: State<HotkeyStatus>) -> Option<String> {
    status.0.clone()
}

// Brings the main window back from the tray or from the hidden start.
fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

// Hides the window without stopping anything. The tray icon brings it back.
#[tauri::command]
fn hide_main_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

// Tray icon: the only way in and out of a window that is hidden. Left click shows the window.
fn setup_tray(app: &AppHandle) -> Result<(), String> {
    let menu_err = |e: tauri::Error| e.to_string();
    let toggle = MenuItem::with_id(
        app,
        "toggle",
        format!("Start / stop dictation ({HOTKEY})"),
        true,
        None::<&str>,
    )
    .map_err(menu_err)?;
    let show = MenuItem::with_id(app, "show", "Show window", true, None::<&str>).map_err(menu_err)?;
    let hide = MenuItem::with_id(app, "hide", "Hide window", true, None::<&str>).map_err(menu_err)?;
    let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>).map_err(menu_err)?;
    let menu = Menu::with_items(app, &[&toggle, &show, &hide, &quit]).map_err(menu_err)?;

    // Without an icon the tray entry is invisible on Windows, so treat this as a failure.
    let icon = app
        .default_window_icon()
        .cloned()
        .ok_or("the app window icon is missing")?;

    let tray = TrayIconBuilder::with_id("whistle")
        .icon(icon)
        .tooltip(format!("Whistle Dictation. {HOTKEY} to dictate."))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "toggle" => live::toggle_from_hotkey(app.clone()),
            "show" => show_main_window(app),
            "hide" => hide_main_window(app.clone()),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|e| e.to_string())?;
    // The icon is removed when its last handle is dropped, so keep it in app state.
    app.manage(tray);
    Ok(())
}

// Dev-only fallbacks; release builds resolve bundled resources via resource_dir().
const VENDOR_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/vendor/cactus");
const FIXTURE_WAV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/test_16k_mono.wav");

fn resolve_vendor_dir_from(resource_dir: Option<&Path>, exe_dir: Option<&Path>, dev_dir: &Path) -> PathBuf {
    let candidates = [
        resource_dir.map(|d| d.join("vendor").join("cactus")),
        exe_dir.map(|d| d.join("vendor").join("cactus")),
        exe_dir.map(|d| d.join("resources").join("vendor").join("cactus")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.join("libcactus.dll").is_file() && candidate.join("whistle.cact").is_file() {
            return candidate;
        }
    }
    dev_dir.to_path_buf()
}

fn resolve_fixture_wav_from(resource_dir: Option<&Path>, exe_dir: Option<&Path>, dev_file: &Path) -> PathBuf {
    let candidates = [
        resource_dir.map(|d| d.join("fixtures").join("test_16k_mono.wav")),
        exe_dir.map(|d| d.join("fixtures").join("test_16k_mono.wav")),
        exe_dir.map(|d| d.join("resources").join("fixtures").join("test_16k_mono.wav")),
    ];
    for candidate in candidates.into_iter().flatten() {
        if candidate.is_file() {
            return candidate;
        }
    }
    dev_file.to_path_buf()
}

pub(crate) fn resolve_vendor_dir(app: &AppHandle) -> PathBuf {
    let res = app.path().resource_dir().ok();
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_vendor_dir_from(res.as_deref(), exe.as_deref(), Path::new(VENDOR_DIR))
}

fn resolve_fixture_wav(app: &AppHandle) -> PathBuf {
    let res = app.path().resource_dir().ok();
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_fixture_wav_from(res.as_deref(), exe.as_deref(), Path::new(FIXTURE_WAV))
}

// Whistle's native target sample format (16 kHz mono f32). Other PCM/float WAVs (and non-WAV files if ffmpeg is on PATH) are decoded/resampled in memory.
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const REQUIRED_RATE: u32 = 16_000;

// Languages supported by Whistle. "auto" is handled by the UI by omitting the language option.
const WHISTLE_LANGUAGES: [&str; 7] = ["en", "de", "fr", "es", "it", "nl", "pl"];

pub(crate) fn validate_language(language: Option<&str>) -> Result<(), String> {
    if let Some(lang) = language {
        if !WHISTLE_LANGUAGES.contains(&lang) {
            return Err(format!("Unsupported language code: {lang}."));
        }
    }
    Ok(())
}

/// What the UI receives: the parsed fields plus the raw streams for debugging.
#[derive(Serialize)]
pub(crate) struct TranscriptResult {
    // Sanitized for display, typing, and LocalAgreement-2.
    pub(crate) text: String,
    // Exactly what Whistle returned, trimmed. Shown in the raw view.
    pub(crate) runner_text: String,
    pub(crate) language: String,
    pub(crate) ttft_ms: f64,
    pub(crate) decode_tps: f64,
    pub(crate) raw: String,
    pub(crate) stderr: String,
    // Per-word probabilities from the model, in 0..1. Empty unless word timestamps are requested.
    pub(crate) words: Vec<WordTimestamp>,
}

struct WavInfo {
    tag: u16,
    channels: u16,
    rate: u32,
    bits: u16,
    data_offset: u64,
    data_size: u64,
}

/// Reads the fmt and data chunks of a RIFF/WAVE file without loading the audio payload.
fn read_wav_info(path: &Path) -> Result<WavInfo, String> {
    let mut f = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    let file_len = f.metadata().map(|m| m.len()).unwrap_or(0);

    let mut riff = [0u8; 12];
    f.read_exact(&mut riff)
        .map_err(|_| "Not a WAV file: it is shorter than a RIFF header.".to_string())?;
    if &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return Err("Not a WAV file: missing RIFF/WAVE header.".to_string());
    }

    let mut fmt_fields: Option<(u16, u16, u32, u16)> = None;
    let mut data_chunk: Option<(u64, u64)> = None;

    loop {
        let mut head = [0u8; 8];
        if f.read_exact(&mut head).is_err() {
            break;
        }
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
            fmt_fields = Some((
                tag,
                u16::from_le_bytes([fmt[2], fmt[3]]),
                u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]),
                u16::from_le_bytes([fmt[14], fmt[15]]),
            ));
            if size & 1 == 1 {
                let _ = f.seek(SeekFrom::Current(1));
            }
        } else if &head[0..4] == b"data" {
            let pos = f
                .stream_position()
                .map_err(|e| format!("Malformed WAV file: {e}"))?;
            let actual_size = if file_len >= pos {
                size.min(file_len - pos)
            } else {
                size
            };
            data_chunk = Some((pos, actual_size));
            if fmt_fields.is_some() {
                break;
            }
            if f.seek(SeekFrom::Current((size + (size & 1)) as i64)).is_err() {
                break;
            }
        } else {
            // RIFF chunks are word-aligned: an odd size is followed by one pad byte.
            if f.seek(SeekFrom::Current((size + (size & 1)) as i64)).is_err() {
                break;
            }
        }

        if fmt_fields.is_some() && data_chunk.is_some() {
            break;
        }
    }

    let (tag, channels, rate, bits) =
        fmt_fields.ok_or_else(|| "Malformed WAV file: no fmt chunk found.".to_string())?;
    let (data_offset, data_size) =
        data_chunk.ok_or_else(|| "Malformed WAV file: no data chunk found.".to_string())?;

    Ok(WavInfo {
        tag,
        channels,
        rate,
        bits,
        data_offset,
        data_size,
    })
}

pub(crate) fn audio_duration_seconds(path: &Path, use_ffprobe: bool) -> f32 {
    let is_wav = path
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("wav"));
    if is_wav {
        if let Ok(info) = read_wav_info(path) {
            if info.rate > 0 && info.channels > 0 && info.bits > 0 {
                let bytes_per_sec =
                    info.rate as f64 * info.channels as f64 * (info.bits as f64 / 8.0);
                if bytes_per_sec > 0.0 {
                    return (info.data_size as f64 / bytes_per_sec) as f32;
                }
            }
        }
        return std::fs::metadata(path).map_or(0, |m| m.len().saturating_sub(44)) as f32 / 32000.0;
    }

    if use_ffprobe {
        let mut cmd = Command::new("ffprobe");
        cmd.args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                if let Ok(sec) = String::from_utf8_lossy(&out.stdout).trim().parse::<f32>() {
                    if sec.is_finite() && sec >= 0.0 {
                        return sec;
                    }
                }
            }
        }
    }

    0.0
}

pub(crate) fn f32_to_i16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

const WAV_DECODE_CHUNK_FRAMES: usize = 4_096;

fn decode_wav_to_mono_f32(path: &Path, info: &WavInfo) -> Result<Vec<f32>, String> {
    if info.channels == 0 || info.rate == 0 {
        return Err(format!(
            "Unsupported WAV format: {} Hz, {} ch.",
            info.rate, info.channels
        ));
    }
    let supported = matches!(
        (info.tag, info.bits),
        (WAVE_FORMAT_PCM, 8 | 16 | 24 | 32) | (WAVE_FORMAT_IEEE_FLOAT, 32 | 64)
    );
    if !supported {
        return Err(format!(
            "Unsupported WAV format: detected {} Hz, {} ch, {}-bit, format tag 0x{:04X}. Whistle requires 16000 Hz, mono, 16-bit PCM WAV (or standard PCM/float WAV).",
            info.rate, info.channels, info.bits, info.tag
        ));
    }

    let bytes_per_sample = (info.bits / 8) as usize;
    let ch = info.channels as usize;
    let frame_bytes = bytes_per_sample * ch;
    let total_frames = (info.data_size as usize) / frame_bytes.max(1);
    let total_aligned_bytes = total_frames * frame_bytes;

    let mut f = File::open(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    f.seek(SeekFrom::Start(info.data_offset))
        .map_err(|e| format!("Cannot read WAV data: {e}"))?;

    let mut mono = Vec::with_capacity(total_frames);
    let chunk_cap = (WAV_DECODE_CHUNK_FRAMES * frame_bytes).min(total_aligned_bytes.max(frame_bytes));
    let mut chunk_buf = vec![0u8; chunk_cap];
    let mut remaining = total_aligned_bytes;

    while remaining > 0 {
        let to_read = remaining.min(chunk_buf.len());
        f.read_exact(&mut chunk_buf[..to_read])
            .map_err(|e| format!("Truncated WAV data: {e}"))?;
        remaining -= to_read;

        for frame in chunk_buf[..to_read].chunks_exact(frame_bytes) {
            let mut sum = 0.0f32;
            for c in 0..ch {
                let s = &frame[c * bytes_per_sample..(c + 1) * bytes_per_sample];
                sum += match (info.tag, info.bits) {
                    (WAVE_FORMAT_PCM, 8) => (s[0] as f32 - 128.0) / 128.0,
                    (WAVE_FORMAT_PCM, 16) => i16::from_le_bytes([s[0], s[1]]) as f32 / 32_768.0,
                    (WAVE_FORMAT_PCM, 24) => {
                        let v = ((s[0] as i32) | ((s[1] as i32) << 8) | ((s[2] as i32) << 16))
                            << 8
                            >> 8;
                        v as f32 / 8_388_608.0
                    }
                    (WAVE_FORMAT_PCM, 32) => {
                        i32::from_le_bytes([s[0], s[1], s[2], s[3]]) as f32 / 2_147_483_648.0
                    }
                    (WAVE_FORMAT_IEEE_FLOAT, 32) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                    (WAVE_FORMAT_IEEE_FLOAT, 64) => f64::from_le_bytes([
                        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
                    ]) as f32,
                    _ => 0.0,
                };
            }
            mono.push(sum / ch as f32);
        }
    }

    Ok(mono)
}

fn resample_to_16k_f32(mono: &[f32], in_rate: u32) -> Result<Vec<f32>, String> {
    if mono.is_empty() {
        return Ok(Vec::new());
    }
    if in_rate == REQUIRED_RATE {
        return Ok(mono.to_vec());
    }
    use rubato::{FftFixedIn, Resampler};
    let mut resampler = FftFixedIn::<f32>::new(in_rate as usize, REQUIRED_RATE as usize, 1024, 2, 1)
        .map_err(|e| format!("Cannot create resampler for {in_rate} Hz: {e}"))?;
    let delay = resampler.output_delay();
    let expected_len =
        ((mono.len() as f64) * (REQUIRED_RATE as f64) / (in_rate as f64)).round() as usize;
    let mut out16 = Vec::with_capacity(expected_len + delay + 1024);
    let mut pos = 0usize;
    let mut tail_rounds = 0usize;
    while pos < mono.len() || (out16.len() < expected_len + delay && tail_rounds < 16) {
        if pos >= mono.len() {
            tail_rounds += 1;
        }
        let need = resampler.input_frames_next();
        let end = (pos + need).min(mono.len());
        let mut chunk = Vec::with_capacity(need);
        if pos < mono.len() {
            chunk.extend_from_slice(&mono[pos..end]);
        }
        chunk.resize(need, 0.0);
        pos = end;
        let out = resampler
            .process(&[chunk], None)
            .map_err(|e| format!("Resampler failed: {e}"))?;
        out16.extend_from_slice(&out[0]);
    }
    let start = delay.min(out16.len());
    let stop = (start + expected_len).min(out16.len());
    Ok(out16[start..stop].to_vec())
}

pub fn load_wav_to_16k_mono_f32(path: &Path) -> Result<Vec<f32>, String> {
    let info = read_wav_info(path)?;
    let mono = decode_wav_to_mono_f32(path, &info)?;
    resample_to_16k_f32(&mono, info.rate)
}

#[allow(dead_code)]
fn resample_to_16k_i16(mono: &[f32], in_rate: u32) -> Result<Vec<i16>, String> {
    let resampled = resample_to_16k_f32(mono, in_rate)?;
    Ok(resampled.iter().map(|&s| f32_to_i16(s)).collect())
}

/// Decodes an audio file directly into 16 kHz mono `f32` PCM in memory (zero temp WAV files).
/// WAV files are decoded and resampled natively; other formats stream `f32le` via `ffmpeg`.
fn load_audio_16k_mono_f32(audio: &Path) -> Result<Vec<f32>, String> {
    let is_wav = audio
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("wav"));

    if is_wav {
        return load_wav_to_16k_mono_f32(audio);
    }

    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-i"])
        .arg(audio)
        .args(["-ar", "16000", "-ac", "1", "-f", "f32le", "pipe:1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => {
            let samples: Vec<f32> = out
                .stdout
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            Ok(samples)
        }
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(format!("ffmpeg failed to convert {}: {stderr}", audio.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let ext = audio
                .extension()
                .map(|x| format!(".{}", x.to_string_lossy()))
                .unwrap_or_else(|| "this format".to_string());
            Err(format!(
                "Unsupported audio format ({ext}). Whistle supports WAV natively; install ffmpeg on PATH to transcribe other formats."
            ))
        }
        Err(e) => Err(format!("Failed to run ffmpeg: {e}")),
    }
}

#[derive(Debug)]
pub enum WhistleError {
    Cancelled,
    Failed(String),
}

/// Transcribes 16 kHz mono `f32` PCM samples via the persistent `--worker` subprocess.
/// Shared by fixture, file, and live commands. Blocking: call from a worker thread.
/// `terms` holds the names and terms from Settings. They go to the model as keywords (one per line),
/// then fix the spelling of the returned text.
pub(crate) fn transcribe_pcm_cancellable(
    worker: &WorkerClient,
    pcm: &[f32],
    language: Option<&str>,
    terms: &[String],
    threads: Option<u32>,
    allow_commas: bool,
    word_timestamps: bool,
    cancel: Option<&AtomicBool>,
) -> Result<TranscriptResult, WhistleError> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Err(WhistleError::Cancelled);
    }
    validate_language(language).map_err(WhistleError::Failed)?;

    let keywords = if terms.is_empty() {
        None
    } else {
        Some(terms.join("\n"))
    };
    let (parsed, stderr) = worker.transcribe_cancellable(
        pcm,
        language,
        keywords.as_deref(),
        threads,
        word_timestamps,
        cancel,
    )?;

    Ok(TranscriptResult {
        text: apply_personal_terms(
            &sanitize_transcript_text(parsed.text.trim(), allow_commas),
            terms,
            allow_commas,
        ),
        runner_text: parsed.text.trim().to_string(),
        language: parsed.language,
        ttft_ms: parsed.ttft_ms,
        decode_tps: parsed.decode_tps,
        raw: parsed.raw_json,
        stderr,
        words: parsed.words,
    })
}

struct FileJobGuard<'a>(&'a live::LiveState);

impl Drop for FileJobGuard<'_> {
    fn drop(&mut self) {
        self.0.end_file_job();
    }
}

/// Immediately cancels an active file or fixture transcription via the persistent worker.
#[tauri::command]
fn cancel_file_transcription(app: AppHandle) {
    let state = app.state::<live::LiveState>();
    state.file_cancel.store(true, Ordering::SeqCst);
    if state.file_busy.load(Ordering::SeqCst) {
        app.state::<Arc<WorkerClient>>().cancel_active();
    }
}

/// Runs the persistent Whistle worker on the fixture clip.
#[tauri::command]
async fn transcribe_fixture(app: AppHandle) -> Result<TranscriptResult, String> {
    let allow_commas = live::commas_enabled(&app);
    let fixture_wav = resolve_fixture_wav(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<live::LiveState>();
        state.try_begin_file_job()?;
        let _guard = FileJobGuard(&state);
        let pcm = load_audio_16k_mono_f32(&fixture_wav)?;
        let terms = state.terms();
        let worker = app.state::<Arc<WorkerClient>>();
        match transcribe_pcm_cancellable(
            &worker,
            &pcm,
            None,
            &terms,
            None,
            allow_commas,
            false,
            Some(&state.file_cancel),
        ) {
            Ok(res) => Ok(res),
            Err(WhistleError::Cancelled) => Err("Transcription was cancelled.".to_string()),
            Err(WhistleError::Failed(msg)) => Err(msg),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Decodes a user-picked audio file to 16 kHz mono f32 PCM in memory, then transcribes it with the persistent worker.
#[tauri::command]
async fn transcribe_audio_file(
    app: AppHandle,
    path: String,
    language: Option<String>,
) -> Result<TranscriptResult, String> {
    let allow_commas = live::commas_enabled(&app);
    tauri::async_runtime::spawn_blocking(move || {
        validate_language(language.as_deref())?;
        let state = app.state::<live::LiveState>();
        state.try_begin_file_job()?;
        let _guard = FileJobGuard(&state);
        let audio = PathBuf::from(&path);
        let pcm = load_audio_16k_mono_f32(&audio)?;
        if state.file_cancel.load(Ordering::SeqCst) {
            return Err("Transcription was cancelled.".to_string());
        }
        let terms = state.terms();
        let worker = app.state::<Arc<WorkerClient>>();
        match transcribe_pcm_cancellable(
            &worker,
            &pcm,
            language.as_deref(),
            &terms,
            None,
            allow_commas,
            true, // Word probabilities so the Debug audio view can show confidence.
            Some(&state.file_cancel),
        ) {
            Ok(res) => Ok(res),
            Err(WhistleError::Cancelled) => Err("Transcription was cancelled.".to_string()),
            Err(WhistleError::Failed(msg)) => Err(msg),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn run_worker() -> i32 {
    worker_server::run_worker_stdio()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .manage(live::LiveState::new())
        .setup(|app| {
            // Initialize and pre-warm the persistent --worker subprocess asynchronously on startup.
            let vendor_dir = resolve_vendor_dir(app.handle());
            let worker_exe = std::env::current_exe().unwrap_or_default();
            let worker = Arc::new(WorkerClient::new(
                worker_exe,
                vendor_dir.join("libcactus.dll"),
                vendor_dir.join("whistle.cact"),
                live::LIVE_THREADS,
            ));
            let prewarm_worker = worker.clone();
            thread::spawn(move || {
                if let Err(e) = prewarm_worker.prewarm() {
                    eprintln!("[whistle-worker] startup prewarm skipped/failed: {e}");
                }
            });
            app.manage(worker);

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
                    format!("{HOTKEY} is not available: {e}. Another app may be using it. Use the Start button instead.")
                });
            let hotkey_ok = hotkey_error.is_none();
            app.manage(HotkeyStatus(hotkey_error));

            // Without a tray icon there is no way back into the app, so show the window instead.
            if let Err(e) = setup_tray(app.handle()) {
                eprintln!("[whistle] tray icon failed: {e}");
                show_main_window(app.handle());
            } else if !hotkey_ok {
                // Show the window when the hotkey failed, so its notice can be read.
                show_main_window(app.handle());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            transcribe_fixture,
            transcribe_audio_file,
            cancel_file_transcription,
            hotkey_error,
            hide_main_window,
            live::live_start,
            live::live_stop,
            live::live_cancel,
            live::live_is_running,
            live::live_status,
            live::live_debug_config,
            live::live_set_debug_audio,
            live::live_debug_files,
            live::live_clear_debug_audio,
            live::live_inject_config,
            live::live_set_inject,
            live::live_commas_config,
            live::live_set_commas,
            live::live_language_config,
            live::live_set_language,
            live::live_terms_config,
            live::live_set_terms
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app, event| {
        // Release the shortcut and shut down the persistent worker cleanly on exit.
        if let tauri::RunEvent::Exit = event {
            let _ = app.global_shortcut().unregister_all();
            app.state::<Arc<WorkerClient>>().shutdown();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resource_resolver_prefers_existing_resource_dir_over_dev_fallback() {
        let base = std::env::temp_dir().join(format!("whistle_res_test_{}", std::process::id()));
        let res_vendor = base.join("vendor").join("cactus");
        let res_fixture = base.join("fixtures");
        std::fs::create_dir_all(&res_vendor).unwrap();
        std::fs::create_dir_all(&res_fixture).unwrap();
        std::fs::write(res_vendor.join("libcactus.dll"), b"").unwrap();
        std::fs::write(res_vendor.join("whistle.cact"), b"").unwrap();
        std::fs::write(res_fixture.join("test_16k_mono.wav"), b"").unwrap();

        let dev_vendor = Path::new("C:/nonexistent/dev/vendor/cactus");
        let dev_fixture = Path::new("C:/nonexistent/dev/fixtures/test_16k_mono.wav");

        assert_eq!(
            resolve_vendor_dir_from(Some(&base), None, dev_vendor),
            res_vendor
        );
        assert_eq!(
            resolve_fixture_wav_from(Some(&base), None, dev_fixture),
            res_fixture.join("test_16k_mono.wav")
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn f32_to_i16_rounds_and_clamps_consistently() {
        assert_eq!(f32_to_i16(0.0), 0);
        assert_eq!(f32_to_i16(1.5), 32767);
        assert_eq!(f32_to_i16(-1.5), -32767);
        // 0.999985 * 32767.0 = 32766.508 -> rounds to 32767 instead of truncating to 32766
        assert_eq!(f32_to_i16(0.999_985), 32767);
    }

    #[test]
    fn decode_wav_to_mono_f32_streams_multiple_chunks() {
        let wav_path = std::env::temp_dir().join(format!(
            "whistle_chunk_decode_test_{}.wav",
            std::process::id()
        ));
        let samples: Vec<i16> = (0..(WAV_DECODE_CHUNK_FRAMES * 2 + 17))
            .map(|i| if i % 2 == 0 { 16384 } else { -16384 })
            .collect();
        live::write_wav16(&wav_path, &samples).unwrap();

        let info = read_wav_info(&wav_path).unwrap();
        let decoded = decode_wav_to_mono_f32(&wav_path, &info).unwrap();
        assert_eq!(decoded.len(), samples.len());
        assert!((decoded[0] - 0.5).abs() < 1e-4);
        assert!((decoded[1] + 0.5).abs() < 1e-4);
        assert!((decoded[decoded.len() - 1] - 0.5).abs() < 1e-4);

        let _ = std::fs::remove_file(&wav_path);
    }

    #[test]
    fn load_audio_16k_mono_f32_resamples_stereo_48k_float_wav_in_memory() {
        let wav_path = std::env::temp_dir().join(format!(
            "whistle_48k_stereo_float_test_{}.wav",
            std::process::id()
        ));
        let in_rate: u32 = 48_000;
        let channels: u16 = 2;
        let frames: usize = 4_800; // 0.1 s -> expects ~1600 samples at 16 kHz
        let data_len = (frames * usize::from(channels) * 4) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&WAVE_FORMAT_IEEE_FLOAT.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&in_rate.to_le_bytes());
        bytes.extend_from_slice(&(in_rate * u32::from(channels) * 4).to_le_bytes());
        bytes.extend_from_slice(&(channels * 4).to_le_bytes());
        bytes.extend_from_slice(&32u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for i in 0..frames {
            let s = (i as f32 * 0.05).sin() * 0.5;
            bytes.extend_from_slice(&s.to_le_bytes());
            bytes.extend_from_slice(&s.to_le_bytes());
        }
        std::fs::write(&wav_path, bytes).unwrap();

        let pcm = load_audio_16k_mono_f32(&wav_path).expect("in-memory decode + resample");
        let _ = std::fs::remove_file(&wav_path);

        assert_eq!(pcm.len(), 1_600);
        assert!(pcm.iter().all(|s| s.is_finite()));
    }
}
