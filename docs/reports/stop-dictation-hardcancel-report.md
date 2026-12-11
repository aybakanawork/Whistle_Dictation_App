# Hard-Cancel Stop Implementation Report (Option B)

Date: **2026-12-06**  
Repository: `30_Whistle_Dictation_App`  
Prior report: `docs/reports/2026-12-06-tauri-startup-and-stop-bug-report.md`

---

## 1. Summary

Implemented **Option B (hard-cancel stop)** for Whistle live dictation so clicking **Stop live dictation** (or triggering `request_stop()` via `Alt+Space` or `stop_on_input`) immediately terminates any in-flight `cactus.exe` decode, skips queuing a `final_flush` decode on explicit stop, joins `decoder_thread` cleanly so concurrent decoders cannot run, and keeps all prior state-sync and cleanup fixes intact.

---

## 2. Changes Made (File-by-File)

### `src-tauri/src/lib.rs`
- **Replaced blocking `Command::output()` with cancellable `Command::spawn()`** (`src-tauri/src/lib.rs#L144-L310`):
  - Added `WhistleError { Cancelled, Failed(String) }` (`#L144-L147`) and `read_pipe()` helper (`#L149-L157`) to drain `stdout` and `stderr` pipes on dedicated threads so pipe buffers cannot deadlock while polling `Child::try_wait()`.
  - Added `run_whistle_cancellable(...)` (`#L161-L298`), accepting `active_child: Option<&Mutex<Option<Child>>>` and `cancel: Option<&AtomicBool>`.
  - Checks `cancel` before spawning (`#L169-L171`), right after storing `Child` into `active_child` (`#L212-L219`), inside the `10 ms` `try_wait()` poll loop (`#L234-L242`), and before parsing stdout (`#L272-L274`).
  - Kept `run_whistle(...)` (`#L302-L313`) as a thin wrapper passing `None, None` for `transcribe_fixture` and `transcribe_audio_file`.
- **Retained `live::live_is_running` command registration** (`src-tauri/src/lib.rs#L375`).

### `src-tauri/src/live.rs`
- **Added shared child & decoder tracking to `LiveState`** (`src-tauri/src/live.rs#L137-L164`):
  - Added `active_child: Arc<Mutex<Option<Child>>>` and `decoder_handle: Mutex<Option<thread::JoinHandle<()>>>` alongside the existing `tx`, `running`, and `stop_requested` fields.
- **Immediate child kill on `request_stop()`** (`src-tauri/src/live.rs#L245-L266`):
  - Sets `state.stop_requested.store(true, Ordering::SeqCst)`, locks `state.active_child` and calls `child.kill()` on any running `cactus.exe` process, sends `Event::Stop` if `state.tx` is present, and re-emits `live-state { running: false }` if `!state.running`.
- **Prevented concurrent `decoder_thread` instances via `JoinHandle` joining** (`src-tauri/src/live.rs#L367-L427`, `#L498-L518`):
  - `pipeline_thread` stores `decoder_thread`'s `JoinHandle` in `LiveState.decoder_handle` (`#L515-L517`).
  - `SessionGuard::drop` (`#L367-L382`) joins `decoder_handle` after `pipe` (`job_tx`) is dropped (closing `jobs` first via reverse declaration order / explicit `drop(pipe)` at `#L531`), then clears `state.tx`, sets `running = false`, and emits `live-state { running: false }`. Because `live-state { running: false }` is emitted only after `decoder_thread` has joined, no `live-tick` or `live-typing` event can fire after `live-state { running: false }`.
  - As a precondition in `start()` (`#L395-L399`), any leftover `decoder_handle` is also joined before initializing the next session's state.
- **Skipped `final_flush` on explicit Stop while preserving natural-pause `final_flush`** (`src-tauri/src/live.rs#L675-L713`, `#L838-L851`):
  - Added `Pipeline::discard_utterance()` (`#L848-L851`) to clear `preroll` and `buf` without sending a job.
  - In `run_loop()`, both `stop_requested.load(Ordering::SeqCst)` (`#L676-L679`) and `Ok(Event::Stop)` (`#L707-L710`) call `pipe.discard_utterance()` and return immediately.
  - Natural `UTTERANCE_END` silence in `Hangover` (`#L802`) continues to call `self.end_utterance()` unchanged, preserving `final_flush` for natural pauses.
- **Aborted `decoder_thread` cleanly on cancellation** (`src-tauri/src/live.rs#L916-L982`):
  - Checks `stop_requested` before running each queued job (`#L917-L920`), passes `Some(&active_child)` and `Some(&stop_requested)` into `run_whistle_cancellable` (`#L956-L963`), exits silently on `WhistleError::Cancelled` without emitting `live-error`/`live-tick`/`live-typing` (`#L968-L971`), suppresses `live-error` if `stop_requested` is set (`#L972-L976`), and re-checks `stop_requested` before emitting `live-tick` or calling `type_text` (`#L978-L981`).

