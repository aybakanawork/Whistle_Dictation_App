# Tauri Startup & Stop-Dictation Investigation Report

Date: **2026-12-06**  
Repository: `30_Whistle_Dictation_App`

---

## 1. Summary

This report documents:
1. Why the Tauri app initially failed to run and transcribe, and the exact fixes committed (`67e0328`) or staged in `src-tauri/vendor/cactus/`.
2. Why clicking **Stop live dictation** could fail to stop (or appear not to stop), what was changed in the working tree (`src-tauri/src/live.rs`, `src-tauri/src/lib.rs`, `src/App.tsx`), and why a **partial delay/tail-processing symptom** still remains when stopping during active speech or an in-flight decode.

---

## 2. Part A — Why the Tauri App Was Not Working Initially

### Findings
1. **Missing Cactus native runner and Whistle weights (`src-tauri/vendor/cactus/`):**
   - `src-tauri/src/lib.rs` resolves `VENDOR_DIR` at compile time to `<CARGO_MANIFEST_DIR>/vendor/cactus` and invokes `cactus.exe --model whistle.cact --audio <wav>`.
   - `src-tauri/vendor/cactus/` did not exist on disk (it is gitignored in `.gitignore`). Because of that, any transcription path (`transcribe_fixture`, `transcribe_audio_file`, and every live dictation tick) failed with `failed to start cactus.exe`.
2. **Tauri JS/Rust package version mismatch (`package.json` vs `src-tauri/Cargo.lock`):**
   - `src-tauri/Cargo.lock` pins `tauri` `2.12.7` and `tauri-plugin-opener` `2.7.3` (matching `tauri-plugin-dialog` `2.8.4`).
   - `package.json` originally specified `@tauri-apps/api` `2.13.0` (and `@tauri-apps/plugin-opener` had been changed from `2.13.0` to `2.7.3` in an earlier `bun.lock` update). `tauri dev` logged:
     `Error Found version mismatched Tauri packages. Make sure the NPM package and Rust crate versions are on the same major/minor releases: tauri (v2.12.7) : @tauri-apps/api (v2.13.0)`.
3. **Cold Rust build time & PowerShell `npm.ps1` execution policy:**
   - The initial `bun run tauri dev` session (started `10:42:19`) compiled 382 Rust crates from scratch under MSVC (`8m 05s`), while subsequent `cargo` runs blocked on `.cargo-build-lock` until the first build finished (`10:50:30`).
   - Calling `npm` directly from PowerShell fails on this machine because `npm.ps1` is blocked by the system execution policy (`cmd /c "npm ..."` or `bun` avoids this, as noted in `docs/troubleshooting.md`).

### Exact Actions Taken for Startup
1. **Staged Cactus Windows binary and Whistle weights (untracked, gitignored):**
   - Ran `cactus.agent.fetch.download_platform('windows-x86_64', '.', dest='src-tauri/vendor/cactus')`, placing `cactus.exe` (`1,763,328` bytes), `cactus.h` (`1,878` bytes), and `libcactus.a` (`3,728,808` bytes) from `Cactus-Compute/cactus` `4.2.2` into `src-tauri/vendor/cactus/`.
   - Copied `training/models/whistle.cact` (`16,919,407` bytes) to `src-tauri/vendor/cactus/whistle.cact`.
   - Verified directly with `.\src-tauri\vendor\cactus\cactus.exe --model src-tauri\vendor\cactus\whistle.cact --audio src-tauri\fixtures\test_16k_mono.wav`:
     - Returned exit `0`: `{"text":"Whistle Speech Test. The quick brown fox jumps over the lazy dog.","language":"en","ttft_ms":1615.6,"decode_tps":98.1}`.
2. **Aligned `@tauri-apps/api` and committed (`67e0328`):**
   - Updated `"@tauri-apps/api"` in `package.json` from `"2.13.0"` to `"2.12.5"` (matching `tauri` `2.12.7` in `Cargo.lock`).
   - Ran `bun install` (updated `bun.lock`) and verified `cmd /c "npm run build"` (`tsc && vite build`).
   - Committed `package.json` and `bun.lock` as commit `67e0328` (`chore: align Tauri JS package versions with Cargo.lock`).

---

## 3. Part B — Why Clicking "Stop live dictation" Did Not Stop

### Root Causes Identified in the Original Code

1. **Startup race between `live-state { running: true }` and `state.tx` (`src-tauri/src/live.rs`):**
   - `pipeline_thread()` emitted `live-state { running: true }` before `start()` stored `Some(tx)` into `state.tx` after `ready_rx.recv()`.
   - If Stop was triggered right after the UI flipped to **Stop live dictation**, `state.tx` was still `None`, so `request_stop()` silently did nothing while the session kept running.
2. **Silent no-op & UI desynchronization (`src-tauri/src/live.rs` & `src/App.tsx`):**
   - `App.tsx` only updated `live` inside the `live-state` listener and never queried the backend's `running` flag on mount/HMR reload or after `live_stop`.
   - `request_stop()` only took `state.tx` and sent `Event::Stop`. If `state.tx` was already `None` (for example, `stop_on_input` had already taken `tx`, or the backend had stopped and the frontend missed `live-state { running: false }` across a reload/HMR), `live_stop` returned `Ok(())` without emitting `live-state { running: false }`, leaving the button stuck on **Stop live dictation**.
3. **Stop waited behind queued audio buffers (`src-tauri/src/live.rs`):**
   - `run_loop` only reacted to `Event::Stop` when it was popped from the FIFO `mpsc` channel after any buffered `Event::Audio` frames.
