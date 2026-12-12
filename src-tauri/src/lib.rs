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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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
        if candidate.join("cactus.exe").is_file() && candidate.join("whistle.cact").is_file() {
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

// Whistle's native target WAV format; other PCM/float WAVs (and non-WAV files if ffmpeg is on PATH) are converted into a temp file.
const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const REQUIRED_RATE: u32 = 16_000;
const REQUIRED_CHANNELS: u16 = 1;
const REQUIRED_BITS: u16 = 16;

static TEMP_AUDIO_SEQ: AtomicU64 = AtomicU64::new(0);

// Languages cactus.exe --audio-language accepts for Whistle. "auto" is handled by the UI by omitting the flag.
const WHISTLE_LANGUAGES: [&str; 7] = ["en", "de", "fr", "es", "it", "nl", "pl"];

pub(crate) fn validate_language(language: Option<&str>) -> Result<(), String> {
    if let Some(lang) = language {
        if !WHISTLE_LANGUAGES.contains(&lang) {
            return Err(format!("Unsupported language code: {lang}."));
        }
    }
    Ok(())
}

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

struct PreparedAudio {
    path: PathBuf,
    temp: bool,
}

impl Drop for PreparedAudio {
    fn drop(&mut self) {
        if self.temp {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn next_temp_wav_path() -> PathBuf {
    let seq = TEMP_AUDIO_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("whistle_file_{}_{}.wav", std::process::id(), seq))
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

fn resample_to_16k_i16(mono: &[f32], in_rate: u32) -> Result<Vec<i16>, String> {
    if mono.is_empty() {
        return Ok(Vec::new());
    }
    let resampled: Vec<f32> = if in_rate == REQUIRED_RATE {
        mono.to_vec()
    } else {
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
        out16[start..stop].to_vec()
    };

    Ok(resampled.iter().map(|&s| f32_to_i16(s)).collect())
}

/// Ensures the file is 16 kHz mono 16-bit PCM WAV for cactus.exe, converting into a temp WAV if needed.
fn prepare_audio_for_whistle(audio: &Path) -> Result<PreparedAudio, String> {
    let is_wav = audio
        .extension()
        .is_some_and(|x| x.eq_ignore_ascii_case("wav"));

    if is_wav {
        let info = read_wav_info(audio)?;
        if info.tag == WAVE_FORMAT_PCM
            && info.channels == REQUIRED_CHANNELS
            && info.rate == REQUIRED_RATE
            && info.bits == REQUIRED_BITS
        {
            return Ok(PreparedAudio {
                path: audio.to_path_buf(),
                temp: false,
            });
        }
        let mono = decode_wav_to_mono_f32(audio, &info)?;
        let samples = resample_to_16k_i16(&mono, info.rate)?;
        let temp_path = next_temp_wav_path();
        live::write_wav16(&temp_path, &samples)?;
        return Ok(PreparedAudio {
            path: temp_path,
            temp: true,
        });
    }

    let temp_path = next_temp_wav_path();
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-y", "-v", "error", "-i"])
        .arg(audio)
        .args(["-ar", "16000", "-ac", "1", "-f", "wav", "-c:a", "pcm_s16le"])
        .arg(&temp_path)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => Ok(PreparedAudio {
            path: temp_path,
            temp: true,
        }),
        Ok(out) => {
            let _ = std::fs::remove_file(&temp_path);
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
    vendor_dir: &Path,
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
    validate_language(language).map_err(WhistleError::Failed)?;

    let mut cmd = Command::new(vendor_dir.join("cactus.exe"));
    cmd.arg("--model")
        .arg(vendor_dir.join("whistle.cact"))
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
    vendor_dir: &Path,
    audio: &Path,
    language: Option<&str>,
    threads: Option<u32>,
    allow_commas: bool,
) -> Result<TranscriptResult, String> {
    match run_whistle_cancellable(vendor_dir, audio, language, threads, allow_commas, None, None) {
        Ok(res) => Ok(res),
        Err(WhistleError::Cancelled) => Err("cactus.exe run was cancelled.".to_string()),
        Err(WhistleError::Failed(msg)) => Err(msg),
    }
}

struct FileJobGuard<'a>(&'a live::LiveState);

impl Drop for FileJobGuard<'_> {
    fn drop(&mut self) {
        self.0.end_file_job();
    }
}

/// Runs the Cactus native runner on the fixture clip.
/// ponytail: no timeout yet. Add one if the runner can hang on bad input.
#[tauri::command]
async fn transcribe_fixture(app: AppHandle) -> Result<TranscriptResult, String> {
    let allow_commas = live::commas_enabled(&app);
    let vendor_dir = resolve_vendor_dir(&app);
    let fixture_wav = resolve_fixture_wav(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<live::LiveState>();
        state.try_begin_file_job()?;
        let _guard = FileJobGuard(&state);
        run_whistle(&vendor_dir, &fixture_wav, None, None, allow_commas)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Prepares a user-picked audio file (converting to 16 kHz mono 16-bit WAV if needed), then transcribes it with Whistle.
#[tauri::command]
async fn transcribe_audio_file(
    app: AppHandle,
    path: String,
    language: Option<String>,
) -> Result<TranscriptResult, String> {
    let allow_commas = live::commas_enabled(&app);
    let vendor_dir = resolve_vendor_dir(&app);
    tauri::async_runtime::spawn_blocking(move || {
        validate_language(language.as_deref())?;
        let state = app.state::<live::LiveState>();
        state.try_begin_file_job()?;
        let _guard = FileJobGuard(&state);
        let audio = PathBuf::from(&path);
        let prepared = prepare_audio_for_whistle(&audio)?;
        run_whistle(&vendor_dir, &prepared.path, language.as_deref(), None, allow_commas)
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
            live::live_set_language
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
        std::fs::write(res_vendor.join("cactus.exe"), b"").unwrap();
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
}
