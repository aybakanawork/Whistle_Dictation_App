//! Live microphone dictation.
//!
//! Capture (cpal) -> 16 kHz mono f32 (rubato) -> 30 ms VAD frames -> utterance buffer
//! -> one decoder thread that sends in-memory f32 PCM to the persistent `--worker` every 2 s
//! -> LocalAgreement-2 -> events for the UI.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use rubato::{FftFixedIn, Resampler};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::agreement::Agreement;
use crate::cactus_ffi::WordTimestamp;
use crate::typing::MODIFIER_KEYS;
use crate::HOTKEY_VK;
use crate::worker_client::WorkerClient;

const TARGET_RATE: u32 = 16_000;
const FRAME: usize = 480; // 30 ms at 16 kHz
// Lead-in audio kept before speech starts. It also carries over from the last flush.
const PREROLL: usize = 6_400; // 400 ms
// Ticks pause after this much silence, but the utterance stays open so it keeps its context.
const PAUSE_HANG: usize = 8_800; // 550 ms
// Continuous silence this long ends the utterance: final flush, then the agreement state resets.
const UTTERANCE_END: usize = 27_200; // 1.7 s
const TICK: Duration = Duration::from_secs(2);
// Debug recordings: when enabled, the final window of each utterance is saved as a 16 kHz WAV.
// The toggle is in the UI. Off by default.
const DEBUG_AUDIO_DEFAULT: bool = false;
// Type confirmed text into the focused app. The UI toggle changes this at runtime.
const INJECT_DEFAULT: bool = true;
// Keep commas in Whistle's text. Off keeps only "." and "?". The UI toggle changes this at runtime.
const ALLOW_COMMAS_DEFAULT: bool = false;
// Folder under the app data directory (e.g. %APPDATA%\com.whistle.dictation\debug_audio).
const DEBUG_DIR_NAME: &str = "debug_audio";
// Retention caps for saved debug WAVs so disk usage stays bounded.
const MAX_DEBUG_AUDIO_FILES: usize = 50;
const MAX_DEBUG_AUDIO_BYTES: u64 = 50 * 1024 * 1024; // 50 MB
// A pause this long inside an utterance ends the current decode window, so the next decode
// starts after the pause. The trailing silence becomes the lead-in of the next window.
const PAUSE_CUT: usize = 16_000; // 1.0 s
// Do not cut at a pause until the window holds this much audio. Short phrases stay in one decode.
const MIN_PAUSE_CUT: usize = 3 * TARGET_RATE as usize; // 3 s
// ponytail: hard cap so one decode stays bounded even with no pauses.
const MAX_WINDOW: usize = 15 * TARGET_RATE as usize;
// Silence after the last speech frame is dropped before a decode. A short tail stays, because
// the model hears the end of a word better with a little room around it.
const TRIM_RMS: f32 = 0.006;
const TRIM_KEEP_FRAMES: usize = 7; // ~210 ms
const RESAMPLE_CHUNK: usize = 1_024; // input frames per resampler call
const LEVEL_EVERY_FRAMES: u32 = 3; // about 11 level updates per second
// Worker runs with BELOW_NORMAL_PRIORITY_CLASS and 2 threads so WASAPI capture never starves.
pub(crate) const LIVE_THREADS: u32 = 2;
// Requested capture callback size in frames. Used only when the device's advertised range includes it.
const LIVE_BUFFER_FRAMES: u32 = 1_024;
// Recycled capture buffers. The audio callback reuses them instead of allocating every callback.
const POOL_BUFFERS: usize = 16;
const POOL_CAPACITY: usize = 8_192;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VadState {
    Silence,
    Speaking,
    Hangover,
}

enum Event {
    Audio(Vec<f32>),
    Xrun,
    Error(String),
    Stop,
}

#[derive(Serialize, Clone)]
struct XrunEvent {
    total: u32,
}

struct Job {
    tick: u64,
    utterance: u64,
    samples: Vec<f32>,
    final_flush: bool,
    queued_ticks: u32,
    rms_level: f32,
    vad_state: VadState,
    xruns: u32,
    speech_end_ms: u64,
}

#[derive(Serialize, Clone)]
pub struct LiveInfo {
    device: String,
    input_rate: u32,
    channels: u16,
    sample_format: String,
    sample_rate: u32,
    buffer: String,
}

#[derive(Serialize, Clone)]
struct LevelEvent {
    rms_level: f32,
    vad_state: VadState,
}

#[derive(Serialize, Clone)]
pub struct StateEvent {
    running: bool,
    capturing: bool,
    transcribing: bool,
    pending_jobs: usize,
}

#[derive(Serialize, Clone)]
struct TickEvent {
    tick: u64,
    utterance: u64,
    // Audio / VAD stage
    sample_rate: u32,
    rms_level: f32,
    vad_state: VadState,
    window_sec: f32,
    xruns: u32,
    // End to end: last speech frame to the text in the target app (or in the panel).
    e2e_ms: u64,
    // Unix ms of the last frame that had speech. The UI uses it to tell pauses from paragraph breaks.
    speech_end_ms: u64,
    // Runner / model stage
    process_ms: u64,
    queued_ticks: u32,
    ttft_ms: f64,
    decode_tps: f64,
    raw_text: String,
    // LocalAgreement-2 stage
    lcp_len: usize,
    anchor_offset: usize,
    anchor_method: &'static str,
    committed_count: usize,
    committed_new: usize,
    tentative_count: usize,
    final_flush: bool,
    confirmed_text: String,
    tentative_text: String,
    // Path of the saved debug WAV for this window, or empty when debug audio is off.
    debug_wav: String,
}

pub struct LiveState {
    tx: Mutex<Option<Sender<Event>>>,
    capturing: Arc<AtomicBool>,
    transcribing: Arc<AtomicBool>,
    pending_jobs: Arc<AtomicUsize>,
    stop_requested: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
    decoder_handle: Mutex<Option<thread::JoinHandle<()>>>,
    debug_audio: Arc<AtomicBool>,
    inject: Arc<AtomicBool>,
    // Set when a key or mouse press ended the session. Stops typing for the final flush.
    input_stopped: AtomicBool,
    pub(crate) allow_commas: AtomicBool,
    pub(crate) selected_language: Mutex<Option<String>>,
    // Names and terms from Settings. They go to the model as keywords, and to the text as exact spellings.
    pub(crate) personal_terms: Mutex<Vec<String>>,
    pub(crate) file_busy: AtomicBool,
    pub(crate) file_cancel: Arc<AtomicBool>,
}

