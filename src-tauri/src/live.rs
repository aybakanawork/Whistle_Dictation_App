//! Live microphone dictation.
//!
//! Capture (cpal) -> 16 kHz mono (rubato) -> 30 ms VAD frames -> utterance buffer
//! -> one decoder thread that runs cactus.exe every 2 s while speech is active
//! -> LocalAgreement-2 -> events for the UI.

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

const TARGET_RATE: u32 = 16_000;
const FRAME: usize = 480; // 30 ms at 16 kHz
const PREROLL: usize = 4_000; // 250 ms kept from before speech starts
const HANGOVER: usize = 8_000; // 500 ms of silence before an utterance ends
const TICK: Duration = Duration::from_secs(2);
// ponytail: forced cut at 30 s so one decode stays bounded. Upgrade: sentence-boundary cuts.
const MAX_WINDOW: usize = 30 * TARGET_RATE as usize;
const RESAMPLE_CHUNK: usize = 1_024; // input frames per resampler call
const LEVEL_EVERY_FRAMES: u32 = 3; // about 11 level updates per second
// ponytail: cactus.exe defaults to up to 4 threads, which can starve the audio thread (xruns).
// Two threads leave cores free for capture. Raise it if decodes are too slow.
const LIVE_THREADS: u32 = 2;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum VadState {
    Silence,
    Speaking,
    Hangover,
}

enum Event {
    Audio(Vec<f32>),
    Xrun(String),
    Error(String),
    Stop,
}

struct Job {
    tick: u64,
    utterance: u64,
    samples: Vec<i16>,
    final_flush: bool,
    queued_ticks: u32,
    rms_level: f32,
    vad_state: VadState,
    xruns: u32,
}

#[derive(Serialize, Clone)]
pub struct LiveInfo {
    device: String,
    input_rate: u32,
    channels: u16,
    sample_format: String,
    sample_rate: u32,
}

#[derive(Serialize, Clone)]
struct LevelEvent {
    rms_level: f32,
    vad_state: VadState,
}

#[derive(Serialize, Clone)]
struct StateEvent {
    running: bool,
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
    // Runner / model stage
    process_ms: u64,
    queued_ticks: u32,
    ttft_ms: f64,
    decode_tps: f64,
    raw_text: String,
    // LocalAgreement-2 stage
    lcp_len: usize,
    committed_count: usize,
    committed_new: usize,
    tentative_count: usize,
    final_flush: bool,
    confirmed_text: String,
    tentative_text: String,
}

#[derive(Default)]
pub struct LiveState {
    tx: Mutex<Option<Sender<Event>>>,
    running: Arc<AtomicBool>,
}

