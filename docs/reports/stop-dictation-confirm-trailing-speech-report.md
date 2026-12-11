# Report: Confirm Trailing Speech on Stop, Add Cancel Escape Hatch, and Add Mic-to-Text Timing Logs

## Summary

Live dictation Stop (`live_stop` / `request_stop`) now stops and drops the microphone stream immediately (`capturing = false`) **without** killing `cactus.exe` or discarding buffered audio. Instead, `run_loop` calls `pipe.end_utterance()` so trailing speech queued in `pipe.buf` completes a final decode pass and confirms tentative words while `transcribing` remains `true`.

During this post-stop drain window (`!capturing && transcribing`), the UI displays a `"Finishing transcription..."` status, locks `Start` and conflicting controls so concurrent sessions cannot start, and exposes a **Cancel** button (`live_cancel` / `request_cancel`) that invokes the hard-cancel path (`cancel_requested = true`, `child.kill()`, `pipe.discard_utterance()`). Lightweight `[whistle-timing <unix_ms>]` stderr logs were also added across utterance capture start, `cactus.exe` decode start/end, and text output/typing.

---

## Changes by File

### 1. Backend State Split, Graceful Drain, Cancel Escape Hatch & Timing Logs (`src-tauri/src/live.rs`)

- **Split state & `live-state` payload** ([`src-tauri/src/live.rs#L102-L190`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L102-L190)):
  - Replaced single `running` tracking in `LiveState` with `capturing: Arc<AtomicBool>`, `transcribing: Arc<AtomicBool>`, `pending_jobs: Arc<AtomicUsize>`, `stop_requested: Arc<AtomicBool>`, and `cancel_requested: Arc<AtomicBool>`.
  - Updated `StateEvent` to `{ running, capturing, transcribing, pending_jobs }` (`running` mirrors `capturing` for backwards compatibility) via `current_state()` and `emit_state()`.
- **Commands & stop/cancel separation** ([`src-tauri/src/live.rs#L341-L395`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L341-L395)):
  - Added `live_status(app) -> StateEvent` and `live_cancel(app) -> Result<(), String>`. Kept `live_is_running(app) -> bool` returning `capturing`.
  - Updated `live_stop` to reset `input_stopped` to `false` before calling `request_stop(&app)`, so clicking the UI Stop button after an earlier `mousedown` does not suppress typing of the final confirmed flush (whereas external `stop_on_input` still keeps `input_stopped = true`).
  - `request_stop()` sets `stop_requested = true` and sends `Event::Stop` **without** killing `active_child`.
  - `request_cancel()` sets `cancel_requested = true` and `stop_requested = true`, locks `active_child` to call `child.kill()`, and sends `Event::Stop`.
- **Two-phase lifecycle & concurrency guard** ([`src-tauri/src/live.rs#L490-L608`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L490-L608), [`#L618-L696`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L618-L696)):
  - Split `SessionGuard` into `CaptureGuard` (clears `state.tx`, sets `capturing = false`, emits `live-state`) and `DecoderGuard` (clears `active_child`, resets `pending_jobs = 0`, sets `transcribing = false`, emits `live-state` when `decoder_thread` finishes draining).
  - Updated `start()` to reject if `capturing` is already `true` or `transcribing` is still `true` (`"Previous transcription is still finishing."`), and to `join()` any prior `decoder_handle` before spawning a new pipeline.
  - Updated `pipeline_thread()` so on exit from `run_loop`, `stream` is paused and dropped (stopping the mic immediately), `pipe` is dropped (closing `job_tx` so `decoder_thread` drains and exits), and `capture_guard` is dropped (emitting `capturing: false, transcribing: true` immediately).
- **Trailing speech confirmation vs Cancel** ([`src-tauri/src/live.rs#L839-L885`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L839-L885), [`#L1015-L1028`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1015-L1028)):
  - In `run_loop()`, normal `stop_requested` / `Event::Stop` calls `pipe.end_utterance()` so remaining buffered speech is queued with `final_flush = true`; `cancel_requested` calls `pipe.discard_utterance()` (kept intact in `Pipeline`).
  - `decoder_thread()` passes `&cancel_requested` (instead of `&stop_requested`) to `crate::run_whistle_cancellable(...)` ([`#L1145-L1152`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1145-L1152)), decrements `in_flight` on each processed tick, and emits `live-state` whenever `!capturing` so the UI sees live remaining `pending_jobs` count updates while draining ([`#L1249-L1252`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1249-L1252)).
- **Timing logs** ([`src-tauri/src/live.rs#L1006-L1010`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1006-L1010), [`#L1141-L1176`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1141-L1176), [`#L1239-L1246`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1239-L1246), [`#L1258-L1260`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1258-L1260)):
  - Added `timing_log(msg: &str)` printing `[whistle-timing <unix_ms>] <msg>` to stderr at:
    - `utterance_start utt=<id> preroll_samples=<n>`
    - `decode_start utt=<id> tick=<n> window_sec=<sec> final_flush=<bool>`
    - `decode_end utt=<id> tick=<n> process_ms=<ms> ttft_ms=<ms> raw_chars=<n>` (or `decode_cancelled` / `decode_failed`)
    - `text_output utt=<id> tick=<n> committed_new=<n> tentative=<n> typing=<panel_only|skipped_own_focus|skipped_input_stopped|typed|failed>`
- **Unchanged invariant:** `src-tauri/src/agreement.rs` was not modified.

### 2. Command Registration (`src-tauri/src/lib.rs`)