impl LiveState {
    pub fn new() -> Self {
        LiveState {
            tx: Mutex::new(None),
            capturing: Arc::new(AtomicBool::new(false)),
            transcribing: Arc::new(AtomicBool::new(false)),
            pending_jobs: Arc::new(AtomicUsize::new(0)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            cancel_requested: Arc::new(AtomicBool::new(false)),
            decoder_handle: Mutex::new(None),
            debug_audio: Arc::new(AtomicBool::new(DEBUG_AUDIO_DEFAULT)),
            inject: Arc::new(AtomicBool::new(INJECT_DEFAULT)),
            input_stopped: AtomicBool::new(false),
            allow_commas: AtomicBool::new(ALLOW_COMMAS_DEFAULT),
            selected_language: Mutex::new(None),
            personal_terms: Mutex::new(Vec::new()),
            file_busy: AtomicBool::new(false),
            file_cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub(crate) fn set_language(&self, language: Option<String>) -> Result<(), String> {
        let normalized = language
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "auto");
        crate::validate_language(normalized.as_deref())?;
        let mut slot = self
            .selected_language
            .lock()
            .map_err(|_| "Language lock poisoned".to_string())?;
        *slot = normalized;
        Ok(())
    }

    pub(crate) fn language(&self) -> Option<String> {
        self.selected_language
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    pub(crate) fn set_terms(&self, terms: Vec<String>) -> Result<(), String> {
        let mut slot = self
            .personal_terms
            .lock()
            .map_err(|_| "Terms lock poisoned".to_string())?;
        *slot = normalize_terms(terms);
        Ok(())
    }

    pub(crate) fn terms(&self) -> Vec<String> {
        self.personal_terms
            .lock()
            .map(|slot| slot.clone())
            .unwrap_or_default()
    }

    pub(crate) fn try_begin_file_job(&self) -> Result<(), String> {
        if self.capturing.load(Ordering::SeqCst) || self.transcribing.load(Ordering::SeqCst) {
            return Err("Stop live dictation before transcribing a file.".to_string());
        }
        if self.file_busy.swap(true, Ordering::SeqCst) {
            return Err("Another file transcription is already running.".to_string());
        }
        if self.capturing.load(Ordering::SeqCst) || self.transcribing.load(Ordering::SeqCst) {
            self.file_busy.store(false, Ordering::SeqCst);
            return Err("Stop live dictation before transcribing a file.".to_string());
        }
        self.file_cancel.store(false, Ordering::SeqCst);
        Ok(())
    }

    pub(crate) fn end_file_job(&self) {
        self.file_busy.store(false, Ordering::SeqCst);
    }

    pub(crate) fn can_start_live(&self) -> Result<(), String> {
        if self.file_busy.load(Ordering::SeqCst) {
            return Err("A file transcription is currently running.".to_string());
        }
        Ok(())
    }
}

// Caps keep one decode's keyword list small. Terms are trimmed, de-duplicated (ignoring case),
// and limited to MAX_TERMS entries of MAX_TERM_CHARS characters each.
const MAX_TERMS: usize = 200;
const MAX_TERM_CHARS: usize = 60;

pub(crate) fn normalize_terms(terms: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for term in terms {
        let joined = term.split_whitespace().collect::<Vec<_>>().join(" ");
        let trimmed: String = joined.chars().take(MAX_TERM_CHARS).collect();
        if trimmed.is_empty() {
            continue;
        }
        if out.iter().any(|t| t.to_lowercase() == trimmed.to_lowercase()) {
            continue;
        }
        out.push(trimmed);
        if out.len() >= MAX_TERMS {
            break;
        }
    }
    out
}

fn current_state(state: &LiveState) -> StateEvent {
    let capturing = state.capturing.load(Ordering::SeqCst);
    let transcribing = state.transcribing.load(Ordering::SeqCst);
    let pending_jobs = state.pending_jobs.load(Ordering::SeqCst);
    StateEvent {
        running: capturing,
        capturing,
        transcribing,
        pending_jobs,
    }
}

fn emit_state(app: &AppHandle) {
    let ev = current_state(&app.state::<LiveState>());
    let _ = app.emit("live-state", ev);
}

// Shared by the pipeline and the decoder. `enabled` is read on every tick, so the toggle
// takes effect on the next decode, including during a live session.
#[derive(Clone)]
struct DebugSink {
    enabled: Arc<AtomicBool>,
    dir: PathBuf,
}

#[derive(Serialize, Clone)]
pub struct DebugConfig {
    enabled: bool,
    dir: String,
}

#[tauri::command]
pub fn live_debug_config(app: AppHandle) -> Result<DebugConfig, String> {
    let state = app.state::<LiveState>();
    let dir = debug_dir(&app)?;
    Ok(DebugConfig {
        enabled: state.debug_audio.load(Ordering::SeqCst),
        dir: dir.display().to_string(),
    })
}

#[tauri::command]
pub fn live_set_debug_audio(app: AppHandle, enabled: bool) {
    app.state::<LiveState>()
        .debug_audio
        .store(enabled, Ordering::SeqCst);
}

#[derive(Serialize)]
pub struct DebugFile {
    name: String,
    path: String,
    seconds: f32,
}

const AUDIO_EXTENSIONS: &[&str] = &[
    "wav", "mp3", "m4a", "ogg", "opus", "flac", "aac", "wma", "webm",
];

fn is_supported_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|a| ext.eq_ignore_ascii_case(a)))
}

fn ffprobe_available() -> bool {
    let mut cmd = std::process::Command::new("ffprobe");
    cmd.arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    cmd.status().is_ok_and(|s| s.success())
}

// Lists saved debug WAVs by default, or audio files from a custom folder/file path.
#[tauri::command]
pub async fn live_debug_files(
    app: AppHandle,
    path: Option<String>,
) -> Result<Vec<DebugFile>, String> {
    tauri::async_runtime::spawn_blocking(move || collect_debug_files(&app, path.as_deref()))
        .await
        .map_err(|e| e.to_string())?
}

fn collect_debug_files(app: &AppHandle, path: Option<&str>) -> Result<Vec<DebugFile>, String> {
    let custom = path
        .map(|s| s.trim().trim_matches('"').trim())
        .filter(|s| !s.is_empty());

    let mut files = Vec::new();
    let has_ffprobe = custom.is_some() && ffprobe_available();

    match custom {
        None => {
            let dir = debug_dir(app)?;
            let Ok(entries) = std::fs::read_dir(&dir) else {
                return Ok(Vec::new()); // folder not created yet
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
                    files.push(DebugFile {
                        name: e.file_name().to_string_lossy().into_owned(),
                        path: p.display().to_string(),
                        seconds: crate::audio_duration_seconds(&p, false),
                    });
                }
            }
        }
        Some(raw_path) => {
            let target = PathBuf::from(raw_path);
            if !target.exists() {
                return Err(format!("Path does not exist: {}", target.display()));
            }
            if target.is_file() {
                let name = target
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| target.display().to_string());
                files.push(DebugFile {
                    name,
                    path: target.display().to_string(),
                    seconds: crate::audio_duration_seconds(&target, has_ffprobe),
                });
            } else if target.is_dir() {
                let entries = std::fs::read_dir(&target)
                    .map_err(|e| format!("Cannot read folder {}: {e}", target.display()))?;
                for e in entries.flatten() {
                    let p = e.path();
                    if p.is_file() && is_supported_audio_file(&p) {
                        files.push(DebugFile {
                            name: e.file_name().to_string_lossy().into_owned(),
                            path: p.display().to_string(),
                            seconds: crate::audio_duration_seconds(&p, has_ffprobe),
                        });
                    }
                }
            } else {
                return Err(format!(
                    "Path is neither a file nor a folder: {}",
                    target.display()
                ));
            }
        }
    }

    files.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok(files)
}

fn debug_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|d| d.join(DEBUG_DIR_NAME))
        .map_err(|e| format!("Cannot find the app data folder: {e}"))
}

/// Deletes the oldest `.wav` files in `dir` until both `max_files` and `max_bytes` are satisfied.
pub(crate) fn prune_debug_audio(dir: &Path, max_files: usize, max_bytes: u64) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut wavs: Vec<(PathBuf, u64, std::time::SystemTime, String)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() || !p.extension().is_some_and(|x| x.eq_ignore_ascii_case("wav")) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let len = meta.len();
        let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let name = entry.file_name().to_string_lossy().into_owned();
        total_bytes = total_bytes.saturating_add(len);
        wavs.push((p, len, mtime, name));
    }

    // Oldest first (mtime, tie-broken by UTC-stamped filename).
    wavs.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.3.cmp(&b.3)));

    let mut remaining = wavs.len();
    let mut deleted = 0usize;
    for (path, len, _, _) in wavs {
        if remaining <= max_files && total_bytes <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            deleted += 1;
            remaining = remaining.saturating_sub(1);
            total_bytes = total_bytes.saturating_sub(len);
        }
    }
    deleted
}

/// Removes all saved debug `.wav` files from the app's debug audio folder.
#[tauri::command]
pub async fn live_clear_debug_audio(app: AppHandle) -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let dir = debug_dir(&app)?;
        Ok(prune_debug_audio(&dir, 0, 0))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn live_start(app: AppHandle, language: Option<String>) -> Result<LiveInfo, String> {
    tauri::async_runtime::spawn_blocking(move || start(app, language))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn live_is_running(app: AppHandle) -> bool {
    app.state::<LiveState>().capturing.load(Ordering::SeqCst)
}

#[tauri::command]
pub fn live_status(app: AppHandle) -> StateEvent {
    current_state(&app.state::<LiveState>())
}

#[tauri::command]
pub fn live_stop(app: AppHandle) -> Result<(), String> {
    // Explicit Stop button click should not inherit an earlier mousedown input_stopped suppression.
    app.state::<LiveState>()
        .input_stopped
        .store(false, Ordering::SeqCst);
    request_stop(&app);
    Ok(())
}

#[tauri::command]
pub fn live_cancel(app: AppHandle) -> Result<(), String> {
    request_cancel(&app);
    Ok(())
}

// Gracefully stops capture and queues any buffered trailing speech for final confirmation.
fn request_stop(app: &AppHandle) {
    let state = app.state::<LiveState>();
    state.stop_requested.store(true, Ordering::SeqCst);
    let tx = state.tx.lock().ok().and_then(|mut slot| slot.take());
    if let Some(tx) = tx {
        let _ = tx.send(Event::Stop);
    } else if !state.capturing.load(Ordering::SeqCst) {
        emit_state(app);
    }
}

// Hard-cancels capture and immediately terminates any in-flight decode via the worker's kill handle.
fn request_cancel(app: &AppHandle) {
    let state = app.state::<LiveState>();
    state.cancel_requested.store(true, Ordering::SeqCst);
    state.stop_requested.store(true, Ordering::SeqCst);
    if state.transcribing.load(Ordering::SeqCst) {
        app.state::<Arc<WorkerClient>>().cancel_active();
    }
    let tx = state.tx.lock().ok().and_then(|mut slot| slot.take());
    if let Some(tx) = tx {
        let _ = tx.send(Event::Stop);
    } else if !state.capturing.load(Ordering::SeqCst) && !state.transcribing.load(Ordering::SeqCst) {
        emit_state(app);
    }
}

// Virtual-key codes used by the stop-on-input watch.
const VK_CAPITAL: u16 = 0x14; // Caps Lock
const VK_NUMLOCK: u16 = 0x90;
const VK_SCROLL: u16 = 0x91;
// SendInput sends our own typed text as VK_PACKET. That is not a physical key, so it is ignored.
const VK_PACKET: u16 = 0xE7;
// Ignore presses during the first 450 ms so the hotkey press never cancels a new session.
const INPUT_STOP_GRACE: Duration = Duration::from_millis(450);

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(v_key: i32) -> i16;
}