#[tauri::command]
pub async fn live_start(app: AppHandle, language: Option<String>) -> Result<LiveInfo, String> {
    tauri::async_runtime::spawn_blocking(move || start(app, language))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn live_stop(app: AppHandle) -> Result<(), String> {
    let state = app.state::<LiveState>();
    let tx = state.tx.lock().map_err(|_| "Live state is unavailable.".to_string())?.take();
    if let Some(tx) = tx {
        // The pipeline flushes the last utterance, then exits.
        let _ = tx.send(Event::Stop);
    }
    Ok(())
}

fn start(app: AppHandle, language: Option<String>) -> Result<LiveInfo, String> {
    let state = app.state::<LiveState>();
    if state.running.swap(true, Ordering::SeqCst) {
        return Err("Live dictation is already running.".to_string());
    }

    let (tx, rx) = mpsc::channel::<Event>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<LiveInfo, String>>();
    let running = state.running.clone();
    let thread_app = app.clone();
    let thread_tx = tx.clone();
    thread::spawn(move || pipeline_thread(thread_app, language, thread_tx, rx, ready_tx, running));

    match ready_rx.recv() {
        Ok(Ok(info)) => {
            if let Ok(mut slot) = state.tx.lock() {
                *slot = Some(tx);
            }
            Ok(info)
        }
        Ok(Err(e)) => Err(e),
        Err(_) => Err("Live pipeline stopped before it started.".to_string()),
    }
}

struct Capture {
    stream: cpal::Stream,
    info: LiveInfo,
    resampler: Option<FftFixedIn<f32>>,
}

fn pipeline_thread(
    app: AppHandle,
    language: Option<String>,
    tx: Sender<Event>,
    rx: Receiver<Event>,
    ready: Sender<Result<LiveInfo, String>>,
    running: Arc<AtomicBool>,
) {
    // The stream is built and kept on this thread, so it never moves between threads.
    let capture = match setup_capture(tx) {
        Ok(c) => c,
        Err(e) => {
            running.store(false, Ordering::SeqCst);
            let _ = ready.send(Err(e));
            return;
        }
    };
    let Capture { stream, info, resampler } = capture;

    let wav = std::env::temp_dir().join(format!("whistle_live_{}.wav", std::process::id()));
    let (job_tx, job_rx) = mpsc::channel::<Job>();
    let in_flight = Arc::new(AtomicUsize::new(0));
    {
        let app = app.clone();
        let in_flight = in_flight.clone();
        thread::spawn(move || decoder_thread(app, language, job_rx, in_flight, wav));
    }

    let mut pipe = Pipeline::new(app.clone(), job_tx, in_flight);
    let _ = ready.send(Ok(info));
    let _ = app.emit("live-state", StateEvent { running: true });

    if let Err(e) = run_loop(&mut pipe, rx, resampler) {
        let _ = app.emit("live-error", e);
    }

    drop(stream); // stops the microphone
    drop(pipe); // closes the job channel, so the decoder drains and exits
    running.store(false, Ordering::SeqCst);
    let _ = app.emit("live-state", StateEvent { running: false });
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

    let err_tx = tx.clone();
    let on_error = move |e: cpal::Error| {
        // Overruns and underruns are glitches, not a dead device. Only other errors end the session.
        let msg = e.to_string();
        let event = if e.kind() == cpal::ErrorKind::Xrun {
            Event::Xrun(msg)
        } else {
            Event::Error(msg)
        };
        let _ = err_tx.send(event);
    };

    let built = match format {
        cpal::SampleFormat::F32 => device.build_input_stream::<f32, _, _>(
            config,
            move |data: &[f32], _: &cpal::InputCallbackInfo| send_mono(&tx, data, channels, |s| s),
            on_error,
            None,
        ),
        cpal::SampleFormat::I16 => device.build_input_stream::<i16, _, _>(
            config,
            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                send_mono(&tx, data, channels, |s| s as f32 / 32768.0)
            },
            on_error,
            None,
        ),
        other => return Err(format!("Unsupported microphone sample format: {other:?}.")),
    };
    let stream = built.map_err(|e| format!("Cannot open the microphone: {e}"))?;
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
        },
        resampler,
    })
}

// Downmix interleaved frames to mono f32 and hand them to the pipeline.
fn send_mono<T: Copy>(tx: &Sender<Event>, data: &[T], channels: u16, to_f32: impl Fn(T) -> f32) {
    let ch = channels.max(1) as usize;
    let mono: Vec<f32> = data
        .chunks(ch)
        .map(|frame| frame.iter().map(|&s| to_f32(s)).sum::<f32>() / frame.len() as f32)
        .collect();
    let _ = tx.send(Event::Audio(mono));
}

