//! Dynamic Win32 FFI wrapper around Cactus's prebuilt `libcactus.dll`.
//!
//! Uses direct `kernel32` declarations (`LoadLibraryW` / `GetProcAddress` / `FreeLibrary`)
//! so no extra crates or C++ toolchains are required.
//!
//! NOTE: `libcactus.dll` maintains process-global model state. In production this wrapper
//! runs exclusively inside the single-threaded `--worker` subprocess.

use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};

const MIN_OUT_CAPACITY: usize = 1 << 18; // 256 KiB (matches cactus python runtime)
const OUT_BYTES_PER_SECOND: usize = 4_096;
const SAMPLE_RATE: usize = 16_000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn FreeLibrary(h_module: *mut c_void) -> i32;
    fn GetLastError() -> u32;
}

type CactusLoadFn = unsafe extern "C" fn(cact: *const u8, n: u64) -> c_int;
type CactusLastErrorFn = unsafe extern "C" fn() -> *const c_char;
type CactusSetThreadsFn = unsafe extern "C" fn(threads: c_int);
type CactusResetFn = unsafe extern "C" fn();
type CactusTranscribeFn = unsafe extern "C" fn(
    pcm: *const f32,
    samples: c_int,
    language: *const c_char,
    keywords: *const c_char,
    word_timestamps: c_int,
    out: *mut c_char,
    out_capacity: c_int,
) -> c_int;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WordTimestamp {
    pub word: String,
    pub start: f64,
    pub end: f64,
    #[serde(default)]
    pub probability: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawTranscript {
    pub raw_json: String,
    pub text: String,
    pub language: String,
    pub ttft_ms: f64,
    pub decode_tps: f64,
    #[serde(default)]
    pub words: Vec<WordTimestamp>,
}

#[derive(Debug, Clone, Copy)]
pub struct LoadTimings {
    pub dll_load_ms: u64,
    pub model_load_ms: u64,
}

#[derive(Deserialize)]
struct CactusJsonOutput {
    #[serde(default)]
    text: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    ttft_ms: f64,
    #[serde(default)]
    decode_tps: f64,
    #[serde(default)]
    words: Vec<WordTimestamp>,
}

struct DllHandle(*mut c_void);

impl Drop for DllHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = FreeLibrary(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

pub struct CactusEngine {
    _dll: DllHandle,
    fn_load: CactusLoadFn,
    fn_last_error: CactusLastErrorFn,
    fn_set_threads: CactusSetThreadsFn,
    fn_reset: CactusResetFn,
    fn_transcribe: CactusTranscribeFn,
    current_threads: Option<u32>,
    out_buf: Vec<u8>,
}

fn to_wide_null(path: &Path) -> Vec<u16> {
    let os: &OsStr = path.as_os_str();
    os.encode_wide().chain(std::iter::once(0)).collect()
}

unsafe fn load_symbol<T: Copy>(handle: *mut c_void, name: &[u8]) -> Result<T, String> {
    debug_assert!(name.ends_with(b"\0"));
    let ptr = unsafe { GetProcAddress(handle, name.as_ptr() as *const c_char) };
    if ptr.is_null() {
        let code = unsafe { GetLastError() };
        let sym = String::from_utf8_lossy(&name[..name.len().saturating_sub(1)]);
        return Err(format!(
            "libcactus.dll is missing required symbol '{sym}' (Win32 error {code})"
        ));
    }
    Ok(unsafe { std::mem::transmute_copy(&ptr) })
}

impl CactusEngine {
    /// Loads `libcactus.dll`, binds the Cactus 4 C ABI, configures worker threads, and loads `model_path` once.
    pub fn load(
        dll_path: &Path,
        model_path: &Path,
        threads: u32,
    ) -> Result<(Self, LoadTimings), String> {
        let t_dll = Instant::now();
        let wide = to_wide_null(dll_path);
        let raw_handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if raw_handle.is_null() {
            let code = unsafe { GetLastError() };
            return Err(format!(
                "Failed to load {} (Win32 error {code})",
                dll_path.display()
            ));
        }
        let dll = DllHandle(raw_handle);

        let fn_load: CactusLoadFn = unsafe { load_symbol(dll.0, b"cactus_load\0") }?;
        let fn_last_error: CactusLastErrorFn =
            unsafe { load_symbol(dll.0, b"cactus_last_error\0") }?;
        let fn_set_threads: CactusSetThreadsFn =
            unsafe { load_symbol(dll.0, b"cactus_set_threads\0") }?;
        let fn_reset: CactusResetFn = unsafe { load_symbol(dll.0, b"cactus_reset\0") }?;
        let fn_transcribe: CactusTranscribeFn =
            unsafe { load_symbol(dll.0, b"cactus_transcribe\0") }?;
        let dll_load_ms = t_dll.elapsed().as_millis() as u64;

        let mut engine = Self {
            _dll: dll,
            fn_load,
            fn_last_error,
            fn_set_threads,
            fn_reset,
            fn_transcribe,
            current_threads: None,
            out_buf: vec![0u8; MIN_OUT_CAPACITY],
        };

        engine.set_threads(threads);

        let t_model = Instant::now();
        let model_bytes = std::fs::read(model_path)
            .map_err(|e| format!("Failed to read model {}: {e}", model_path.display()))?;
        if model_bytes.is_empty() {
            return Err(format!("Model file {} is empty", model_path.display()));
        }
        let rc = unsafe { (engine.fn_load)(model_bytes.as_ptr(), model_bytes.len() as u64) };
        if rc < 0 {
            return Err(format!(
                "cactus_load failed for {}: {}",
                model_path.display(),
                engine.last_error()
            ));
        }
        let model_load_ms = t_model.elapsed().as_millis() as u64;

        Ok((
            engine,
            LoadTimings {
                dll_load_ms,
                model_load_ms,
            },
        ))
    }

    pub fn last_error(&self) -> String {
        let ptr = unsafe { (self.fn_last_error)() };
        if ptr.is_null() {
            return "unknown Cactus error".to_string();
        }
        unsafe { CStr::from_ptr(ptr) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn set_threads(&mut self, threads: u32) {
        if self.current_threads == Some(threads) {
            return;
        }
        let clamped = threads.min(i32::MAX as u32) as c_int;
        unsafe { (self.fn_set_threads)(clamped) };
        self.current_threads = Some(threads);
    }

    #[allow(dead_code)]
    pub fn reset(&mut self) {
        unsafe { (self.fn_reset)() };
    }

    /// Transcribes 16 kHz mono float32 PCM samples in `[-1.0, 1.0]` using the already-loaded model.
    pub fn transcribe(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
        keywords: Option<&str>,
        word_timestamps: bool,
    ) -> Result<RawTranscript, String> {
        if pcm.is_empty() {
            return Ok(RawTranscript {
                raw_json: r#"{"text":"","language":"","ttft_ms":0.0,"decode_tps":0.0}"#.to_string(),
                text: String::new(),
                language: String::new(),
                ttft_ms: 0.0,
                decode_tps: 0.0,
                words: Vec::new(),
            });
        }
        if pcm.len() > i32::MAX as usize {
            return Err(format!("Audio buffer too large ({} samples)", pcm.len()));
        }

        let lang_c = match language.filter(|s| !s.is_empty()) {
            Some(s) => Some(
                CString::new(s)
                    .map_err(|_| "Language string contains interior NUL byte".to_string())?,
            ),
            None => None,
        };
        let kw_c = match keywords.filter(|s| !s.is_empty()) {
            Some(s) => Some(
                CString::new(s)
                    .map_err(|_| "Keywords string contains interior NUL byte".to_string())?,
            ),
            None => None,
        };

        let seconds = (pcm.len() / SAMPLE_RATE).saturating_add(1);
        let needed = MIN_OUT_CAPACITY
            .max(seconds.saturating_mul(OUT_BYTES_PER_SECOND))
            .min(i32::MAX as usize);
        if self.out_buf.len() < needed {
            self.out_buf.resize(needed, 0);
        }
        self.out_buf[0] = 0;

        let lang_ptr = lang_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());
        let kw_ptr = kw_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr());

        let rc = unsafe {
            (self.fn_transcribe)(
                pcm.as_ptr(),
                pcm.len() as c_int,
                lang_ptr,
                kw_ptr,
                i32::from(word_timestamps),
                self.out_buf.as_mut_ptr() as *mut c_char,
                self.out_buf.len() as c_int,
            )
        };
        if rc < 0 {
            return Err(format!("cactus_transcribe failed: {}", self.last_error()));
        }

        let nul_pos = self
            .out_buf
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.out_buf.len());
        let raw_json = String::from_utf8_lossy(&self.out_buf[..nul_pos])
            .trim()
            .to_string();

        let parsed: CactusJsonOutput = serde_json::from_str(&raw_json)
            .map_err(|e| format!("Failed to parse libcactus JSON output: {e}\n{raw_json}"))?;

        Ok(RawTranscript {
            raw_json,
            text: parsed.text.trim().to_string(),
            language: parsed.language,
            ttft_ms: parsed.ttft_ms,
            decode_tps: parsed.decode_tps,
            words: parsed.words,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Mutex;

    // Serialize real-DLL tests because libcactus.dll holds process-global state.
    static FFI_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn vendor_paths() -> (PathBuf, PathBuf, PathBuf) {
        let base = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let dll = base.join("vendor").join("cactus").join("libcactus.dll");
        let model = base.join("vendor").join("cactus").join("whistle.cact");
        let wav = base.join("fixtures").join("test_16k_mono.wav");
        (dll, model, wav)
    }

    #[test]
    fn missing_dll_returns_clean_error() {
        let err = CactusEngine::load(
            Path::new("C:/nonexistent/path/libcactus.dll"),
            Path::new("C:/nonexistent/path/whistle.cact"),
            2,
        )
        .err()
        .expect("missing DLL should error");
        assert!(err.contains("Failed to load"), "unexpected err: {err}");
    }

    #[test]
    fn corrupt_model_returns_cactus_error_cleanly() {
        let _guard = FFI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (dll, _, _) = vendor_paths();
        let bad_model = std::env::temp_dir().join(format!(
            "whistle_corrupt_model_{}.cact",
            std::process::id()
        ));
        std::fs::write(&bad_model, b"not a valid cact model file").unwrap();

        let err = CactusEngine::load(&dll, &bad_model, 2)
            .err()
            .expect("corrupt model should error");
        let _ = std::fs::remove_file(&bad_model);
        assert!(err.contains("cactus_load failed"), "unexpected err: {err}");
    }

    #[test]
    fn real_dll_transcribes_fixture_repeatedly_with_timestamps_silence_and_thread_changes() {
        let _guard = FFI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (dll, model, wav) = vendor_paths();
        assert!(dll.is_file(), "missing {}", dll.display());
        assert!(model.is_file(), "missing {}", model.display());
        assert!(wav.is_file(), "missing {}", wav.display());

        let (mut engine, timings) = CactusEngine::load(&dll, &model, 2).expect("load engine");
        assert!(timings.dll_load_ms < 10_000);
        assert!(timings.model_load_ms < 10_000);

        // Decode fixture WAV to 16 kHz mono f32.
        let info = crate::read_wav_info(&wav).expect("wav info");
        let pcm = crate::decode_wav_to_mono_f32(&wav, &info).expect("decode wav");
        assert!(!pcm.is_empty());

        // 1. Empty PCM short-circuit returns clean empty transcript.
        let empty = engine.transcribe(&[], None, None, false).expect("empty pcm");
        assert_eq!(empty.text, "");

        // 2. 0.2 s silence returns empty text without error.
        let silence = vec![0.0f32; 3_200];
        let silent = engine
            .transcribe(&silence, None, None, false)
            .expect("silence");
        assert_eq!(silent.text, "");

        // 3. Repeated calls reuse loaded model without reloading.
        for run in 0..2 {
            let res = engine
                .transcribe(&pcm, Some("en"), None, false)
                .expect("transcribe fixture");
            assert!(
                res.text.to_lowercase().contains("quick brown fox"),
                "run {run}: unexpected transcript {:?}",
                res.text
            );
            assert_eq!(res.language, "en");
            assert!(res.words.is_empty());
        }

        // 4. word_timestamps = true populates monotonic word timestamps.
        let ts = engine
            .transcribe(&pcm, Some("en"), None, true)
            .expect("word timestamps");
        assert!(ts.text.to_lowercase().contains("quick brown fox"));
        assert!(ts.words.len() >= 8, "expected >= 8 words, got {:?}", ts.words);
        for w in &ts.words {
            assert!(w.start <= w.end, "non-monotonic word timestamp: {w:?}");
            assert!(w.probability >= 0.0 && w.probability <= 1.0);
        }

        // 5. Thread-count switching works cleanly.
        engine.set_threads(4);
        let res4 = engine
            .transcribe(&pcm, None, None, false)
            .expect("transcribe with 4 threads");
        assert!(res4.text.to_lowercase().contains("quick brown fox"));
        engine.set_threads(2);
    }
}