pub(crate) fn should_count_vk(vk: u16) -> bool {
    if vk == 0 || vk > 0xFE {
        return false;
    }
    if MODIFIER_KEYS.contains(&vk) || vk == VK_PACKET {
        return false;
    }
    // The dictation hotkey must not stop the session it just started.
    if vk == HOTKEY_VK {
        return false;
    }
    if matches!(vk, VK_CAPITAL | VK_NUMLOCK | VK_SCROLL) {
        return false;
    }
    // Exclude browser/media/app-launch keys and reserved/unassigned Win32 VK ranges.
    if matches!(
        vk,
        0x07
            | 0x0A..=0x0B
            | 0x0E..=0x0F
            | 0x15..=0x1A
            | 0x1C..=0x1F
            | 0x3A..=0x40
            | 0x5E
            | 0x88..=0x8F
            | 0x97..=0x9F
            | 0xA6..=0xB7
            | 0xB8..=0xB9
            | 0xC1..=0xDA
            | 0xE8
            | 0xF6..=0xFE
    ) {
        return false;
    }
    true
}

// Ends the session as soon as the user presses a key or a mouse button outside this app.
// Polled, not hooked: GetAsyncKeyState reports any press since the previous call.
fn stop_on_input(app: AppHandle) {
    let state = app.state::<LiveState>();
    let started = Instant::now();
    // Drop presses from before the watch began, such as the hotkey that started the session.
    input_pressed();
    while state.capturing.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(30));
        let pressed = input_pressed();
        if started.elapsed() < INPUT_STOP_GRACE || own_window_focused(&app) {
            continue;
        }
        if pressed {
            // Set before stopping. The final flush still shows in the panel, but is not typed into
            // whatever window the user just moved to.
            state.input_stopped.store(true, Ordering::SeqCst);
            request_stop(&app);
            return;
        }
    }
}

// True if a qualifying key or mouse button was pressed since the last call.
fn input_pressed() -> bool {
    let mut pressed = false;
    // Read every key on each call, so each press is consumed exactly once.
    for vk in 1..=0xFE_u16 {
        let bits = unsafe { GetAsyncKeyState(i32::from(vk)) };
        let counts = (bits & 1) != 0 && should_count_vk(vk);
        pressed |= counts;
    }
    pressed
}

/// Global hotkey handler. Starts or stops dictation without moving focus to this window,
/// so the app you are typing into keeps the keyboard.
pub fn toggle_from_hotkey(app: AppHandle) {
    let state = app.state::<LiveState>();
    if state.capturing.load(Ordering::SeqCst) {
        request_stop(&app);
    } else {
        let language = state.language();
        thread::spawn(move || {
            if let Err(e) = start(app.clone(), language) {
                let _ = app.emit("live-error", e);
            }
        });
    }
}

#[tauri::command]
pub fn live_language_config(app: AppHandle) -> Option<String> {
    app.state::<LiveState>().language()
}

#[tauri::command]
pub fn live_set_language(app: AppHandle, language: Option<String>) -> Result<(), String> {
    app.state::<LiveState>().set_language(language)
}

// Names and terms from Settings. Read by live, fixture, and file decodes.
#[tauri::command]
pub fn live_terms_config(app: AppHandle) -> Vec<String> {
    app.state::<LiveState>().terms()
}

#[tauri::command]
pub fn live_set_terms(app: AppHandle, terms: Vec<String>) -> Result<(), String> {
    app.state::<LiveState>().set_terms(terms)
}

// Whether commas are kept in the text. Used by live decodes and the file commands.
pub fn commas_enabled(app: &AppHandle) -> bool {
    app.state::<LiveState>().allow_commas.load(Ordering::SeqCst)
}

#[tauri::command]
pub fn live_commas_config(app: AppHandle) -> bool {
    commas_enabled(&app)
}

#[tauri::command]
pub fn live_set_commas(app: AppHandle, enabled: bool) {
    app.state::<LiveState>().allow_commas.store(enabled, Ordering::SeqCst);
}

#[tauri::command]
pub fn live_inject_config(app: AppHandle) -> bool {
    app.state::<LiveState>().inject.load(Ordering::SeqCst)
}

#[tauri::command]
pub fn live_set_inject(app: AppHandle, enabled: bool) {
    app.state::<LiveState>().inject.store(enabled, Ordering::SeqCst);
}

// True while this app's main window has keyboard focus. Typing is skipped then,
// so a Space never clicks a button in this UI.
fn own_window_focused(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_focused().ok())
        .unwrap_or(false)
}

struct CaptureGuard {
    app: AppHandle,
    capturing: Arc<AtomicBool>,
    emit_stop: bool,
}

impl Drop for CaptureGuard {
    fn drop(&mut self) {
        let state = self.app.state::<LiveState>();
        if let Ok(mut slot) = state.tx.lock() {
            *slot = None;
        }
        self.capturing.store(false, Ordering::SeqCst);
        if self.emit_stop {
            emit_state(&self.app);
        }
    }
}

struct DecoderGuard {
    app: AppHandle,
    transcribing: Arc<AtomicBool>,
    pending_jobs: Arc<AtomicUsize>,
}

impl Drop for DecoderGuard {
    fn drop(&mut self) {
        self.pending_jobs.store(0, Ordering::SeqCst);
        self.transcribing.store(false, Ordering::SeqCst);
        emit_state(&self.app);
    }
}

fn start(app: AppHandle, language: Option<String>) -> Result<LiveInfo, String> {
    let language = language
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "auto");
    crate::validate_language(language.as_deref())?;
    let state = app.state::<LiveState>();
    state.can_start_live()?;
    // Resolve the debug folder before claiming the session, so a path error cannot leave it stuck.
    let debug = DebugSink {
        enabled: state.debug_audio.clone(),
        dir: debug_dir(&app)?,
    };
    if state.capturing.swap(true, Ordering::SeqCst) {
        return Err("Live dictation is already running.".to_string());
    }
    if state.file_busy.load(Ordering::SeqCst) {
        state.capturing.store(false, Ordering::SeqCst);
        return Err("A file transcription is currently running.".to_string());
    }
    if state.transcribing.load(Ordering::SeqCst) {
        state.capturing.store(false, Ordering::SeqCst);
        return Err("Previous transcription is still finishing.".to_string());
    }

    // Ensure any previous decoder thread has fully exited before starting a new session.
    let prev_decoder = state.decoder_handle.lock().ok().and_then(|mut slot| slot.take());
    if let Some(handle) = prev_decoder {
        let _ = handle.join();
    }

    let (tx, rx) = mpsc::channel::<Event>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<LiveInfo, String>>();
    state.stop_requested.store(false, Ordering::SeqCst);
    state.cancel_requested.store(false, Ordering::SeqCst);
    state.input_stopped.store(false, Ordering::SeqCst);
    state.pending_jobs.store(0, Ordering::SeqCst);
    if let Ok(mut slot) = state.tx.lock() {
        *slot = Some(tx.clone());
    }
    let capturing = state.capturing.clone();
    let transcribing = state.transcribing.clone();
    let pending_jobs = state.pending_jobs.clone();
    let stop_requested = state.stop_requested.clone();
    let cancel_requested = state.cancel_requested.clone();
    let inject = state.inject.clone();
    let thread_app = app.clone();
    let thread_tx = tx.clone();
    thread::spawn(move || {
        pipeline_thread(
            thread_app,
            language,
            thread_tx,
            rx,
            ready_tx,
            capturing,
            transcribing,
            pending_jobs,
            stop_requested,
            cancel_requested,
            debug,
            inject,
        )
    });

    match ready_rx.recv() {
        Ok(Ok(info)) => {
            if !state.stop_requested.load(Ordering::SeqCst) {
                let watch_app = app.clone();
                thread::spawn(move || stop_on_input(watch_app));
            }
            Ok(info)
        }
        Ok(Err(e)) => {
            if let Ok(mut slot) = state.tx.lock() {
                *slot = None;
            }
            state.capturing.store(false, Ordering::SeqCst);
            state.transcribing.store(false, Ordering::SeqCst);
            Err(e)
        }
        Err(_) => {
            if let Ok(mut slot) = state.tx.lock() {
                *slot = None;
            }
            state.capturing.store(false, Ordering::SeqCst);
            state.transcribing.store(false, Ordering::SeqCst);
            Err("Live pipeline stopped before it started.".to_string())
        }
    }
}

struct Capture {
    stream: cpal::Stream,
    info: LiveInfo,
    resampler: Option<FftFixedIn<f32>>,
    pool: Sender<Vec<f32>>,
}