fn run_loop(
    pipe: &mut Pipeline,
    rx: Receiver<Event>,
    mut resampler: Option<FftFixedIn<f32>>,
) -> Result<(), String> {
    let mut pending_in: Vec<f32> = Vec::new();
    let mut out16: Vec<f32> = Vec::new();

    loop {
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(Event::Audio(mono)) => match resampler.as_mut() {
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
            },
            Ok(Event::Xrun(msg)) => {
                pipe.xruns += 1;
                let _ = pipe
                    .app
                    .emit("live-warning", format!("{msg} (total {})", pipe.xruns));
            }
            Ok(Event::Error(e)) => return Err(format!("Microphone stream error: {e}")),
            Ok(Event::Stop) => {
                pipe.end_utterance();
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

struct Pipeline {
    app: AppHandle,
    jobs: Sender<Job>,
    in_flight: Arc<AtomicUsize>,
    state: VadState,
    floor: f32,
    rms: f32,
    preroll: Vec<i16>,
    buf: Vec<i16>,
    utterance: u64,
    hangover_left: usize,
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
            state: VadState::Silence,
            floor: 0.001,
            rms: 0.0,
            preroll: Vec::new(),
            buf: Vec::new(),
            utterance: 0,
            hangover_left: 0,
            tick: 0,
            last_tick: Instant::now(),
            frames_since_level: 0,
            xruns: 0,
        }
    }

    fn on_frame(&mut self, frame: &[f32]) {
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / frame.len() as f32).sqrt();
        self.rms = rms;
        // ponytail: fixed threshold above a slow noise floor. Tune it from the level meter and tick log.
        let speech = rms > (self.floor * 3.0).max(0.01);
        let pcm: Vec<i16> = frame.iter().map(|&x| (x.clamp(-1.0, 1.0) * 32767.0) as i16).collect();

        match self.state {
            VadState::Silence => {
                if speech {
                    self.start_utterance();
                    self.buf.extend_from_slice(&pcm);
                    self.state = VadState::Speaking;
                } else {
                    self.floor = 0.95 * self.floor + 0.05 * rms;
                    self.preroll.extend_from_slice(&pcm);
                    let excess = self.preroll.len().saturating_sub(PREROLL);
                    self.preroll.drain(..excess);
                }
            }
            VadState::Speaking => {
                self.buf.extend_from_slice(&pcm);
                if !speech {
                    self.state = VadState::Hangover;
                    self.hangover_left = HANGOVER;
                }
            }
            VadState::Hangover => {
                self.buf.extend_from_slice(&pcm);
                if speech {
                    self.state = VadState::Speaking;
                } else {
                    self.hangover_left = self.hangover_left.saturating_sub(frame.len());
                    if self.hangover_left == 0 {
                        self.end_utterance();
                        self.state = VadState::Silence;
                    }
                }
            }
        }

        if self.state != VadState::Silence && self.buf.len() >= MAX_WINDOW {
            self.cut_window();
        }

        self.frames_since_level += 1;
        if self.frames_since_level >= LEVEL_EVERY_FRAMES {
            self.frames_since_level = 0;
            let _ = self.app.emit(
                "live-level",
                LevelEvent {
                    rms_level: rms,
                    vad_state: self.state,
                },
            );
        }
    }

    // Starts a new utterance window with the pre-roll already captured.
    fn start_utterance(&mut self) {
        // Unix milliseconds keep ids unique across sessions, so the UI never merges two utterances.
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.utterance = now_ms.max(self.utterance + 1);
        self.buf = std::mem::take(&mut self.preroll);
        self.last_tick = Instant::now();
    }

    // Flushes the remaining words of the current utterance and clears it.
    fn end_utterance(&mut self) {
        if !self.buf.is_empty() {
            self.send_job(true);
        }
        self.buf.clear();
    }

    // Forced cut at MAX_WINDOW: flush this window, keep speaking into a new one.
    fn cut_window(&mut self) {
        self.send_job(true);
        self.buf.clear();
        self.utterance += 1;
    }

    // Sends a 2 s tick while speech is active. Skipped while the previous decode is still running.
    fn maybe_tick(&mut self) {
        if self.state == VadState::Silence || self.buf.is_empty() {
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
        let job = Job {
            tick: self.tick,
            utterance: self.utterance,
            samples: self.buf.clone(),
            final_flush,
            queued_ticks,
            rms_level: self.rms,
            vad_state: self.state,
            xruns: self.xruns,
        };
        self.last_tick = Instant::now();
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let _ = self.jobs.send(job);
    }
}

fn decoder_thread(
    app: AppHandle,
    language: Option<String>,
    jobs: Receiver<Job>,
    in_flight: Arc<AtomicUsize>,
    wav: PathBuf,
) {
    let mut agreement = Agreement::new();
    let mut current_utterance = u64::MAX;

    while let Ok(job) = jobs.recv() {
        if job.utterance != current_utterance {
            agreement = Agreement::new();
            current_utterance = job.utterance;
        }
        let window_sec = job.samples.len() as f32 / TARGET_RATE as f32;

        let outcome = write_wav16(&wav, &job.samples).and_then(|()| {
            let started = Instant::now();
            let result = crate::run_whistle(&wav, language.as_deref(), Some(LIVE_THREADS))?;
            Ok((started.elapsed().as_millis() as u64, result))
        });

        match outcome {
            Err(e) => {
                let _ = app.emit("live-error", format!("Tick {} failed: {e}", job.tick));
            }
            Ok((process_ms, result)) => {
                let step = agreement.update(&result.text, job.final_flush);
                let event = TickEvent {
                    tick: job.tick,
                    utterance: job.utterance,
                    sample_rate: TARGET_RATE,
                    rms_level: job.rms_level,
                    vad_state: job.vad_state,
                    window_sec,
                    xruns: job.xruns,
                    process_ms,
                    queued_ticks: job.queued_ticks,
                    ttft_ms: result.ttft_ms,
                    decode_tps: result.decode_tps,
                    raw_text: result.text.clone(),
                    lcp_len: step.lcp_len,
                    committed_count: step.committed_count,
                    committed_new: step.new_confirmed.len(),
                    tentative_count: step.tentative.len(),
                    final_flush: job.final_flush,
                    confirmed_text: agreement.confirmed_text(),
                    tentative_text: step.tentative.join(" "),
                };
                let _ = app.emit("live-tick", event);
            }
        }
        in_flight.fetch_sub(1, Ordering::SeqCst);
    }

    let _ = std::fs::remove_file(&wav);
}

// Writes 16 kHz mono 16-bit PCM with a canonical 44-byte header.
fn write_wav16(path: &Path, samples: &[i16]) -> Result<(), String> {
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
