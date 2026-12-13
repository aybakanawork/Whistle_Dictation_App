//! Persistent worker client managing `whistle-dictation-app.exe --worker`.
//!
//! Architecture:
//! - Spawns one worker subprocess with `CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS`.
//! - Attaches the worker to a Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`)
//!   so the OS automatically cleans up the worker if the host app crashes or exits abruptly.
//! - Splits process ownership into two independent locks (`io_lock` and `kill_lock`) so
//!   `cancel_active()` can call `TerminateProcess` in ~3 ms without waiting on an in-flight
//!   blocking `stdout` read.

use std::ffi::c_void;
use std::io::{BufReader, BufWriter, Read};
use std::mem::size_of;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::WhistleError;
use crate::cactus_ffi::{LoadTimings, RawTranscript};
use crate::worker_protocol::{
    WorkerRequest, WorkerResponse, read_response, write_request,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
const STDERR_TAIL_LIMIT: usize = 8 * 1024;

#[repr(C)]
#[derive(Default)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    _pad0: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    _pad1: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[repr(C)]
#[derive(Default)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[repr(C)]
#[derive(Default)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<JobObjectBasicLimitInformation>() == 64);
#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<JobObjectExtendedLimitInformation>() == 144);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut c_void;
    fn DuplicateHandle(
        h_source_process_handle: *mut c_void,
        h_source_handle: *mut c_void,
        h_target_process_handle: *mut c_void,
        lp_target_handle: *mut *mut c_void,
        dw_desired_access: u32,
        b_inherit_handle: i32,
        dw_options: u32,
    ) -> i32;
    fn TerminateProcess(h_process: *mut c_void, u_exit_code: u32) -> i32;
    fn CloseHandle(h_object: *mut c_void) -> i32;
    fn CreateJobObjectW(lp_job_attributes: *mut c_void, lp_name: *const u16) -> *mut c_void;
    fn SetInformationJobObject(
        h_job: *mut c_void,
        job_object_information_class: u32,
        lp_job_object_information: *const c_void,
        cb_job_object_information_length: u32,
    ) -> i32;
    fn AssignProcessToJobObject(h_job: *mut c_void, h_process: *mut c_void) -> i32;
    fn GetLastError() -> u32;
}

struct WinJobObject(*mut c_void);

// SAFETY: Win32 kernel HANDLEs are process-wide and safe to send/close from any thread.
unsafe impl Send for WinJobObject {}

impl WinJobObject {
    fn new_kill_on_close() -> Result<Self, String> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null_mut(), std::ptr::null()) };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!("CreateJobObjectW failed (Win32 error {err})"));
        }
        let job = Self(handle);
        let mut info = JobObjectExtendedLimitInformation::default();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                job.0,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                (&info as *const JobObjectExtendedLimitInformation).cast::<c_void>(),
                size_of::<JobObjectExtendedLimitInformation>() as u32,
            )
        };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("SetInformationJobObject failed (Win32 error {err})"));
        }
        Ok(job)
    }

    fn assign(&self, child: &Child) -> Result<(), String> {
        let ok = unsafe { AssignProcessToJobObject(self.0, child.as_raw_handle()) };
        if ok == 0 {
            let err = unsafe { GetLastError() };
            return Err(format!("AssignProcessToJobObject failed (Win32 error {err})"));
        }
        Ok(())
    }
}

impl Drop for WinJobObject {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
            self.0 = std::ptr::null_mut();
        }
    }
}

struct ProcessKillHandle {
    handle: *mut c_void,
    pid: u32,
}

// SAFETY: Duplicated Win32 process HANDLE is safe to send/terminate/close across threads.
unsafe impl Send for ProcessKillHandle {}

impl ProcessKillHandle {
    fn duplicate_from(child: &Child) -> Option<Self> {
        let cur = unsafe { GetCurrentProcess() };
        let mut dup: *mut c_void = std::ptr::null_mut();
        let ok = unsafe {
            DuplicateHandle(
                cur,
                child.as_raw_handle(),
                cur,
                &mut dup,
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                0,
            )
        };
        if ok == 0 || dup.is_null() {
            None
        } else {
            Some(Self {
                handle: dup,
                pid: child.id(),
            })
        }
    }

    fn terminate(&self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = TerminateProcess(self.handle, 1);
            }
        }
    }
}

