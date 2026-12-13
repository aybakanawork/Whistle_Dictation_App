//! Persistent `--worker` subprocess loop.
//!
//! Runs inside `whistle-dictation-app.exe --worker`, loads `libcactus.dll` and `whistle.cact`
//! once on `Init`, and serves length-prefixed `Transcribe` requests over `stdin`/`stdout`.
//! Before loading the DLL, `stdout` (both Win32 handle and C fd 1) is redirected to `stderr`
//! so any stray C++ prints can never corrupt the binary protocol stream.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use crate::cactus_ffi::{CactusEngine, LoadTimings, RawTranscript};
use crate::worker_protocol::{
    WorkerRequest, WorkerResponse, read_request, write_response,
};

pub trait TranscribeBackend {
    fn set_threads(&mut self, threads: u32);
    fn transcribe(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
        keywords: Option<&str>,
        word_timestamps: bool,
    ) -> Result<RawTranscript, String>;
}

impl TranscribeBackend for CactusEngine {
    fn set_threads(&mut self, threads: u32) {
        CactusEngine::set_threads(self, threads);
    }

    fn transcribe(
        &mut self,
        pcm: &[f32],
        language: Option<&str>,
        keywords: Option<&str>,
        word_timestamps: bool,
    ) -> Result<RawTranscript, String> {
        CactusEngine::transcribe(self, pcm, language, keywords, word_timestamps)
    }
}

pub fn serve_loop<R, W, B, F>(
    reader: &mut R,
    writer: &mut W,
    mut load_backend: F,
) -> io::Result<()>
where
    R: Read,
    W: Write,
    B: TranscribeBackend,
    F: FnMut(&Path, &Path, u32) -> Result<(B, LoadTimings), String>,
{
    let mut backend: Option<B> = None;

    while let Some((req, pcm)) = read_request(reader)? {
        match req {
            WorkerRequest::Ping => {
                write_response(writer, &WorkerResponse::Pong)?;
            }
            WorkerRequest::Shutdown => {
                write_response(writer, &WorkerResponse::ShutdownAck)?;
                break;
            }
            WorkerRequest::Init {
                dll_path,
                model_path,
                threads,
            } => {
                match load_backend(Path::new(&dll_path), Path::new(&model_path), threads) {
                    Ok((b, timings)) => {
                        backend = Some(b);
                        write_response(
                            writer,
                            &WorkerResponse::Ready {
                                dll_load_ms: timings.dll_load_ms,
                                model_load_ms: timings.model_load_ms,
                            },
                        )?;
                    }
                    Err(message) => {
                        write_response(writer, &WorkerResponse::Error { message })?;
                    }
                }
            }
            WorkerRequest::Transcribe {
                language,
                keywords,
                threads,
                word_timestamps,
            } => {
                let Some(engine) = backend.as_mut() else {
                    write_response(
                        writer,
                        &WorkerResponse::Error {
                            message: "Worker is not initialized; send Init first.".to_string(),
                        },
                    )?;
                    continue;
                };
                if let Some(n) = threads {
                    engine.set_threads(n);
                }
                match engine.transcribe(
                    &pcm,
                    language.as_deref(),
                    keywords.as_deref(),
                    word_timestamps,
                ) {
                    Ok(raw) => {
                        write_response(
                            writer,
                            &WorkerResponse::Transcript {
                                raw_json: raw.raw_json,
                                text: raw.text,
                                language: raw.language,
                                ttft_ms: raw.ttft_ms,
                                decode_tps: raw.decode_tps,
                                words: raw.words,
                            },
                        )?;
                    }
                    Err(message) => {
                        write_response(writer, &WorkerResponse::Error { message })?;
                    }
                }
            }
        }
    }

    Ok(())
}

/// Duplicates the original Win32 `STD_OUTPUT_HANDLE` into a private `File` for binary framing,
/// then redirects both Win32 `STD_OUTPUT_HANDLE` and C runtime fd 1 to `stderr`.
#[cfg(windows)]
fn take_isolated_protocol_stdout() -> io::Result<File> {
    use std::ffi::c_void;
    use std::os::windows::io::FromRawHandle;

    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const DUPLICATE_SAME_ACCESS: u32 = 0x0000_0002;
    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
        fn DuplicateHandle(
            h_source_process_handle: *mut c_void,
            h_source_handle: *mut c_void,
            h_target_process_handle: *mut c_void,
            lp_target_handle: *mut *mut c_void,
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_options: u32,
        ) -> i32;
    }

    unsafe extern "C" {
        fn _dup2(fd1: i32, fd2: i32) -> i32;
    }

    let orig_stdout = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
    if orig_stdout.is_null() || orig_stdout == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    let cur_proc = unsafe { GetCurrentProcess() };
    let mut dup_out: *mut c_void = std::ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            cur_proc,
            orig_stdout,
            cur_proc,
            &mut dup_out,
            0,
            0, // non-inheritable
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 || dup_out.is_null() {
        return Err(io::Error::last_os_error());
    }

    // Redirect process stdout -> stderr so any C/C++ stdout writes from libcactus.dll never corrupt frames.
    let stderr_handle = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if !stderr_handle.is_null() && stderr_handle != INVALID_HANDLE_VALUE {
        unsafe {
            let _ = SetStdHandle(STD_OUTPUT_HANDLE, stderr_handle);
            let _ = _dup2(2, 1);
        }
    }

    Ok(unsafe { File::from_raw_handle(dup_out) })
}