- Registered `live::live_cancel` and `live::live_status` alongside existing live commands in `tauri::generate_handler![]` ([`src-tauri/src/lib.rs#L629-L645`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/lib.rs#L629-L645)).

### 3. `"Finishing transcription..."` UI & Cancel Button (`src/App.tsx`, `src/App.css`)

- **State & helpers** ([`src/App.tsx#L14-L24`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L14-L24), [`#L288-L308`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L288-L308), [`#L347-L375`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L347-L375), [`#L417-L456`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L417-L456)):
  - Added `LiveStateEvent`, `transcribing`, `pendingJobs`, `finishing = !live && transcribing`, `"Finishing"` `Status`, `applyLiveState(st)`, and `cancelFinishing()` invoking `live_cancel`.
  - Startup and `toggleLive` stop path now sync via `live_status` instead of `live_is_running`, preserving `pointerActionRef` and `startingRef`.
- **UI indicators, locking & Cancel actions** ([`src/App.tsx#L658-L744`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L658-L744), [`#L795-L816`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L795-L816), [`#L904-L918`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L904-L918)):
  - While `finishing` is true:
    - Status chip/dot uses `data-status="Finishing"` with pulsing accent CSS ([`src/App.css#L130-L136`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.css#L130-L136)).
    - Main view shows `"Finishing transcription... Mic stopped; draining N decode job(s) to confirm trailing words."` notice banner and keeps the active-app typing status label visible (`{(live || finishing) && ...}`).
    - Primary button switches to disabled `"Finishing transcription..."` (full mode) / `"Finishing..."` (floating pill), and `controlsLocked` (`live || finishing || busy !== null`) locks Clear, Language select, Test Whistle Fixture, Transcribe Audio File, and Batch Debug Transcribe.
    - Both full mode ([`src/App.tsx#L908-L912`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L908-L912)) and floating pill ([`src/App.tsx#L740-L744`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L740-L744)) render a **Cancel** button calling `cancelFinishing()`.

---

## Verification

### Automated Checks (Verified After Final Edit)

1. **Frontend TypeScript & Vite bundle (`cmd /c "npm run build"`):**
   - `tsc && vite build` passed (`✓ 20 modules transformed`, `dist/assets/index-CMdSV4uA.js 244.83 kB`, `built in 462ms`, exit code 0).
2. **Standalone Rust unit tests (`agreement.rs` & `sanitize.rs` via `rustc --edition 2021 --test`):**
   - `agreement.rs`: 3 passed, 0 failed (`confirmed_words_are_never_revised`, `commits_only_the_agreed_prefix`, `disagreeing_words_stay_tentative`).
   - `sanitize.rs`: 4 passed, 0 failed (`collapses_marks_and_spacing`, `commas_follow_the_toggle`, `keeps_letters_digits_and_word_joiners`, `strips_quotes_dashes_and_symbols`).
   - *(Note: `cargo test` without `--no-run` cannot execute binaries directly in this workspace due to the pre-existing `STATUS_ENTRYPOINT_NOT_FOUND` loader issue noted in `docs/troubleshooting.md`.)*
3. **Rust type-check & full binary/test compile+link (`cargo check --no-default-features` and `cargo test --no-run --no-default-features` in `src-tauri`):**
   - `cargo check --no-default-features`: passed in 6.41s with zero errors or warnings.
   - `cargo test --no-run --no-default-features`: compiled and linked both `whistle_dictation_app_lib` and `whistle_dictation_app` unittests cleanly in 13.53s (exit code 0).
   - Additionally observed the active `tauri dev` watch rebuilt `src-tauri/target/debug/whistle-dictation-app.exe` (`LastWriteTime 12/6/2026 1:29:34 PM`, after `live.rs` `1:28:57 PM`) and restarted `whistle-dictation-app` (PID `2464`).

### Timing Log Format & Interactive Desktop Checks (Pending User Confirmation)

Because this agent shell runs in an isolated Windows desktop (`WinSta0\exebox-*`) without live desktop UI automation or live microphone speech input, end-to-end interactive tests and capturing a real spoken session's `[whistle-timing ...]` stderr output must be verified in the running desktop window:

1. **Trailing speech confirmation on Stop:** Start live dictation, speak a phrase, click **Stop live dictation** (or press `Alt+Space`) before the last words turn black. Confirm mic stops immediately, status shows `"Finishing"` / `"Finishing transcription..."` with Start disabled, trailing tentative words confirm once the final decode finishes, and status returns to `"Ready"`.
2. **Focus into another app:** Enable typing into the focused app, dictate into Notepad/an editor, click Stop / `Alt+Space`, verify trailing words type once confirmed (while physical key/mouse `stop_on_input` still suppresses typing into a newly focused window).
3. **Cancel escape hatch:** Start speaking, click Stop, and while `"Finishing transcription..."` is active click **Cancel**; verify `cactus.exe` is killed immediately, remaining buffered audio is discarded, and status returns to `"Ready"`.
4. **Timing log capture:** Check the terminal running `tauri dev` (where `stderr` from `whistle-dictation-app.exe` is printed) during steps 1–3 to inspect the `[whistle-timing <ms>]` timestamps across:
   - `utterance_start utt=... preroll_samples=...`
   - `decode_start utt=... tick=... window_sec=... final_flush=...`
   - `decode_end utt=... tick=... process_ms=... ttft_ms=... raw_chars=...`
   - `text_output utt=... tick=... committed_new=... tentative=... typing=...`