impl Drop for ProcessKillHandle {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

struct WorkerProcess {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_buf: Arc<Mutex<Vec<u8>>>,
    stderr_thread: Option<JoinHandle<()>>,
    pid: u32,
    _job: Option<WinJobObject>,
}

impl WorkerProcess {
    fn stderr_snapshot(&self) -> String {
        self.stderr_buf
            .lock()
            .map(|b| String::from_utf8_lossy(&b).trim().to_string())
            .unwrap_or_default()
    }

    fn teardown(mut self, send_shutdown: bool) -> String {
        if send_shutdown {
            let _ = write_request(&mut self.stdin, &WorkerRequest::Shutdown, &[]);
            let deadline = Instant::now() + Duration::from_millis(250);
            loop {
                match self.child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    _ => {
                        let _ = self.child.kill();
                        let _ = self.child.wait();
                        break;
                    }
                }
            }
        } else {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let stderr_buf = self.stderr_buf;
        drop(self.stdin);
        drop(self.stdout);
        if let Some(t) = self.stderr_thread.take() {
            let _ = t.join();
        }
        stderr_buf
            .lock()
            .map(|b| String::from_utf8_lossy(&b).trim().to_string())
            .unwrap_or_default()
    }
}

pub struct WorkerClient {
    worker_exe: PathBuf,
    dll_path: PathBuf,
    model_path: PathBuf,
    default_threads: u32,
    io_lock: Mutex<Option<WorkerProcess>>,
    kill_lock: Mutex<Option<ProcessKillHandle>>,
}

impl WorkerClient {
    pub fn new(
        worker_exe: PathBuf,
        dll_path: PathBuf,
        model_path: PathBuf,
        default_threads: u32,
    ) -> Self {
        Self {
            worker_exe,
            dll_path,
            model_path,
            default_threads,
            io_lock: Mutex::new(None),
            kill_lock: Mutex::new(None),
        }
    }

