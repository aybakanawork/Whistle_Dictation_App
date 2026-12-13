//! End-to-end integration tests for the persistent `--worker` subprocess (`Option B`).
//!
//! Exercises the real compiled `whistle-dictation-app.exe --worker` binary with the real
//! `libcactus.dll` and `whistle.cact` weights:
//! - Warm single-PID reuse across repeated calls
//! - BELOW_NORMAL_PRIORITY_CLASS verification
//! - ~3 ms mid-decode hard-cancel via `cancel_active()`
//! - Post-cancel automatic worker respawn and recovery
//! - Transparent recovery after unexpected idle worker crash
//! - Windows Job Object / shutdown clean termination (no orphan worker process)

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use whistle_dictation_app_lib::worker_client::WorkerClient;
use whistle_dictation_app_lib::WhistleError;

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_TERMINATE: u32 = 0x0001;
const SYNCHRONIZE: u32 = 0x0010_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
const STILL_ACTIVE: u32 = 259;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> *mut c_void;
    fn GetPriorityClass(h_process: *mut c_void) -> u32;
    fn GetExitCodeProcess(h_process: *mut c_void, lp_exit_code: *mut u32) -> i32;
    fn TerminateProcess(h_process: *mut c_void, u_exit_code: u32) -> i32;
    fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
}

fn fixture_paths() -> (PathBuf, PathBuf, PathBuf, PathBuf) {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let worker_exe = PathBuf::from(env!("CARGO_BIN_EXE_whistle-dictation-app"));
    let dll = manifest.join("vendor").join("cactus").join("libcactus.dll");
    let model = manifest.join("vendor").join("cactus").join("whistle.cact");
    let wav = manifest.join("fixtures").join("test_16k_mono.wav");
    (worker_exe, dll, model, wav)
}

fn load_fixture_pcm(wav: &PathBuf) -> Vec<f32> {
    whistle_dictation_app_lib::load_wav_to_16k_mono_f32(wav).expect("decode fixture wav")
}

fn process_priority_class(pid: u32) -> Option<u32> {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return None;
    }
    let prio = unsafe { GetPriorityClass(h) };
    unsafe {
        let _ = CloseHandle(h);
    }
    (prio != 0).then_some(prio)
}

fn is_process_alive(pid: u32) -> bool {
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if h.is_null() {
        return false;
    }
    let mut code = 0u32;
    let ok = unsafe { GetExitCodeProcess(h, &mut code) };
    unsafe {
        let _ = CloseHandle(h);
    }
    ok != 0 && code == STILL_ACTIVE
}

fn externally_kill_pid(pid: u32) {
    let h = unsafe { OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, 0, pid) };
    assert!(!h.is_null(), "OpenProcess failed for pid {pid}");
    unsafe {
        let _ = TerminateProcess(h, 99);
        let _ = WaitForSingleObject(h, 2_000);
        let _ = CloseHandle(h);
    }
}

#[test]
fn persistent_worker_reuses_pid_sets_low_priority_recovers_from_crash_and_cancels_fast() {
    let (worker_exe, dll, model, wav) = fixture_paths();
    let pcm = load_fixture_pcm(&wav);
    let client = Arc::new(WorkerClient::new(worker_exe, dll, model, 2));

    // 1. Prewarm spawns worker once and sets BELOW_NORMAL_PRIORITY_CLASS.
    let timings = client.prewarm().expect("prewarm worker");
    eprintln!(
        "[integration] prewarm dll={}ms model={}ms",
        timings.dll_load_ms, timings.model_load_ms
    );
    let pid1 = client.worker_pid().expect("worker pid after prewarm");
    assert!(is_process_alive(pid1));
    assert_eq!(
        process_priority_class(pid1),
        Some(BELOW_NORMAL_PRIORITY_CLASS),
        "worker must run at BELOW_NORMAL_PRIORITY_CLASS to protect WASAPI capture"
    );
    client.ping().expect("ping live worker");

    // 2. Three consecutive transcriptions reuse the exact same worker PID.
    let short_pcm = &pcm[..pcm.len().min(48_000)]; // ~3 s
    for run in 0..3 {
        let t0 = Instant::now();
        let (res, _stderr) = client
            .transcribe_cancellable(short_pcm, Some("en"), None, Some(2), run == 2, None)
            .expect("warm transcribe");
        let elapsed_ms = t0.elapsed().as_millis();
        eprintln!(
            "[integration] warm run {run}: {elapsed_ms} ms text={:?} words={}",
            res.text,
            res.words.len()
        );
        assert!(
            res.text.to_lowercase().contains("whistle"),
            "unexpected warm transcript: {:?}",
            res.text
        );
        assert_eq!(client.worker_pid(), Some(pid1), "worker PID must stay constant");
        if run == 2 {
            assert!(!res.words.is_empty(), "expected word timestamps on run 2");
        }
    }

    // 3. Unexpected idle crash recovery: externally kill worker, next transcribe transparently respawns.
    externally_kill_pid(pid1);
    assert!(!is_process_alive(pid1));

    let (recovered, _) = client
        .transcribe_cancellable(short_pcm, Some("en"), None, Some(2), false, None)
        .expect("transcribe after idle crash should auto-recover");
    assert!(recovered.text.to_lowercase().contains("whistle"));
    let pid2 = client.worker_pid().expect("new pid after recovery");
    assert_ne!(pid2, pid1, "recovered worker should have a fresh PID");
    assert!(is_process_alive(pid2));

    // 4. Hard-cancel latency test: start a ~16 s decode (takes ~5 s uncancelled), cancel at 150 ms.
    let mut long_pcm = Vec::with_capacity(pcm.len() * 3);
    for _ in 0..3 {
        long_pcm.extend_from_slice(&pcm);
    }
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let client_for_decode = client.clone();
    let cancel_for_decode = cancel_flag.clone();
    let decode_handle = thread::spawn(move || {
        client_for_decode.transcribe_cancellable(
            &long_pcm,
            Some("en"),
            None,
            Some(2),
            false,
            Some(&cancel_for_decode),
        )
    });

    thread::sleep(Duration::from_millis(150));
    let cancel_started = Instant::now();
    cancel_flag.store(true, Ordering::SeqCst);
    assert!(
        client.cancel_active(),
        "cancel_active should find and terminate active worker"
    );

    let decode_res = decode_handle.join().expect("decode thread joined");
    let cancel_ms = cancel_started.elapsed().as_millis();
    eprintln!("[integration] hard-cancel completed in {cancel_ms} ms");
    assert!(
        matches!(decode_res, Err(WhistleError::Cancelled)),
        "expected Cancelled, got {decode_res:?}"
    );
    assert!(
        cancel_ms < 250,
        "hard-cancel took {cancel_ms} ms (expected < 250 ms)"
    );
    assert!(!is_process_alive(pid2));

    // 5. Post-cancel recovery: next transcription spawns a fresh worker and succeeds.
    let (after_cancel, _) = client
        .transcribe_cancellable(&pcm, Some("en"), None, Some(2), false, None)
        .expect("post-cancel transcribe must recover automatically");
    assert!(after_cancel.text.to_lowercase().contains("quick brown fox"));
    let pid3 = client.worker_pid().expect("fresh pid after cancel");
    assert_ne!(pid3, pid2);

    // 6. Clean shutdown leaves zero orphan processes.
    client.shutdown();
    let deadline = Instant::now() + Duration::from_secs(2);
    while is_process_alive(pid3) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!is_process_alive(pid3), "worker pid {pid3} still alive after shutdown");
}