#[allow(clippy::too_many_arguments)]
fn pipeline_thread(
    app: AppHandle,
    language: Option<String>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ready: Sender<Result<LiveInfo, String>>,
    capturing: Arc<AtomicBool>,
    transcribing: Arc<AtomicBool>,
    pending_jobs: Arc<AtomicUsize>,
    stop_requested: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
    debug: DebugSink,
    inject: Arc<AtomicBool>,
) {
    let mut capture_guard = CaptureGuard {
        app: app.clone(),
        capturing: capturing.clone(),
        emit_stop: false,
    };

    // The stream is built and kept on this thread, so it never moves between threads.
    let capture = match setup_capture(tx) {
        Ok(c) => c,
        Err(e) => {
            let _ = ready.send(Err(e));
            return;
        }
    };
    let Capture {
        stream,
        info,
        resampler,
        pool,
    } = capture;

    let (job_tx, job_rx) = mpsc::channel::<Job>();
    transcribing.store(true, Ordering::SeqCst);
    {
        let dec_app = app.clone();
        let in_flight = pending_jobs.clone();
        let capturing_flag = capturing.clone();
        let cancel_flag = cancel_requested.clone();
        let worker = app.state::<Arc<WorkerClient>>().inner().clone();
        let handle = thread::spawn(move || {
            decoder_thread(
                dec_app,
                worker,
                language,
                job_rx,
                in_flight,
                capturing_flag,
                transcribing,
                cancel_flag,
                debug,
                inject,
            )
        });
        if let Ok(mut slot) = app.state::<LiveState>().decoder_handle.lock() {
            *slot = Some(handle);
        }
    }

    let mut pipe = Pipeline::new(app.clone(), job_tx, pending_jobs);
    let _ = app.emit("live-info", info.clone());
    let _ = ready.send(Ok(info));
    capture_guard.emit_stop = true;
    emit_state(&app);

    if let Err(e) = run_loop(&mut pipe, rx, resampler, pool, &stop_requested, &cancel_requested) {
        let _ = app.emit("live-error", e);
    }

    let _ = stream.pause();
    drop(stream); // stops the microphone
    drop(pipe); // closes the job channel, so the decoder drains and exits
    drop(capture_guard); // sets capturing = false and emits live-state immediately
}

fn setup_capture(tx: Sender<Event>) -> Result<Capture, String> {
    let host = cpal::default_host();
    let device = host
        .default_input_device()
        .ok_or_else(|| "No microphone found. Connect an input device and try again.".to_string())?;
    let supported = device
        .default_input_config()
        .map_err(|e| format!("Cannot read the microphone settings: {e}"))?;
    let format = supported.sample_format();
    let config = supported.config();
    let rate = config.sample_rate;
    let channels = config.channels;

    // Use a fixed callback size only when the device advertises a range that includes it.
    // If the driver rejects it anyway, fall back to the default rather than fail.
    let fixed_ok = match supported.buffer_size() {
        cpal::SupportedBufferSize::Range { min, max } => (*min..=*max).contains(&LIVE_BUFFER_FRAMES),
        cpal::SupportedBufferSize::Unknown => false,
    };
    let (stream, pool, buffer) = if fixed_ok {
        let fixed = cpal::StreamConfig {
            buffer_size: cpal::BufferSize::Fixed(LIVE_BUFFER_FRAMES),
            ..config.clone()
        };
        match open_input(&device, format, fixed, tx.clone()) {
            Ok((stream, pool)) => (stream, pool, format!("fixed {LIVE_BUFFER_FRAMES} frames")),
            Err(_) => {
                let (stream, pool) = open_input(&device, format, config.clone(), tx)?;
                (stream, pool, "default (fixed size rejected)".to_string())
            }
        }
    } else {
        let (stream, pool) = open_input(&device, format, config.clone(), tx)?;
        (stream, pool, "default".to_string())
    };

    stream
        .play()
        .map_err(|e| format!("Cannot start the microphone: {e}"))?;

    let resampler = if rate == TARGET_RATE {
        None
    } else {
        let r = FftFixedIn::<f32>::new(rate as usize, TARGET_RATE as usize, RESAMPLE_CHUNK, 2, 1)
            .map_err(|e| format!("Cannot create the resampler: {e}"))?;
        Some(r)
    };

    Ok(Capture {
        stream,
        info: LiveInfo {
            device: device.to_string(),
            input_rate: rate,
            channels,
            sample_format: format!("{format:?}"),
            sample_rate: TARGET_RATE,
            buffer,
        },
        resampler,
        pool,
    })
}

// Builds an input stream. The callback only downmixes into a recycled buffer and hands it off.
// It does no resampling, no logging, and no blocking work.
fn open_input(
    device: &cpal::Device,
    format: cpal::SampleFormat,
    config: cpal::StreamConfig,
    tx: Sender<Event>,
) -> Result<(cpal::Stream, Sender<Vec<f32>>), String> {
    let (pool_tx, pool_rx) = mpsc::channel::<Vec<f32>>();
    for _ in 0..POOL_BUFFERS {
        let _ = pool_tx.send(Vec::with_capacity(POOL_CAPACITY));
    }

    let channels = config.channels;
    let err_tx = tx.clone();
    let on_error = move |e: cpal::Error| {
        // Overruns and underruns are glitches, not a dead device. Only other errors end the session.
        let event = if e.kind() == cpal::ErrorKind::Xrun {
            Event::Xrun
        } else {
            Event::Error(e.to_string())
        };
        let _ = err_tx.send(event);
    };

    let built = match format {
        cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
            config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                send_mono(&tx, &pool_rx, data, channels, |s| s)
            },
            on_error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
            config,
            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                send_mono(&tx, &pool_rx, data, channels, |s| s as f32 / 32768.0)
            },
            on_error,
            None,
        ),
        other => return Err(format!("Unsupported microphone sample format: {other:?}.")),
    };
    let stream = built.map_err(|e| format!("Cannot open the microphone: {e}"))?;
    Ok((stream, pool_tx))
}

// Downmixes interleaved frames to mono f32. Reuses a buffer returned by the pipeline,
// so steady-state callbacks do not allocate.
fn send_mono<T: Copy>(
    tx: &Sender<Event>,
    pool: &Receiver<Vec<f32>>,
    data: &[T],
    channels: u16,
    to_f32: impl Fn(T) -> f32,
) {
    let ch = channels.max(1) as usize;
    let mut mono = pool.try_recv().unwrap_or_default();
    mono.clear();
    mono.extend(
        data.chunks(ch)
            .map(|frame| frame.iter().map(|&s| to_f32(s)).sum::<f32>() / frame.len() as f32),
    );
    let _ = tx.send(Event::Audio(mono));
}

