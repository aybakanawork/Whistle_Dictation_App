# Live Dictation Pipeline Improvements

Engineering improvement notes for `src-tauri/src/live.rs`, `agreement.rs`, `sanitize.rs`, and `lib.rs`, focused on acoustic robustness, long-utterance continuity, runtime responsiveness, and transcript safety.

---

## 1. Signal Conditioning & Voice Activity Detection (`src-tauri/src/live.rs`)

### Current gaps
- `VadState` has only three states (`Silence -> Speaking -> Hangover`) and evaluates **raw broadband RMS** every `FRAME = 480` (`30 ms`) against `(self.floor * 3.0).max(0.01)` with no onset hold.
- Any single 30 ms low-frequency thump, desk bump, keystroke, or mouse click opens an utterance and triggers a decode.
- `self.floor` updates via a linear EMA (`0.95 * floor + 0.05 * rms`) **only in `Silence`**. If ambient fan/HVAC noise rises while `Speaking` or `Hangover` is active, the floor freezes and can latch the utterance open up to `MAX_WINDOW`.

### Recommended improvements
1. **Pre-VAD High-Pass Filter (~120 Hz)**
   - Apply a cascaded critically-damped 120 Hz high-pass filter to the 16 kHz stream before computing frame RMS (keep the unfiltered signal for model inference if needed, or feed clean audio). Rejects HVAC hum, plosive thumps, and desk vibration without attenuating vocal fundamentals/formants.
2. **4-State Machine with Onset Hold (`Pending`) & Hysteresis**
   - Insert a `Pending` state (~`80 ms` consecutive hold) between `Silence` and `Speaking` so brief mechanical clicks/coughs drop cleanly before opening an utterance.
   - Use **dual-threshold dB hysteresis** (higher enter margin above floor, lower stay margin) plus an explicit active-utterance flag so brief pauses returning before `UTTERANCE_END` resume immediately without paying the onset delay again.
3. **Continuous Percentile-Based Adaptive Noise Floor**
   - Replace the silence-only EMA with a rolling low-percentile estimator (e.g., 3rd percentile of ~160 ms energy blocks over an ~8 s window) bounded within a realistic dB range and rate-limited on rises, updated across **all** VAD states so rising room noise cannot lock the detector open.
4. **Pre-Inference Minimum Speech Gate & Trailing Trim**
   - Before invoking `cactus.exe`, require a minimum cumulative above-threshold speaking duration (e.g., `>= 200 ms`) so short bursts never waste a decode pass or inject spurious words.
   - Trim trailing silence in the flushed tail down to a tight hangover margin (~`180 ms`) rather than sending up to `1.7 s` (`UTTERANCE_END`) of empty room noise at the end of a phrase.

---

## 2. Windowing, Forced Splits & Cross-Utterance Continuity (`live.rs`, `agreement.rs`)

### Current gaps
- `cut_window()` at `MAX_WINDOW = 30 s` clears `self.buf` completely with **zero carried pre-roll** and resets `Agreement` with no prior text context. A word spoken across the 30 s boundary can be clipped cleanly in half.
- Every 2 s tick re-decodes the entire `0..buf.len()` growing buffer (`15x` more audio at 30 s than at 2 s).

### Recommended improvements
1. **Energy-Aware Soft/Hard Splits with Safe Pre-Roll**
   - Add a **soft split** limit (e.g., ~`20 s`) that closes the utterance early during a natural pause instead of waiting for `30 s`.
   - At the hard cap (~`28–30 s`), split at the **lowest-energy frame** within a trailing lookback region (e.g., last `1.5 s`) instead of an arbitrary sample index, and carry forward a monotonic pre-roll slice anchored past the cut point so boundaries neither clip words nor duplicate phrases.
2. **Cross-Utterance Context Prompt**
   - Carry trailing confirmed words (e.g., up to ~`12` words, expiring after ~`12 s` of silence) as context/prompt across `UTTERANCE_END` and forced window cuts when supported by the decoder, preserving proper-noun spelling and sentence continuity.
3. **Bounded Sliding Decode Window (Long Monologues)**
   - Once timestamps or alignment markers are available, keep the active live decode buffer bounded (e.g., ~`10 s` rolling window with a ~`1.2 s` confirmed left-context anchor margin and ~`250 ms` right-edge guard) rather than re-decoding 20–30 s on every tick.

---

## 3. Inference Execution, Cancellation & Debug Storage (`lib.rs`, `live.rs`)

### Current gaps
- Each 2 s tick writes an `i16` WAV to disk (`write_wav16`) and spawns a fresh `cactus.exe` child process (`Command::output()`). Even at `--threads 2`, process startup and file I/O add latency and prevent mid-decode cancellation on Stop.
- `DEBUG_AUDIO_DEFAULT = true` saves every single tick WAV to `%APPDATA%\com.whistle.dictation\debug_audio` indefinitely with no retention cap.

### Recommended improvements
1. **Persistent / Resident Worker Execution**
   - Replace per-tick `cactus.exe` spawning + temp WAV writes with a persistent resident worker (stdin/pipe streaming or in-process library binding if available) so model weights stay warm and each tick pays only inference time.
2. **Cooperative / Process Cancellation on Stop**
   - When `Stop` (`Alt+Space`) or `stop_on_input` fires while a decode is running, terminate or cancel the in-flight decode immediately (`child.kill()` for subprocesses, cancellation token for in-process runs) rather than blocking shutdown/cleanup until the tick finishes.
3. **Bounded Ring-Buffer Debug Audio**
   - Change debug audio capture from unbounded automatic per-tick WAV dumping to an in-memory rolling ring buffer (e.g., last `30 s`) written to disk only on manual export, or enforce a strict directory cap/rotation policy (e.g., max files / max MB).

---

## 4. Transcript Safety, Confirmation Policy & Telemetry (`agreement.rs`, `sanitize.rs`)

### Recommended improvements
1. **Hallucination & Non-Speech Guard**
   - Filter common decoder artifacts (non-speech tags such as `[MUSIC]`, `[BLANK_AUDIO]`, and runaway repetition loops) before `Agreement` commits text or `typing::type_text` injects keystrokes into external apps. Exclude flagged segments from any future cross-utterance prompt.
2. **Review Append-Only Irreversible `confirmed` Policy**
   - `Agreement::step` never revises words once added to `confirmed` (so an early two-pass fluke like `"one two"` stays locked permanently even when later full-window passes correct it to `"won too"`). Evaluate guarding the most recent right-edge window (~`250 ms`) against premature agreement and/or exposing word confidence scores so low-confidence segments can be surfaced cleanly in the UI.
3. **Live Detector & Performance Telemetry**
   - Stream compact per-frame VAD telemetry (timestamp, post-filter RMS/dB level, live floor/threshold, `VadState`, tick start/finish markers) to an optional developer waveform/metrics panel alongside session latency metrics (process time vs tick interval, xruns, dropped audio), making future VAD and timeout tuning empirical.