    /// Returns the OS PID of the currently live worker, if spawned.
    pub fn worker_pid(&self) -> Option<u32> {
        self.kill_lock
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|h| h.pid))
    }

    /// Immediately terminates the active worker process (~3 ms) without blocking on `io_lock`.
    /// Safe to call from any thread while another thread is blocked inside `transcribe_cancellable`.
    pub fn cancel_active(&self) -> bool {
        if let Ok(guard) = self.kill_lock.lock() {
            if let Some(ref handle) = *guard {
                handle.terminate();
                return true;
            }
        }
        false
    }

    /// Pre-warms the worker subprocess synchronously (spawns + loads DLL and model once).
    pub fn prewarm(&self) -> Result<LoadTimings, String> {
        let mut slot = self
            .io_lock
            .lock()
            .map_err(|_| "Worker I/O lock poisoned".to_string())?;
        if let Some(ref mut proc) = *slot {
            if matches!(proc.child.try_wait(), Ok(None)) {
                return Ok(LoadTimings {
                    dll_load_ms: 0,
                    model_load_ms: 0,
                });
            }
            self.clear_kill_handle();
            if let Some(dead) = slot.take() {
                let _ = dead.teardown(false);
            }
        }
        let (proc, timings) = self.spawn_and_init()?;
        *slot = Some(proc);
        Ok(timings)
    }

    /// Sends a `Ping` to confirm the live worker is responsive.
    pub fn ping(&self) -> Result<(), String> {
        let mut slot = self
            .io_lock
            .lock()
            .map_err(|_| "Worker I/O lock poisoned".to_string())?;
        let proc = self.ensure_worker_locked(&mut slot)?;
        write_request(&mut proc.stdin, &WorkerRequest::Ping, &[])
            .map_err(|e| format!("worker ping write failed: {e}"))?;
        match read_response(&mut proc.stdout)
            .map_err(|e| format!("worker ping read failed: {e}"))?
        {
            Some(WorkerResponse::Pong) => Ok(()),
            other => Err(format!("unexpected ping response: {other:?}")),
        }
    }

    /// Gracefully shuts down the worker subprocess (used on app exit).
    pub fn shutdown(&self) {
        // Grab io_lock if idle; if busy, terminate first so shutdown never hangs on exit.
        let proc = match self.io_lock.try_lock() {
            Ok(mut slot) => {
                self.clear_kill_handle();
                slot.take()
            }
            Err(_) => {
                self.cancel_active();
                if let Ok(mut slot) = self.io_lock.lock() {
                    self.clear_kill_handle();
                    slot.take()
                } else {
                    None
                }
            }
        };
        if let Some(p) = proc {
            let _ = p.teardown(true);
        }
    }

    /// Transcribes 16 kHz mono `f32` PCM samples using the persistent worker.
    /// Automatically spawns the worker on first call and recovers cleanly after a kill or idle crash.
    pub fn transcribe_cancellable(
        &self,
        pcm: &[f32],
        language: Option<&str>,
        keywords: Option<&str>,
        threads: Option<u32>,
        word_timestamps: bool,
        cancel: Option<&AtomicBool>,
    ) -> Result<(RawTranscript, String), WhistleError> {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(WhistleError::Cancelled);
        }

        let mut slot = self
            .io_lock
            .lock()
            .map_err(|_| WhistleError::Failed("Worker I/O lock poisoned".to_string()))?;

        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err(WhistleError::Cancelled);
        }

        let req = WorkerRequest::Transcribe {
            language: language.map(str::to_string),
            keywords: keywords.map(str::to_string),
            threads,
            word_timestamps,
        };

        // Allow one transparent respawn if a previously-idle worker died before receiving this request.
        for attempt in 0..2 {
            let proc = self
                .ensure_worker_locked(&mut slot)
                .map_err(WhistleError::Failed)?;

            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                return Err(WhistleError::Cancelled);
            }

            if let Err(write_err) = write_request(&mut proc.stdin, &req, pcm) {
                let stderr = self.drop_dead_worker_locked(&mut slot);
                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                    return Err(WhistleError::Cancelled);
                }
                if attempt == 0 {
                    continue;
                }
                return Err(WhistleError::Failed(format!(
                    "Failed writing to transcription worker: {write_err}{}",
                    format_stderr(&stderr)
                )));
            }

            match read_response(&mut proc.stdout) {
                Ok(Some(WorkerResponse::Transcript {
                    raw_json,
                    text,
                    language,
                    ttft_ms,
                    decode_tps,
                    words,
                })) => {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err(WhistleError::Cancelled);
                    }
                    let stderr = proc.stderr_snapshot();
                    return Ok((
                        RawTranscript {
                            raw_json,
                            text,
                            language,
                            ttft_ms,
                            decode_tps,
                            words,
                        },
                        stderr,
                    ));
                }
                Ok(Some(WorkerResponse::Error { message })) => {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err(WhistleError::Cancelled);
                    }
                    return Err(WhistleError::Failed(message));
                }
                Ok(Some(other)) => {
                    let stderr = self.drop_dead_worker_locked(&mut slot);
                    return Err(WhistleError::Failed(format!(
                        "Unexpected worker response: {other:?}{}",
                        format_stderr(&stderr)
                    )));
                }
                Ok(None) => {
                    let stderr = self.drop_dead_worker_locked(&mut slot);
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err(WhistleError::Cancelled);
                    }
                    return Err(WhistleError::Failed(format!(
                        "Transcription worker exited unexpectedly during decode{}",
                        format_stderr(&stderr)
                    )));
                }
                Err(read_err) => {
                    let stderr = self.drop_dead_worker_locked(&mut slot);
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err(WhistleError::Cancelled);
                    }
                    return Err(WhistleError::Failed(format!(
                        "Transcription worker pipe failed: {read_err}{}",
                        format_stderr(&stderr)
                    )));
                }
            }
        }

        Err(WhistleError::Failed(
            "Transcription worker failed after restart attempt".to_string(),
        ))
    }

    fn clear_kill_handle(&self) {
        if let Ok(mut guard) = self.kill_lock.lock() {
            *guard = None;
        }
    }

    fn drop_dead_worker_locked(&self, slot: &mut Option<WorkerProcess>) -> String {
        self.clear_kill_handle();
        if let Some(dead) = slot.take() {
            dead.teardown(false)
        } else {
            String::new()
        }
    }

    fn ensure_worker_locked<'a>(
        &self,
        slot: &'a mut Option<WorkerProcess>,
    ) -> Result<&'a mut WorkerProcess, String> {
        if let Some(ref mut existing) = *slot {
            match existing.child.try_wait() {
                Ok(None) => return Ok(slot.as_mut().unwrap()),
                Ok(Some(_)) | Err(_) => {
                    let _ = self.drop_dead_worker_locked(slot);
                }
            }
        }
        let (proc, _timings) = self.spawn_and_init()?;
        *slot = Some(proc);
        Ok(slot.as_mut().unwrap())
    }

    fn spawn_and_init(&self) -> Result<(WorkerProcess, LoadTimings), String> {
        if !self.dll_path.is_file() {
            return Err(format!(
                "Missing Cactus runtime library: {}",
                self.dll_path.display()
            ));
        }
        if !self.model_path.is_file() {
            return Err(format!(
                "Missing Whistle model file: {}",
                self.model_path.display()
            ));
        }

        let job = match WinJobObject::new_kill_on_close() {
            Ok(j) => Some(j),
            Err(e) => {
                eprintln!("[whistle-worker] warning: {e}");
                None
            }
        };

        let mut cmd = Command::new(&self.worker_exe);
        cmd.arg("--worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS);

        let mut child = cmd.spawn().map_err(|e| {
            format!(
                "Failed to spawn transcription worker ({}): {e}",
                self.worker_exe.display()
            )
        })?;

        if let Some(ref j) = job {
            if let Err(e) = j.assign(&child) {
                eprintln!("[whistle-worker] warning: {e}");
            }
        }

        let pid = child.id();
        let kill_handle = ProcessKillHandle::duplicate_from(&child);
        if let Ok(mut guard) = self.kill_lock.lock() {
            *guard = kill_handle;
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "Worker stdin pipe unavailable".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "Worker stdout pipe unavailable".to_string())?;
        let stderr = child.stderr.take();

        let stderr_buf = Arc::new(Mutex::new(Vec::<u8>::new()));
        let stderr_buf_clone = stderr_buf.clone();
        let stderr_thread = Some(thread::spawn(move || {
            if let Some(mut reader) = stderr {
                let mut chunk = [0u8; 2048];
                while let Ok(n) = reader.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    if let Ok(mut buf) = stderr_buf_clone.lock() {
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.len() > STDERR_TAIL_LIMIT {
                            let excess = buf.len() - STDERR_TAIL_LIMIT;
                            buf.drain(..excess);
                        }
                    }
                }
            }
        }));

        let mut proc = WorkerProcess {
            child,
            stdin: BufWriter::with_capacity(64 * 1024, stdin),
            stdout: BufReader::with_capacity(64 * 1024, stdout),
            stderr_buf,
            stderr_thread,
            pid,
            _job: job,
        };

        let init_req = WorkerRequest::Init {
            dll_path: self.dll_path.to_string_lossy().into_owned(),
            model_path: self.model_path.to_string_lossy().into_owned(),
            threads: self.default_threads,
        };
        if let Err(e) = write_request(&mut proc.stdin, &init_req, &[]) {
            self.clear_kill_handle();
            let stderr_text = proc.teardown(false);
            return Err(format!(
                "Worker Init write failed: {e}{}",
                format_stderr(&stderr_text)
            ));
        }

        match read_response(&mut proc.stdout) {
            Ok(Some(WorkerResponse::Ready {
                dll_load_ms,
                model_load_ms,
            })) => {
                eprintln!(
                    "[whistle-worker] ready pid={} dll_load_ms={} model_load_ms={}",
                    proc.pid, dll_load_ms, model_load_ms
                );
                Ok((
                    proc,
                    LoadTimings {
                        dll_load_ms,
                        model_load_ms,
                    },
                ))
            }
            Ok(Some(WorkerResponse::Error { message })) => {
                self.clear_kill_handle();
                let stderr_text = proc.teardown(false);
                Err(format!(
                    "Worker Init failed: {message}{}",
                    format_stderr(&stderr_text)
                ))
            }
            Ok(other) => {
                self.clear_kill_handle();
                let stderr_text = proc.teardown(false);
                Err(format!(
                    "Unexpected worker Init response: {other:?}{}",
                    format_stderr(&stderr_text)
                ))
            }
            Err(e) => {
                self.clear_kill_handle();
                let stderr_text = proc.teardown(false);
                Err(format!(
                    "Worker Init handshake failed: {e}{}",
                    format_stderr(&stderr_text)
                ))
            }
        }
    }
}

impl Drop for WorkerClient {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn format_stderr(stderr: &str) -> String {
    if stderr.is_empty() {
        String::new()
    } else {
        format!("\n{stderr}")
    }
}