### `src/App.tsx`
- **Kept prior sync fixes intact** (`src/App.tsx#L286-L291`, `#L331`, `#L338-L342`):
  - `live_is_running` check on mount, `[]` dependency array on `Alt+Shift+D` `useEffect`, and `live_is_running` fallback check after `live_stop`.

---

## 3. `cactus.exe` Sub-Process / Job-Object Finding

- **Binary import/string scan** of `src-tauri/vendor/cactus/cactus.exe`:
  - `CreateProcess`: `False`
  - `ShellExecute`: `False`
  - `cmd.exe`: `False`
  - `powershell`: `False`
  - `_popen` / `_wpopen`: `False`
  - `KERNEL32.dll`: `True`, `USER32.dll`: `False`
- **Live process-tree observation:** Polled `CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS)` every `10 ms` across a full run of `cactus.exe --model src-tauri/vendor/cactus/whistle.cact --audio src-tauri/fixtures/test_16k_mono.wav` (PID `13168`, exit `0`): `Children observed: set()` (zero child processes spawned).
- **Conclusion:** `cactus.exe` is a standalone single-process executable on Windows. A single `Child::kill()` (`TerminateProcess`) on the spawned `Child` is sufficient; a Windows Job Object is not required.

---

## 4. Verification Results

| Check | Outcome | Observed Result |
| --- | --- | --- |
| `cmd /c "npm run build"` (`tsc && vite build`) | **Passed** | `dist/index.html`, CSS, and JS (`240.51 kB`) built in `453ms` with zero TypeScript or bundler errors. |
| Standalone Rust unit tests (`agreement.rs`, `sanitize.rs`) | **Passed** | `agreement.rs`: 3 passed, 0 failed (`0.00s`). `sanitize.rs`: 4 passed, 0 failed (`0.00s`). (`cargo test` inside the crate remains blocked by pre-existing `STATUS_ENTRYPOINT_NOT_FOUND` from `rfd`/Common Controls v6 documented in `docs/troubleshooting.md`.) |
| `cargo build --no-default-features` (`src-tauri`) | **Passed** | Compiled and linked `whistle-dictation-app` in `30.08s` with 0 errors and 0 warnings. |
| Mid-decode kill benchmark (`scratch/kill_bench.rs` against real `cactus.exe` + `whistle.cact` + `test_16k_mono.wav`) | **Passed** | Spawning `cactus.exe`, waiting `200 ms` into decode, then setting `cancel = true` and calling `Child::kill()` + `worker.join()` completed in **`3 ms`** (vs ~`1291 ms` uncancelled run). |
| Manual test: click Stop mid-decode (live mic GUI) | **Not run (requires user desktop)** | This agent shell runs on an isolated headless desktop (`WinSta0\exebox-...`) without live microphone speech or access to the interactive desktop UI. Please verify in `bun run tauri dev` (or `cmd /c "npm run tauri dev"`). |
| Manual test: natural utterance-end pause (`final_flush`) | **Not run (requires user desktop)** | Code inspection confirms `Hangover` -> `UTTERANCE_END` still calls `end_utterance()` (`live.rs#L802`) unchanged; requires interactive live-mic confirmation. |
| Manual test: Stop then immediate Start concurrency | **Not run (requires user desktop)** | Guaranteed structurally by joining `decoder_handle` inside `SessionGuard::drop` before `running = false` and again in `start()`; requires interactive live-mic confirmation. |

---

## 5. Known Gaps & Edge Cases

1. **One-shot file/fixture commands remain un-cancellable:** `transcribe_fixture` and `transcribe_audio_file` pass `None, None` to `run_whistle_cancellable`, so only live dictation supports cancellation.
2. **All stop triggers hard-cancel:** `Alt+Space` and `stop_on_input` also invoke `request_stop()`, so stopping via hotkey or input mid-utterance likewise kills the active decode and discards unconfirmed tail audio (natural `UTTERANCE_END` pauses still flush normally).
3. **`live_stop` returns before `cpal` stream teardown finishes:** `live_stop` signals stop and returns immediately; `drop(stream)` + `decoder_handle.join()` run on `pipeline_thread` (~3–30 ms). Immediately polling `live_is_running` right after `await invoke("live_stop")` can still observe `true` for a few milliseconds until `SessionGuard::drop` emits `live-state { running: false }`.
4. **External `tauri dev` session:** The earlier background `tauri dev` runner from `10:42` exited prior to the final build, so `whistle-dictation-app.exe` is built on disk (`cargo build --no-default-features`), ready to start with `bun run tauri dev` (or `cmd /c "npm run tauri dev"`).