fn run_loop(
    pipe: &mut Pipeline,
    rx: Receiver<Event>,
    mut resampler: Option<FftFixedIn<f32>>,
    pool: Sender<Vec<f32>>,
    stop_requested: &AtomicBool,
    cancel_requested: &AtomicBool,
) -> Result<(), String> {
    let mut pending_in: Vec<f32> = Vec::new();
    let mut out16: Vec<f32> = Vec::new();

    loop {
        if cancel_requested.load(Ordering::SeqCst) {
            pipe.discard_utterance();
            return Ok(());
        }
        if stop_requested.load(Ordering::SeqCst) {
            pipe.end_utterance();
            return Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(Event::Audio(mono)) => {
                match resampler.as_mut() {
                    None => out16.extend_from_slice(&mono),
                    Some(r) => {
                        pending_in.extend_from_slice(&mono);
                        loop {
                            let need = r.input_frames_next();
                            if pending_in.len() < need {
                                break;
                            }
                            let chunk: Vec<f32> = pending_in.drain(..need).collect();
                            let out = r
                                .process(&[chunk], None)
                                .map_err(|e| format!("Resampler failed: {e}"))?;
                            out16.extend_from_slice(&out[0]);
                        }
                    }
                }
                // Return the buffer to the audio callback for reuse.
                let _ = pool.send(mono);
            }
            Ok(Event::Xrun) => {
                pipe.xruns += 1;
                let _ = pipe.app.emit("live-xrun", XrunEvent { total: pipe.xruns });
            }
            Ok(Event::Error(e)) => return Err(format!("Microphone stream error: {e}")),
            Ok(Event::Stop) => {
                if cancel_requested.load(Ordering::SeqCst) {
                    pipe.discard_utterance();
                } else {
                    pipe.end_utterance();
                }
                return Ok(());
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
            Err(RecvTimeoutError::Timeout) => {}
        }

        while out16.len() >= FRAME {
            let frame: Vec<f32> = out16.drain(..FRAME).collect();
            pipe.on_frame(&frame);
        }
        pipe.maybe_tick();
    }
}

// Consecutive speech frames required to open an utterance (3 * 30 ms = 90 ms).
const VAD_ONSET_FRAMES: usize = 3;
// Rolling window for continuous low-percentile noise floor estimation (~7.5 s at 30 ms/frame).
const VAD_FLOOR_WINDOW: usize = 250;
const VAD_FLOOR_MIN: f32 = 0.0005;
const VAD_FLOOR_MAX: f32 = 0.025;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VadTransition {
    None,
    UtteranceStarted,
    UtteranceEnded,
}

struct VadTracker {
    state: VadState,
    floor: f32,
    rms_history: VecDeque<f32>,
    onset_run: usize,
    silence_run: usize,
}

// Trailing lookback window searched for a low-energy cut point at MAX_WINDOW (1.5 s at 16 kHz).
const CUT_LOOKBACK: usize = 24_000;

fn frame_rms(frame: &[f32]) -> f32 {
    if frame.is_empty() {
        return 0.0;
    }
    (frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32).sqrt()
}

/// Returns one past the last frame above `threshold`, or 0 when the whole buffer is quiet.
pub(crate) fn last_speech_frame(samples: &[f32], threshold: f32) -> usize {
    let frames = samples.len() / FRAME;
    for i in (0..frames).rev() {
        if frame_rms(&samples[i * FRAME..(i + 1) * FRAME]) > threshold {
            return i + 1;
        }
    }
    0
}

/// How many samples to send to the model: the speech, plus a short tail, without the silence after it.
/// A buffer with no speech at all is returned unchanged.
pub(crate) fn trim_trailing_silence(samples: &[f32]) -> usize {
    let end = last_speech_frame(samples, TRIM_RMS);
    if end == 0 {
        return samples.len();
    }
    ((end + TRIM_KEEP_FRAMES) * FRAME).min(samples.len())
}

// True when a pause inside an utterance is long enough, and the window is long enough, to cut it.
fn should_cut_at_pause(state: VadState, silence_run: usize, buf_len: usize) -> bool {
    state == VadState::Hangover && silence_run >= PAUSE_CUT && buf_len >= MIN_PAUSE_CUT
}

fn find_low_energy_cut_index(buf: &[f32], lookback: usize, frame: usize) -> usize {
    let step = frame.max(1);
    if buf.len() <= step {
        return buf.len();
    }
    let search_start = buf.len().saturating_sub(lookback);
    let mut best_end = buf.len();
    let mut best_energy = f64::INFINITY;

    let mut pos = search_start;
    while pos < buf.len() {
        let end = (pos + step).min(buf.len());
        let slice = &buf[pos..end];
        let energy = slice
            .iter()
            .map(|&s| {
                let v = f64::from(s);
                v * v
            })
            .sum::<f64>()
            / slice.len() as f64;
        if energy <= best_energy {
            best_energy = energy;
            best_end = end;
        }
        pos = end;
    }
    best_end.max(1)
}

impl VadTracker {
    fn new() -> Self {
        Self {
            state: VadState::Silence,
            floor: 0.001,
            rms_history: VecDeque::with_capacity(VAD_FLOOR_WINDOW),
            onset_run: 0,
            silence_run: 0,
        }
    }

    fn reset_to_silence(&mut self) {
        self.state = VadState::Silence;
        self.onset_run = 0;
        self.silence_run = 0;
    }

    fn update_floor(&mut self, rms: f32) {
        if self.rms_history.len() == VAD_FLOOR_WINDOW {
            self.rms_history.pop_front();
        }
        self.rms_history.push_back(rms);

        let target = if self.rms_history.len() < 10 && self.state == VadState::Silence {
            rms.clamp(VAD_FLOOR_MIN, VAD_FLOOR_MAX)
        } else {
            let mut sorted: Vec<f32> = self.rms_history.iter().copied().collect();
            sorted.sort_by(f32::total_cmp);
            let idx = sorted.len() / 20;
            sorted[idx].clamp(VAD_FLOOR_MIN, VAD_FLOOR_MAX)
        };
        let alpha = if target < self.floor { 0.10 } else { 0.02 };
        self.floor = (1.0 - alpha) * self.floor + alpha * target;
    }

    fn step(&mut self, rms: f32, frame_len: usize) -> (bool, VadTransition) {
        let enter_thresh = (self.floor * 3.0).max(0.01);
        let stay_thresh = (self.floor * 2.2).max(0.007);
        let speech = match self.state {
            VadState::Silence => rms > enter_thresh,
            VadState::Speaking | VadState::Hangover => rms > stay_thresh,
        };
        self.update_floor(rms);

        let transition = match self.state {
            VadState::Silence => {
                if speech {
                    self.onset_run += 1;
                    if self.onset_run >= VAD_ONSET_FRAMES {
                        self.state = VadState::Speaking;
                        self.onset_run = 0;
                        self.silence_run = 0;
                        VadTransition::UtteranceStarted
                    } else {
                        VadTransition::None
                    }
                } else {
                    self.onset_run = 0;
                    VadTransition::None
                }
            }
            VadState::Speaking => {
                if !speech {
                    self.state = VadState::Hangover;
                    self.silence_run = frame_len;
                }
                VadTransition::None
            }
            VadState::Hangover => {
                if speech {
                    self.state = VadState::Speaking;
                    self.silence_run = 0;
                    VadTransition::None
                } else {
                    self.silence_run += frame_len;
                    if self.silence_run >= UTTERANCE_END {
                        self.state = VadState::Silence;
                        self.silence_run = 0;
                        self.onset_run = 0;
                        VadTransition::UtteranceEnded
                    } else {
                        VadTransition::None
                    }
                }
            }
        };

        (speech, transition)
    }
}

struct Pipeline {
    app: AppHandle,
    jobs: Sender<Job>,
    in_flight: Arc<AtomicUsize>,
    vad: VadTracker,
    rms: f32,
    preroll: Vec<f32>,
    buf: Vec<f32>,
    utterance: u64,
    last_speech_ms: u64,
    tick: u64,
    last_tick: Instant,
    frames_since_level: u32,
    xruns: u32,
}

impl Pipeline {
    fn new(app: AppHandle, jobs: Sender<Job>, in_flight: Arc<AtomicUsize>) -> Self {
        Pipeline {
            app,
            jobs,
            in_flight,
            vad: VadTracker::new(),
            rms: 0.0,
            preroll: Vec::new(),
            buf: Vec::new(),
            utterance: 0,
            last_speech_ms: 0,
            tick: 0,
            last_tick: Instant::now(),
            frames_since_level: 0,
            xruns: 0,
        }
    }

    fn on_frame(&mut self, frame: &[f32]) {
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32).sqrt();
        self.rms = rms;
        // Require consecutive onset frames before opening an utterance and adapt floor continuously.
        let (speech, transition) = self.vad.step(rms, frame.len());
        if speech {
            self.last_speech_ms = unix_ms();
        }

        match transition {
            VadTransition::UtteranceStarted => {
                self.start_utterance();
                self.buf.extend_from_slice(frame);
            }
            VadTransition::UtteranceEnded => {
                self.buf.extend_from_slice(frame);
                self.end_utterance();
            }
            VadTransition::None => {
                if self.vad.state == VadState::Silence {
                    self.preroll.extend_from_slice(frame);
                    let excess = self.preroll.len().saturating_sub(PREROLL);
                    self.preroll.drain(..excess);
                } else {
                    self.buf.extend_from_slice(frame);
                }
            }
        }

        if should_cut_at_pause(self.vad.state, self.vad.silence_run, self.buf.len()) {
            self.cut_at_pause();
        }

        if self.vad.state != VadState::Silence && self.buf.len() >= MAX_WINDOW {
            self.cut_window();
        }

        self.frames_since_level += 1;
        if self.frames_since_level >= LEVEL_EVERY_FRAMES {
            self.frames_since_level = 0;
            let _ = self.app.emit(
                "live-level",
                LevelEvent {
                    rms_level: rms,
                    vad_state: self.vad.state,
                },
            );
        }
    }

    // Starts a new utterance window with the pre-roll already captured.
    fn start_utterance(&mut self) {
        // Unix milliseconds keep ids unique across sessions, so the UI never merges two utterances.
        self.utterance = unix_ms().max(self.utterance + 1);
        self.buf = std::mem::take(&mut self.preroll);
        self.last_tick = Instant::now();
        timing_log(&format!(
            "utterance_start utt={} preroll_samples={}",
            self.utterance,
            self.buf.len()
        ));
    }

    // Ends the current window at a natural pause, before the utterance ends. The speech goes out
    // now, and the pause becomes the lead-in of the next window, so a long speech with pauses
    // never grows into one large decode.
    fn cut_at_pause(&mut self) {
        let keep = PREROLL.min(self.buf.len());
        let tail = self.buf.split_off(self.buf.len() - keep);
        self.send_job(true);
        self.buf = tail;
        self.utterance = unix_ms().max(self.utterance + 1);
    }

    // Flushes the utterance after prolonged silence. The last PREROLL samples of it become the
    // lead-in for the next utterance, so a new phrase does not start cold.
    fn end_utterance(&mut self) {
        // A window that holds only the silence left by a pause cut sends nothing, so the model
        // never gets a decode without speech.
        if last_speech_frame(&self.buf, TRIM_RMS) > 0 {
            self.send_job(true);
        }
        let keep = self.buf.len().saturating_sub(PREROLL);
        self.preroll = self.buf[keep..].to_vec();
        self.buf.clear();
    }

    // Discards buffered audio without queuing a final_flush decode on Cancel.
    fn discard_utterance(&mut self) {
        self.preroll.clear();
        self.buf.clear();
    }

    // Forced cut at MAX_WINDOW: if already in Hangover, end the utterance cleanly into Silence;
    // otherwise split at the lowest-energy frame in the trailing lookback and carry the tail forward.
    fn cut_window(&mut self) {
        if self.vad.state == VadState::Hangover {
            self.end_utterance();
            self.vad.reset_to_silence();
            return;
        }
        let cut_idx = find_low_energy_cut_index(&self.buf, CUT_LOOKBACK, FRAME);
        let tail = self.buf.split_off(cut_idx);
        self.send_job(true);
        self.buf = tail;
        self.utterance = unix_ms().max(self.utterance + 1);
    }

    // Sends a 2 s tick while speech is active. Ticks pause after PAUSE_HANG of silence.
    // Skipped while the previous decode is still running.
    fn maybe_tick(&mut self) {
        if self.vad.state == VadState::Silence
            || self.buf.is_empty()
            || self.vad.silence_run >= PAUSE_HANG
        {
            return;
        }
        if self.last_tick.elapsed() < TICK {
            return;
        }
        if self.in_flight.load(Ordering::SeqCst) > 0 {
            // Wait for the runner. The missed intervals are counted in send_job.
            return;
        }
        self.send_job(false);
    }

    fn send_job(&mut self, final_flush: bool) {
        // Each full 2 s interval that passed while the previous decode ran was coalesced into this one.
        let intervals = (self.last_tick.elapsed().as_millis() / TICK.as_millis()) as u32;
        let queued_ticks = if final_flush { 0 } else { intervals.saturating_sub(1) };

        self.tick += 1;
        // Drop the silence after the last speech frame, so the model and the clock only see speech.
        let keep = trim_trailing_silence(&self.buf);
        let job = Job {
            tick: self.tick,
            utterance: self.utterance,
            samples: self.buf[..keep].to_vec(),
            final_flush,
            queued_ticks,
            rms_level: self.rms,
            vad_state: self.vad.state,
            xruns: self.xruns,
            speech_end_ms: self.last_speech_ms,
        };
        self.last_tick = Instant::now();
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let _ = self.jobs.send(job);
    }
}

