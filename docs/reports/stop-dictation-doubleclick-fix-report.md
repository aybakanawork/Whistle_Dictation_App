# Double-Click Stop Regression Investigation & Fix Report

Date: **2026-12-06**  
Repository: `30_Whistle_Dictation_App`  
Prior report: `docs/reports/stop-dictation-hardcancel-report.md`

---

## 1. Root Cause Identified

The temporary diagnostic log (`%TEMP%\whistle_stop_debug.log`) captured during live-GUI reproduction showed that **neither `active_child` locking nor `stop_requested` clearing caused the bug**. Instead, the regression was a **mousedown-stops / mouseup-restarts UI race** created by `stop_on_input` interacting with the single-click teardown speed of Option B:

1. When the user clicks **Stop live dictation** (`live === true`), `WM_LBUTTONDOWN` arrives first.
2. `stop_on_input` (`src-tauri/src/live.rs`, polling `GetAsyncKeyState` every `30 ms`) detects `VK_LBUTTON` on `mousedown` and immediately calls `request_stop()` (`stop_on_input`).
3. With Option B's fast hard-cancel teardown, `pipeline_thread` exits `run_loop`, drops `stream`/`pipe`, joins `decoder_thread`, and emits `live-state { running: false }` in **~25–30 ms** — **before** the user releases the mouse button (`mouseup` -> browser `click` event `~50–120 ms` later).
4. React receives `live-state { running: false }` while the mouse button is still held down and flips `live` to `false` (changing the button to **Start live dictation**).
5. When the user releases the mouse button (`click`), `toggleLive()` reads `live === false` and **immediately restarts live dictation (`live_start`) on the same click that was meant to stop it**.

### Captured Log Evidence (Excerpt from `%TEMP%\whistle_stop_debug.log`)

```text
[1796556372672] decoder_thread: received job tick=3 final_flush=true
[1796556372706] run_whistle_cancellable: spawned cactus.exe pid=12336
[1796556372707] run_whistle_cancellable: stored active_child pid=12336
[1796556374168] run_whistle_cancellable: try_wait exited pid=12336 status=exit code: 0
[1796556374617] request_stop(stop_on_input): was_running=true prev_stop=false
[1796556374618] request_stop(stop_on_input): active_child is None
[1796556374619] request_stop(stop_on_input): sent Event::Stop res=Ok(())
[1796556374619] run_loop: Event::Stop observed
[1796556374620] pipeline_thread: run_loop exited, pausing stream
[1796556374622] pipeline_thread: dropping stream
[1796556374642] pipeline_thread: dropping pipe
[1796556374644] pipeline_thread: dropping guard
[1796556374645] SessionGuard::drop start emit_stop=true
[1796556374646] SessionGuard::drop decoder joined res=Ok(())
[1796556374647] SessionGuard::drop emitted live-state false res=Ok(())
[1796556374655] UI: event live-state running=false
[1796556374707] UI: toggleLive clicked live=false busy=null
[1796556374712] start() entered
[1796556374713] start() spawning pipeline_thread
[1796556374777] pipeline_thread: emitted live-state true, entering run_loop
[1796556374781] UI: event live-state running=true
```

This exact sequence (`request_stop(stop_on_input)` -> `live-state false` in `~30–40 ms` -> `toggleLive clicked live=false` `50–120 ms` later -> `start() entered`) repeated identically across 10 consecutive Stop clicks (`...74617`, `...88090`, `...91242`, `...93376`, `...94441`, `...95225`, `...95865`, `...97284`, `...98006`, `...98561`, `...99452`). Prior to Option B, `final_flush` took >1.5 s so `mouseup` still saw `live=true`; once Option B made Stop finish in ~30 ms, `mouseup` landed after `live` had already become `false`.

---

## 2. Exact Fix Applied

### `src/App.tsx`
- **Captured Start/Stop intent on `pointerdown`** (`src/App.tsx#L247-L250`, `#L401-L432`, `#L697-L713`, `#L854-L870`):
  - Added `pointerActionRef = useRef<"start" | "stop" | null>(null)` and `startingRef = useRef(false)`.
  - Both the Floating pill Start/Stop button (`#L697-L713`) and the Full mode Start/Stop button (`#L854-L870`) record `pointerActionRef.current = live ? "stop" : "start"` in `onPointerDown`, clear it on `onPointerCancel` and `onKeyDown` (so keyboard activation via Space/Enter still uses live state).
  - `toggleLive()` (`#L401-L432`) resolves `const action = pointerActionRef.current ?? (live ? "stop" : "start")` and resets `pointerActionRef.current = null`. When `action === "stop"`, it calls `live_stop` / `live_is_running` and returns without ever restarting — even if `stop_on_input` already stopped the session on `mousedown` before `mouseup`/`click` fired.
  - Added `startingRef` guard (`#L418-L431`) to ignore duplicate `start` clicks while `live_start` is still initializing, without blocking an immediate `stop` click.

### `src-tauri/src/lib.rs` & `src-tauri/src/live.rs`
- Removed the temporary `diag_log` / `live_diag_log` instrumentation after capturing the repro log, leaving all Option B hard-cancel logic (`run_whistle_cancellable`, `active_child`, `stop_requested`, `discard_utterance`, `SessionGuard::drop` + `decoder_handle.join()`) intact.

---

## 3. Verification Results

| Check | Outcome | Observed Result |
| --- | --- | --- |
| Temporary logging repro (`%TEMP%\whistle_stop_debug.log`) | **Captured** | Confirmed 10/10 Stop clicks triggered `stop_on_input` on `mousedown` (~30 ms to `live-state false`) followed by `toggleLive clicked live=false` (`50–120 ms` later) restarting `start()`. |
| `cmd /c "npm run build"` (`tsc && vite build`) | **Passed** | Built `dist/` in `361ms` with zero TypeScript or Vite errors after final edits. |
| Standalone Rust unit tests (`agreement.rs`, `sanitize.rs`) | **Passed** | `agreement.rs`: 3 passed, 0 failed (`0.00s`); `sanitize.rs`: 4 passed, 0 failed (`0.00s`). |
| `cargo check --no-default-features` & binary timestamp | **Passed** | `cargo check --no-default-features` finished in `1.25s` with 0 errors; `src-tauri/target/debug/whistle-dictation-app.exe` rebuilt at `12:31:20 PM` (`27,842,048` bytes) after final edits. |
| Manual test: 1-click Stop mid-decode + 3x across timing points | **Pending user confirmation** | This agent shell runs on an isolated headless desktop (`WinSta0\exebox-...`) and cannot click the live GUI window; please start/relaunch `bun run tauri dev` (or `cmd /c "npm run tauri dev"`) to verify interactively. |
| Manual test: natural-pause `final_flush` & Stop-then-immediate-Start | **Pending user confirmation** | `UTTERANCE_END` -> `end_utterance()` and `SessionGuard::drop` decoder join are unchanged; ready for live verification on desktop. |

---

## 4. Residual Edge Cases

- **UI-thread stall >30 ms between `WM_LBUTTONDOWN` and `pointerdown`:** In normal execution `pointerdown` fires within ~1–2 ms of `WM_LBUTTONDOWN`, well before `stop_on_input`'s 30 ms poll + ~30 ms teardown delivers `live-state false`. Only if the WebView2 UI thread stalled for >30–60 ms before processing `WM_LBUTTONDOWN` could `live-state false` arrive prior to `pointerdown`.
- **`stop_on_input` still stops on clicks anywhere else:** Because `stop_on_input` was kept untouched, clicking outside the Stop button (or in another app) continues to stop dictation as designed, while clicking the Stop button itself never restarts on mouse release.