4. **Missing panic/early-exit cleanup (`src-tauri/src/live.rs`):**
   - `pipeline_thread` cleared `running` and emitted `live-state { running: false }` only at the end of the function body, with no `Drop` guard if `run_loop` or capture setup panicked or exited unexpectedly.

### Exact Changes Applied (Currently Uncommitted in Working Tree)

1. **`src-tauri/src/live.rs`:**
   - Added `stop_requested: Arc<AtomicBool>` to `LiveState` (`src-tauri/src/live.rs#L136-L159`).
   - Updated `start()` (`src-tauri/src/live.rs#L368-L429`) to reset `stop_requested`/`input_stopped` and populate `state.tx` **before** spawning `pipeline_thread`, and to clear `state.tx` and `running` if startup fails.
   - Updated `run_loop()` (`src-tauri/src/live.rs#L625-L640`) to check `stop_requested.load(Ordering::SeqCst)` at the top of every iteration so capture stops without draining queued audio buffers first.
   - Added `SessionGuard` (`Drop`) in `pipeline_thread` (`src-tauri/src/live.rs#L351-L366`, `#L450-L454`) so `state.tx`, `running`, and `live-state { running: false }` are always finalized on exit, and called `let _ = stream.pause();` before `drop(stream)`.
   - Added `live_is_running` command (`src-tauri/src/live.rs#L234-L237`) and updated `request_stop()` (`src-tauri/src/live.rs#L246-L256`) to set `stop_requested = true` and emit `live-state { running: false }` if `!state.running.load(Ordering::SeqCst)`.
2. **`src-tauri/src/lib.rs`:**
   - Registered `live::live_is_running` in `tauri::generate_handler![]` (`src-tauri/src/lib.rs#L253-L256`).
3. **`src/App.tsx`:**
   - Queried `live_is_running` in the startup `useEffect` (`src/App.tsx#L286-L291`) to sync UI state on mount/HMR.
   - Updated `toggleLive()` (`src/App.tsx#L335-L347`) to query `live_is_running` after `live_stop` and reset `live`/`vad` immediately if the backend is already stopped.
   - Added `[]` dependency array to the `Alt+Shift+D` `keydown` `useEffect` (`src/App.tsx#L322-L331`).

### Verification of These Edits
- `cmd /c "npm run build"` (`tsc && vite build`): passed (`dist/` built in 231ms).
- Standalone Rust unit tests (`agreement.rs`: 3/3 passed; `sanitize.rs`: 4/4 passed): passed.
- `tauri dev` automatically rebuilt and launched `whistle-dictation-app.exe` (PID `8784`, `Responding: True`) cleanly.

---

## 4. Why the Issue Is Still Partially There ("Waiting for Recent Processing")

Even with capture stopping and `live-state` resetting properly, **decoding (`decoder_thread`) still continues running in the background after Stop is clicked**:

1. **Blocking `cactus.exe` child process cannot be cancelled mid-decode:**
   - In `src-tauri/src/lib.rs#L170-L172`, `run_whistle()` executes `cactus.exe` synchronously via `Command::output()`, so `decoder_thread` (`src-tauri/src/live.rs#L853-L974`) blocks until that process exits (typically ~1.6 s – 3+ s per decode, growing with utterance length up to the 30 s cap).
2. **`end_utterance()` enqueues an extra `final_flush` decode when Stop is clicked:**
   - When `run_loop` sees `stop_requested` (`src-tauri/src/live.rs#L636-L639`) or `Event::Stop`, it calls `pipe.end_utterance()` (`src-tauri/src/live.rs#L798-L805`).
   - Whenever `self.buf` is non-empty, `end_utterance()` pushes a **`final_flush: true` job** onto `job_tx`.
   - As a result, if a decode tick was already in flight when Stop was clicked, `decoder_thread`:
     1. Finishes the in-flight `cactus.exe` call, **and then**
     2. Starts a **second** `cactus.exe` call for the `final_flush` job,
     3. Continues emitting `"live-tick"` (`src-tauri/src/live.rs#L943`) and `"live-typing"` / `"live-error"` events **after** `live-state { running: false }` has already fired.
3. **`live_stop` returns before `pipeline_thread` teardown completes, and `decoder_thread` is not tracked/joined:**
   - `live_stop` only sets `stop_requested` and sends `Event::Stop`; it returns before `run_loop` exits and before `drop(stream)` (`cpal` `Stream::drop` joins the WASAPI audio thread) finishes. Thus `live_is_running` immediately after `live_stop` in `App.tsx#L338` can briefly still return `true` until `SessionGuard` drops a moment later.
   - Because `decoder_thread` is detached and unjoined, restarting dictation before the old `decoder_thread` finishes draining allows two `decoder_thread` instances to run `cactus.exe` concurrently and emit interleaved `live-tick` events.

---

## 5. Recommended Next Steps (For Review)

Before implementing further changes, choose the desired stop behavior:

1. **Option A — Flush & show "Stopping..." until recent processing finishes:**
   - Emit a dedicated stopping/flushing state (e.g., `"Stopping"` / `"Flushing"`) in the UI while `decoder_thread` finishes the final flush, and prevent starting a new session until the previous `decoder_thread` exits (or track `decoding: bool` / join handle).
   - Skip queuing a duplicate `final_flush` decode when no new speech/audio arrived since the last tick, or when the user explicitly clicked Stop vs pausing.
2. **Option B — Immediate hard cancel on Stop (as noted in `docs/live-pipeline-improvements.md` §3.2):**
   - Replace `Command::output()` with `Command::spawn()` storing the child handle/PID or cancellation flag so `request_stop` can immediately `kill()` the active `cactus.exe` process and discard any queued `final_flush` job when immediate stop is wanted.
   - Keep `final_flush` only on natural `UTTERANCE_END` pauses (or make flush-on-stop optional).