// Step 3: the next decode starts near the end of the last confirmed word.
// A tail shorter than this is not worth a decode. The next tick carries the audio.
const MIN_DECODE_SAMPLES: usize = FRAME * 4; // 120 ms
// The next decode starts this far before the end of the last confirmed word, so the model hears
// the end of that word and does not misread the start of the next one. The words it then repeats
// are dropped before the comparison, so nothing is typed twice.
const OVERLAP_SAMPLES: usize = 6_400; // 400 ms

fn norm_word(word: &str) -> String {
    word.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Each confirmed word with the end time the model gave it, matched in order against the model's
/// word timestamps. `None` when a confirmed word is not in the timestamps.
pub(crate) fn confirmed_timed(
    confirmed: &[String],
    words: &[WordTimestamp],
) -> Option<Vec<(String, f64)>> {
    if confirmed.is_empty() || words.is_empty() {
        return None;
    }
    let mut wi = 0usize;
    let mut out: Vec<(String, f64)> = Vec::with_capacity(confirmed.len());
    for word in confirmed {
        let key = norm_word(word);
        if key.is_empty() {
            continue;
        }
        let mut hit = None;
        while wi < words.len() {
            let candidate = norm_word(&words[wi].word);
            let candidate_end = words[wi].end;
            wi += 1;
            if candidate == key {
                hit = Some(candidate_end);
                break;
            }
        }
        out.push((word.clone(), hit?));
    }
    Some(out)
}

/// Removes the words that the overlap decodes again, because they are already typed.
/// The match ignores case and punctuation. A misread head word still drops the context when the
/// last context word shows up near the start.
pub(crate) fn strip_context(hypothesis: &str, context: &[String]) -> String {
    if context.is_empty() {
        return hypothesis.to_string();
    }
    let words: Vec<&str> = hypothesis.split_whitespace().collect();
    let mut matched = 0usize;
    while matched < context.len()
        && matched < words.len()
        && norm_word(words[matched]) == norm_word(&context[matched])
    {
        matched += 1;
    }
    if matched == 0 {
        let last = norm_word(&context[context.len() - 1]);
        if !last.is_empty() {
            if let Some(pos) = words.iter().take(3).position(|w| norm_word(w) == last) {
                matched = pos + 1;
            }
        }
    }
    words[matched..].join(" ")
}

fn join_text(first: &str, second: &str) -> String {
    match (first.is_empty(), second.is_empty()) {
        (true, _) => second.to_string(),
        (false, true) => first.to_string(),
        (false, false) => format!("{first} {second}"),
    }
}

#[allow(clippy::too_many_arguments)]
fn decoder_thread(
    app: AppHandle,
    worker: Arc<WorkerClient>,
    language: Option<String>,
    jobs: Receiver<Job>,
    in_flight: Arc<AtomicUsize>,
    capturing: Arc<AtomicBool>,
    transcribing: Arc<AtomicBool>,
    cancel_requested: Arc<AtomicBool>,
    debug: DebugSink,
    inject: Arc<AtomicBool>,
) {
    let _guard = DecoderGuard {
        app: app.clone(),
        transcribing,
        pending_jobs: in_flight.clone(),
    };
    let mut agreement = Agreement::new();
    let mut current_utterance = u64::MAX;
    // True once any text has been typed this session. Later chunks then start with a space.
    let mut typed_any = false;
    // Sample offset into this utterance's job buffer where the next decode starts.
    let mut decode_start = 0usize;
    // Confirmed words decoded from `decode_start`, in order. They give the next start point.
    let mut window_confirmed: Vec<String> = Vec::new();
    // Confirmed text before `decode_start`. It is already typed, so it is only for display.
    let mut committed_prefix = String::new();
    // Words that the overlap decodes again. They are dropped from the next hypothesis.
    let mut context_words: Vec<String> = Vec::new();

    while let Ok(job) = jobs.recv() {
        if cancel_requested.load(Ordering::SeqCst) {
            in_flight.fetch_sub(1, Ordering::SeqCst);
            break;
        }
        if job.utterance != current_utterance {
            agreement = Agreement::new();
            current_utterance = job.utterance;
            decode_start = 0;
            window_confirmed.clear();
            committed_prefix.clear();
            context_words.clear();
        }
        let start = decode_start.min(job.samples.len());
        let decoded = &job.samples[start..];
        if decoded.len() < MIN_DECODE_SAMPLES {
            // Nothing new after the last confirmed word. The next tick carries it.
            timing_log(&format!(
                "decode_skipped utt={} tick={} new_samples={}",
                job.utterance,
                job.tick,
                decoded.len()
            ));
            in_flight.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let window_sec = decoded.len() as f32 / TARGET_RATE as f32;

        // With the persistent worker, ticks stream f32 PCM in memory with zero disk I/O.
        // Only save a WAV to disk when debug audio is enabled on the final window of an utterance.
        let debug_on = debug.enabled.load(Ordering::SeqCst) && job.final_flush;
        let (debug_wav, debug_err) = if debug_on {
            let name = format!(
                "dictation_{}_utt{}_tick{:03}.wav",
                file_stamp(unix_ms()),
                job.utterance,
                job.tick
            );
            let path = debug.dir.join(name);
            let shown = path.display().to_string();
            let save_res = std::fs::create_dir_all(&debug.dir)
                .map_err(|e| format!("Cannot create the debug audio folder: {e}"))
                .and_then(|()| {
                    let _ = prune_debug_audio(
                        &debug.dir,
                        MAX_DEBUG_AUDIO_FILES.saturating_sub(1),
                        MAX_DEBUG_AUDIO_BYTES,
                    );
                    write_wav16_f32(&path, decoded)
                });
            match save_res {
                Ok(()) => (shown, None),
                Err(e) => (String::new(), Some(e)),
            }
        } else {
            (String::new(), None)
        };

        let outcome = if let Some(err) = debug_err {
            Err(crate::WhistleError::Failed(err))
        } else {
            let started = Instant::now();
            let allow_commas = commas_enabled(&app);
            // Read the dictionary every tick, so a change in Settings applies to the next decode.
            let terms = app.state::<LiveState>().terms();
            timing_log(&format!(
                "decode_start utt={} tick={} window_sec={:.2} final_flush={} terms={}",
                job.utterance, job.tick, window_sec, job.final_flush, terms.len()
            ));
            crate::transcribe_pcm_cancellable(
                &worker,
                decoded,
                language.as_deref(),
                &terms,
                Some(LIVE_THREADS),
                allow_commas,
                // Word timestamps give the end of the last confirmed word, which is where the
                // next decode starts.
                true,
                Some(&cancel_requested),
            )
            .map(|result| (started.elapsed().as_millis() as u64, result))
        };

        match outcome {
            Err(crate::WhistleError::Cancelled) => {
                timing_log(&format!("decode_cancelled utt={} tick={}", job.utterance, job.tick));
                in_flight.fetch_sub(1, Ordering::SeqCst);
                break;
            }
            Err(crate::WhistleError::Failed(e)) => {
                timing_log(&format!("decode_failed utt={} tick={} err={e}", job.utterance, job.tick));
                if !cancel_requested.load(Ordering::SeqCst) {
                    let _ = app.emit("live-error", format!("Tick {} failed: {e}", job.tick));
                }
            }
            Ok((process_ms, result)) => {
                timing_log(&format!(
                    "decode_end utt={} tick={} process_ms={} ttft_ms={:.1} raw_chars={}",
                    job.utterance,
                    job.tick,
                    process_ms,
                    result.ttft_ms,
                    result.runner_text.len()
                ));
                if cancel_requested.load(Ordering::SeqCst) {
                    in_flight.fetch_sub(1, Ordering::SeqCst);
                    break;
                }
                // Drop the words the overlap repeated, so they are not typed a second time.
                let hypothesis = strip_context(&result.text, &context_words);
                context_words.clear();
                let step = agreement.update(&hypothesis, job.final_flush);
                // Only confirmed words are typed. Tentative words may still change.
                let new_text = step.new_confirmed.join(" ");
                let committed_new_count = step.new_confirmed.len();
                let anchor_method = step.anchor_method.as_str();
                let anchor_offset = step.anchor_offset;
                let step_lcp_len = step.lcp_len;
                let step_tentative_len = step.tentative.len();
                window_confirmed.extend(step.new_confirmed.iter().cloned());
                // Move the next decode to the end of the last confirmed word. The model then hears
                // only new audio, so one tick costs the same at minute one and minute thirty.
                let mut rebase = "no";
                if let Some(timed) = confirmed_timed(&window_confirmed, &result.words) {
                    if let Some(&(_, last_end)) = timed.last() {
                        let end_samples = (start as f64 + last_end.max(0.0) * TARGET_RATE as f64)
                            .round() as usize;
                        let end_samples = end_samples.min(job.samples.len());
                        // Step back a little, so the model hears where the last word ended.
                        let next_start = end_samples
                            .saturating_sub(OVERLAP_SAMPLES)
                            .max(decode_start);
                        if next_start > decode_start
                            && job.samples.len() - next_start >= MIN_DECODE_SAMPLES
                        {
                            let overlap_sec =
                                next_start.saturating_sub(start) as f64 / TARGET_RATE as f64;
                            context_words = timed
                                .iter()
                                .filter(|(_, end)| *end > overlap_sec)
                                .map(|(word, _)| word.clone())
                                .collect();
                            decode_start = next_start;
                            committed_prefix =
                                join_text(&committed_prefix, &agreement.confirmed_text());
                            // Carry the tentative words, so the next decode confirms them at once
                            // rather than spending a tick to learn them again.
                            agreement.rebase(step.tentative.clone());
                            window_confirmed.clear();
                            rebase = "yes";
                        }
                    }
                }
                // Display text: words confirmed before this window, then this window's words.
                let full_confirmed = join_text(&committed_prefix, &agreement.confirmed_text());
                let full_committed_count = full_confirmed.split_whitespace().count();

                // Skipped after an input stop, so the final flush does not type into the window the user moved to.
                let stopped_by_input = app.state::<LiveState>().input_stopped.load(Ordering::SeqCst);
                let mut typing_note = "panel_only";
                if inject.load(Ordering::SeqCst) && !stopped_by_input && !new_text.is_empty() {
                    if own_window_focused(&app) {
                        // This app has focus, so the text stays in the transcript panel only.
                        let _ = app.emit("live-typing", "skipped: this app has focus");
                        typing_note = "skipped_own_focus";
                    } else {
                        let text = if typed_any {
                            format!(" {new_text}")
                        } else {
                            new_text
                        };
                        match crate::typing::type_text(&text) {
                            Ok(()) => {
                                typed_any = true;
                                let _ = app.emit("live-typing", "typed");
                                typing_note = "typed";
                            }
                            Err(e) => {
                                let _ = app.emit("live-typing", format!("failed: {e}"));
                                typing_note = "failed";
                            }
                        }
                    }
                } else if stopped_by_input && !new_text.is_empty() {
                    typing_note = "skipped_input_stopped";
                }
                // End to end: last speech frame to the text in the target app, or to the panel
                // when typing is off. Typing above has already happened, so this includes it.
                let e2e_ms = if job.speech_end_ms == 0 {
                    0
                } else {
                    unix_ms().saturating_sub(job.speech_end_ms)
                };
                timing_log(&format!(
                    "tick_latency utt={} tick={} e2e_ms={} process_ms={} window_sec={:.2} typing={}",
                    job.utterance, job.tick, e2e_ms, process_ms, window_sec, typing_note
                ));

                let event = TickEvent {
                    tick: job.tick,
                    utterance: job.utterance,
                    sample_rate: TARGET_RATE,
                    rms_level: job.rms_level,
                    vad_state: job.vad_state,
                    window_sec,
                    xruns: job.xruns,
                    e2e_ms,
                    speech_end_ms: job.speech_end_ms,
                    process_ms,
                    queued_ticks: job.queued_ticks,
                    ttft_ms: result.ttft_ms,
                    decode_tps: result.decode_tps,
                    raw_text: result.runner_text.clone(),
                    lcp_len: step_lcp_len,
                    anchor_offset,
                    anchor_method,
                    committed_count: full_committed_count,
                    committed_new: committed_new_count,
                    tentative_count: step_tentative_len,
                    final_flush: job.final_flush,
                    confirmed_text: full_confirmed,
                    tentative_text: step.tentative.join(" "),
                    debug_wav,
                };
                let _ = app.emit("live-tick", event);

                timing_log(&format!(
                    "text_output utt={} tick={} anchor={} anchor_offset={} lcp={} committed_total={} committed_new={} tentative={} typing={} rebase={} decode_start={}",
                    job.utterance,
                    job.tick,
                    anchor_method,
                    anchor_offset,
                    step_lcp_len,
                    full_committed_count,
                    committed_new_count,
                    step_tentative_len,
                    typing_note,
                    rebase,
                    decode_start
                ));
            }
        }
        in_flight.fetch_sub(1, Ordering::SeqCst);
        if !capturing.load(Ordering::SeqCst) {
            emit_state(&app);
        }
    }
}

fn timing_log(msg: &str) {
    eprintln!("[whistle-timing {}] {msg}", unix_ms());
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// UTC timestamp for file names: YYYYMMDD_HHMMSS_mmm. Uses the civil-from-days calendar algorithm,
// so no date crate is needed.
fn file_stamp(unix_ms: u64) -> String {
    let ms = unix_ms % 1000;
    let secs = (unix_ms / 1000) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, mi, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);

    format!("{y:04}{m:02}{d:02}_{h:02}{mi:02}{s:02}_{ms:03}")
}

// Writes 16 kHz mono 16-bit PCM with a canonical 44-byte header from f32 samples using rounded f32_to_i16.
pub(crate) fn write_wav16_f32(path: &Path, samples: &[f32]) -> Result<(), String> {
    let i16_samples: Vec<i16> = samples.iter().map(|&s| crate::f32_to_i16(s)).collect();
    write_wav16(path, &i16_samples)
}

// Writes 16 kHz mono 16-bit PCM with a canonical 44-byte header.
pub(crate) fn write_wav16(path: &Path, samples: &[i16]) -> Result<(), String> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + data_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&TARGET_RATE.to_le_bytes());
    out.extend_from_slice(&(TARGET_RATE * 2).to_le_bytes()); // byte rate
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, out).map_err(|e| format!("Cannot write the live audio buffer: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_state_defaults_debug_audio_to_off() {
        let state = LiveState::new();
        assert!(!state.debug_audio.load(Ordering::SeqCst));
    }

    #[test]
    fn live_state_persists_and_validates_selected_language() {
        let state = LiveState::new();
        assert_eq!(state.language(), None);

        state.set_language(Some("de".to_string())).unwrap();
        assert_eq!(state.language().as_deref(), Some("de"));

        state.set_language(Some("auto".to_string())).unwrap();
        assert_eq!(state.language(), None);

        state.set_language(Some("".to_string())).unwrap();
        assert_eq!(state.language(), None);

        let err = state.set_language(Some("xx".to_string())).unwrap_err();
        assert!(err.contains("Unsupported language code"));
        assert_eq!(state.language(), None);
    }

    #[test]
    fn personal_terms_are_trimmed_deduplicated_and_capped() {
        let out = normalize_terms(vec![
            "  Jan   de Vries ".to_string(),
            "".to_string(),
            "   ".to_string(),
            "jan DE vries".to_string(),
            "Wispr Flow".to_string(),
        ]);
        assert_eq!(out, vec!["Jan de Vries", "Wispr Flow"]);

        let long = "a".repeat(MAX_TERM_CHARS + 20);
        let cut = normalize_terms(vec![long]);
        assert_eq!(cut.len(), 1);
        assert_eq!(cut[0].len(), MAX_TERM_CHARS);

        let many: Vec<String> = (0..MAX_TERMS + 5).map(|i| format!("term{i}")).collect();
        assert_eq!(normalize_terms(many).len(), MAX_TERMS);
    }

    #[test]
    fn live_state_keeps_terms_set_from_settings() {
        let state = LiveState::new();
        assert!(state.terms().is_empty());
        state
            .set_terms(vec!["Whistle".to_string(), "Whistle".to_string()])
            .unwrap();
        assert_eq!(state.terms(), vec!["Whistle"]);
    }

    #[test]
    fn file_transcription_and_live_start_are_mutually_exclusive() {
        let state = LiveState::new();
        state.try_begin_file_job().unwrap();
        assert!(state.can_start_live().is_err());
        assert!(state.try_begin_file_job().is_err());

        state.end_file_job();
        assert!(state.can_start_live().is_ok());

        state.capturing.store(true, Ordering::SeqCst);
        assert!(state.try_begin_file_job().is_err());
        state.capturing.store(false, Ordering::SeqCst);

        state.transcribing.store(true, Ordering::SeqCst);
        assert!(state.try_begin_file_job().is_err());
        state.transcribing.store(false, Ordering::SeqCst);
        assert!(state.try_begin_file_job().is_ok());
    }

    #[test]
    fn should_count_vk_filters_modifiers_locks_and_media_keys() {
        assert!(!should_count_vk(0x14)); // VK_CAPITAL
        assert!(!should_count_vk(0x90)); // VK_NUMLOCK
        assert!(!should_count_vk(0xAF)); // VK_VOLUME_UP
        assert!(!should_count_vk(0x10)); // VK_SHIFT
        assert!(!should_count_vk(VK_PACKET));
        assert!(!should_count_vk(HOTKEY_VK)); // F8 hotkey
        assert!(should_count_vk(0x20)); // VK_SPACE is normal input again
        assert!(should_count_vk(0x41)); // 'A'
        assert!(should_count_vk(0x01)); // VK_LBUTTON
    }

    #[test]
    fn vad_rejects_single_frame_spike_and_adapts_floor_during_hangover() {
        let mut vad = VadTracker::new();

        // Single 30 ms click above threshold must not start an utterance.
        let (_, tr1) = vad.step(0.08, FRAME);
        assert_eq!(tr1, VadTransition::None);
        assert_eq!(vad.state, VadState::Silence);

        // Following quiet frame resets onset_run.
        let (_, tr2) = vad.step(0.001, FRAME);
        assert_eq!(tr2, VadTransition::None);
        assert_eq!(vad.state, VadState::Silence);

        // Sustained 3-frame speech opens the utterance.
        assert_eq!(vad.step(0.08, FRAME).1, VadTransition::None);
        assert_eq!(vad.step(0.08, FRAME).1, VadTransition::None);
        assert_eq!(vad.step(0.08, FRAME).1, VadTransition::UtteranceStarted);
        assert_eq!(vad.state, VadState::Speaking);

        // If ambient noise rises to 0.015 while active, floor adapts upward across frames
        // instead of remaining frozen at 0.001, allowing Hangover/Silence to close cleanly.
        let initial_floor = vad.floor;
        for _ in 0..VAD_FLOOR_WINDOW {
            vad.step(0.015, FRAME);
        }
        assert!(vad.floor > initial_floor * 5.0);
    }

    fn sample_words() -> Vec<WordTimestamp> {
        vec![
            WordTimestamp {
                word: "Hello".to_string(),
                start: 0.0,
                end: 0.4,
                probability: 0.9,
            },
            WordTimestamp {
                word: "world".to_string(),
                start: 0.6,
                end: 0.9,
                probability: 0.9,
            },
            WordTimestamp {
                word: "again".to_string(),
                start: 1.2,
                end: 1.5,
                probability: 0.9,
            },
        ]
    }

    #[test]
    fn confirmed_timed_matches_words_in_order() {
        let words = sample_words();
        let two = vec!["hello".to_string(), "world,".to_string()];
        assert_eq!(
            confirmed_timed(&two, &words),
            Some(vec![("hello".to_string(), 0.4), ("world,".to_string(), 0.9)])
        );
        let one = vec!["again".to_string()];
        assert_eq!(confirmed_timed(&one, &words), Some(vec![("again".to_string(), 1.5)]));
        // A word the model never timed keeps the decode where it is.
        let missing = vec!["missing".to_string()];
        assert_eq!(confirmed_timed(&missing, &words), None);
        assert_eq!(confirmed_timed(&[], &words), None);
    }

    #[test]
    fn strip_context_drops_words_the_overlap_repeats() {
        let ctx = vec!["three".to_string(), "four".to_string()];
        assert_eq!(strip_context("three four five", &ctx), "five");
        assert_eq!(strip_context("Three, FOUR five six", &ctx), "five six");
        // A misread head word still drops the context through its last word.
        assert_eq!(strip_context("four five", &ctx), "five");
        // The last context word missed: keep the words the model gave.
        assert_eq!(strip_context("five six", &ctx), "five six");
        assert_eq!(strip_context("five", &[]), "five");
    }

    #[test]
    fn join_text_keeps_one_space() {
        assert_eq!(join_text("", "a b"), "a b");
        assert_eq!(join_text("a", ""), "a");
        assert_eq!(join_text("a", "b"), "a b");
    }

    #[test]
    fn trim_trailing_silence_keeps_speech_and_a_short_tail() {
        let mut buf = vec![0.2f32; FRAME * 20];
        buf.extend(vec![0.0f32; FRAME * 40]);
        assert_eq!(trim_trailing_silence(&buf), (20 + TRIM_KEEP_FRAMES) * FRAME);

        // A buffer of speech only keeps its full length plus the tail cap.
        let speech = vec![0.2f32; FRAME * 10];
        assert_eq!(trim_trailing_silence(&speech), speech.len());

        // A quiet buffer is returned unchanged, so nothing is cut by accident.
        let quiet = vec![0.0f32; FRAME * 10];
        assert_eq!(trim_trailing_silence(&quiet), quiet.len());
        assert_eq!(last_speech_frame(&quiet, TRIM_RMS), 0);
    }

    #[test]
    fn pause_cut_needs_hangover_a_long_pause_and_enough_audio() {
        assert!(should_cut_at_pause(VadState::Hangover, PAUSE_CUT, MIN_PAUSE_CUT));
        assert!(!should_cut_at_pause(VadState::Speaking, PAUSE_CUT, MIN_PAUSE_CUT));
        assert!(!should_cut_at_pause(VadState::Silence, PAUSE_CUT, MIN_PAUSE_CUT));
        assert!(!should_cut_at_pause(VadState::Hangover, PAUSE_CUT - 1, MIN_PAUSE_CUT));
        assert!(!should_cut_at_pause(VadState::Hangover, PAUSE_CUT, MIN_PAUSE_CUT - 1));
    }

    #[test]
    fn find_low_energy_cut_index_prefers_quiet_valley_in_lookback() {
        let mut buf = vec![0.4f32; FRAME * 10];
        // Insert a quiet valley at frame 7 (indices 7*FRAME .. 8*FRAME).
        let quiet_start = FRAME * 7;
        let quiet_end = FRAME * 8;
        for s in &mut buf[quiet_start..quiet_end] {
            *s = 0.0002;
        }
        let cut = find_low_energy_cut_index(&buf, FRAME * 5, FRAME);
        assert_eq!(cut, quiet_end);
    }

    #[test]
    fn vad_reset_to_silence_clears_hangover_state() {
        let mut vad = VadTracker::new();
        for _ in 0..VAD_ONSET_FRAMES {
            vad.step(0.08, FRAME);
        }
        assert_eq!(vad.state, VadState::Speaking);
        vad.step(0.0005, FRAME);
        assert_eq!(vad.state, VadState::Hangover);
        vad.reset_to_silence();
        assert_eq!(vad.state, VadState::Silence);
        assert_eq!(vad.silence_run, 0);
        assert_eq!(vad.onset_run, 0);
    }

    #[test]
    fn prune_debug_audio_enforces_file_and_byte_caps_and_keeps_non_wavs() {
        let dir = std::env::temp_dir().join(format!("whistle_prune_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        std::fs::write(dir.join("dictation_20260101_000001_000.wav"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("dictation_20260101_000002_000.wav"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("dictation_20260101_000003_000.wav"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("notes.txt"), b"keep me").unwrap();

        // Enforce max 2 files -> oldest (000001) removed.
        let removed = prune_debug_audio(&dir, 2, 10_000);
        assert_eq!(removed, 1);
        assert!(!dir.join("dictation_20260101_000001_000.wav").exists());
        assert!(dir.join("dictation_20260101_000002_000.wav").exists());
        assert!(dir.join("dictation_20260101_000003_000.wav").exists());
        assert!(dir.join("notes.txt").exists());

        // Enforce max 150 bytes -> next oldest (000002) removed, leaving 000003 (100 bytes).
        let removed_bytes = prune_debug_audio(&dir, 10, 150);
        assert_eq!(removed_bytes, 1);
        assert!(!dir.join("dictation_20260101_000002_000.wav").exists());
        assert!(dir.join("dictation_20260101_000003_000.wav").exists());
        assert!(dir.join("notes.txt").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