/// Entrypoint for `whistle-dictation-app.exe --worker`.
pub fn run_worker_stdio() -> i32 {
    let protocol_out = match take_isolated_protocol_stdout() {
        Ok(f) => f,
        Err(e) => {
            eprintln!("[whistle-worker] failed to isolate protocol stdout: {e}");
            return 1;
        }
    };

    let stdin = io::stdin();
    let mut reader = BufReader::with_capacity(64 * 1024, stdin.lock());
    let mut writer = BufWriter::with_capacity(64 * 1024, protocol_out);

    match serve_loop(&mut reader, &mut writer, CactusEngine::load) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("[whistle-worker] protocol loop exited with error: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cactus_ffi::WordTimestamp;
    use crate::worker_protocol::{read_response, write_request};
    use std::cell::Cell;
    use std::io::Cursor;
    use std::rc::Rc;

    struct MockBackend {
        threads: u32,
        fail_next: bool,
        calls: Rc<Cell<usize>>,
    }

    impl TranscribeBackend for MockBackend {
        fn set_threads(&mut self, threads: u32) {
            self.threads = threads;
        }

        fn transcribe(
            &mut self,
            pcm: &[f32],
            language: Option<&str>,
            _keywords: Option<&str>,
            word_timestamps: bool,
        ) -> Result<RawTranscript, String> {
            self.calls.set(self.calls.get() + 1);
            if self.fail_next {
                self.fail_next = false;
                return Err("simulated decode failure".to_string());
            }
            let text = format!("samples={} threads={}", pcm.len(), self.threads);
            let words = if word_timestamps {
                vec![WordTimestamp {
                    word: "mock".to_string(),
                    start: 0.0,
                    end: 0.25,
                    probability: 0.95,
                }]
            } else {
                Vec::new()
            };
            Ok(RawTranscript {
                raw_json: format!(r#"{{"text":"{text}"}}"#),
                text,
                language: language.unwrap_or("en").to_string(),
                ttft_ms: 12.5,
                decode_tps: 200.0,
                words,
            })
        }
    }

    #[test]
    fn serve_loop_reuses_single_loaded_backend_and_handles_errors_cleanly() {
        let mut input = Vec::new();

        // 1. Transcribe before Init -> Error (loop stays alive)
        write_request(
            &mut input,
            &WorkerRequest::Transcribe {
                language: None,
                keywords: None,
                threads: None,
                word_timestamps: false,
            },
            &[0.1, 0.2],
        )
        .unwrap();

        // 2. Init -> Ready
        write_request(
            &mut input,
            &WorkerRequest::Init {
                dll_path: "mock.dll".to_string(),
                model_path: "mock.cact".to_string(),
                threads: 2,
            },
            &[],
        )
        .unwrap();

        // 3. Ping -> Pong
        write_request(&mut input, &WorkerRequest::Ping, &[]).unwrap();

        // 4. First transcribe fails (simulated error), loop must stay alive
        write_request(
            &mut input,
            &WorkerRequest::Transcribe {
                language: Some("en".to_string()),
                keywords: None,
                threads: Some(2),
                word_timestamps: false,
            },
            &[0.0; 10],
        )
        .unwrap();

        // 5. Second transcribe succeeds with updated thread count + word timestamps
        write_request(
            &mut input,
            &WorkerRequest::Transcribe {
                language: Some("de".to_string()),
                keywords: None,
                threads: Some(4),
                word_timestamps: true,
            },
            &[0.5; 16],
        )
        .unwrap();

        // 6. Shutdown -> ShutdownAck
        write_request(&mut input, &WorkerRequest::Shutdown, &[]).unwrap();

        let mut reader = Cursor::new(input);
        let mut output = Vec::new();
        let load_count = Rc::new(Cell::new(0usize));
        let transcribe_calls = Rc::new(Cell::new(0usize));

        let lc = load_count.clone();
        let tc = transcribe_calls.clone();
        serve_loop(&mut reader, &mut output, move |_dll, _model, threads| {
            lc.set(lc.get() + 1);
            Ok((
                MockBackend {
                    threads,
                    fail_next: true,
                    calls: tc.clone(),
                },
                LoadTimings {
                    dll_load_ms: 10,
                    model_load_ms: 5,
                },
            ))
        })
        .unwrap();

        assert_eq!(load_count.get(), 1, "backend must only load once");
        assert_eq!(transcribe_calls.get(), 2);

        let mut resp_reader = Cursor::new(output);
        match read_response(&mut resp_reader).unwrap().unwrap() {
            WorkerResponse::Error { message } => assert!(message.contains("not initialized")),
            other => panic!("expected init error, got {other:?}"),
        }
        assert_eq!(
            read_response(&mut resp_reader).unwrap().unwrap(),
            WorkerResponse::Ready {
                dll_load_ms: 10,
                model_load_ms: 5,
            }
        );
        assert_eq!(
            read_response(&mut resp_reader).unwrap().unwrap(),
            WorkerResponse::Pong
        );
        match read_response(&mut resp_reader).unwrap().unwrap() {
            WorkerResponse::Error { message } => assert!(message.contains("simulated decode failure")),
            other => panic!("expected decode error, got {other:?}"),
        }
        match read_response(&mut resp_reader).unwrap().unwrap() {
            WorkerResponse::Transcript {
                text,
                language,
                words,
                ..
            } => {
                assert_eq!(text, "samples=16 threads=4");
                assert_eq!(language, "de");
                assert_eq!(words.len(), 1);
            }
            other => panic!("expected transcript, got {other:?}"),
        }
        assert_eq!(
            read_response(&mut resp_reader).unwrap().unwrap(),
            WorkerResponse::ShutdownAck
        );
        assert_eq!(read_response(&mut resp_reader).unwrap(), None);
    }
}
