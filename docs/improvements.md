# Whistle Dictation — Codebase Improvements & Validation

Engineering audit of `src/` and `src-tauri/src/` documenting concrete bugs, pipeline gaps, UX issues, and maintainability improvements, along with the reason for each.

---

## 1. Bugs & State Desynchronization

> **Status:** Items **1.1–1.7**, **2.1**, and **2.2** are **FIXED** (verified via `tests/bugs.test.tsx`, `cargo test --lib`, and `npm run build`; see `docs/done.md`). Item **2.4** is an architectural/external-binary limitation (see `docs/troubleshooting.md` & `docs/roadmap.md` Slice 4), so the next active TDD targets are **2.3, 2.5, and 3.1**.

### 1.1 Active VAD badge never highlights in CSS — **FIXED (2026-12-11)**
- **Where:** `src/App.css` (`L394-401`), `src/App.tsx` (`L713`, `L935`), `src-tauri/src/live.rs` (`L54-60`)
- **Issue:** `VadState` in Rust serializes (`#[serde(rename_all = "lowercase")]`) as `"silence"`, `"speaking"`, and `"hangover"`. `App.tsx` binds `data-state={live ? vad : "off"}` on `.vad`, but `src/App.css` targets `.vad[data-state="speech"]` instead of `.vad[data-state="speaking"]`.
- **Reason:** Because `"speech"` never matches `"speaking"`, the VAD status pill never switches to the `--accent` highlight while the user is actively speaking.

### 1.2 `Alt+Space` hotkey ignores selected language, skips UI session state, and can race with file transcription — **FIXED (2026-12-11)**
- **Where:** `src-tauri/src/live.rs` (`L142-156`, `L447-457`, `L529-611`), `src/App.tsx` (`L349-351`, `L419-447`)
- **Issue:**
  1. `toggle_from_hotkey` hardcodes `start(app.clone(), None)`, ignoring whatever language the user selected in Settings.
  2. `App.tsx` only increments `sessionRef.current`, resets `xruns`, clears `error`, and sets `liveInfo` inside `toggleLive()` (the button click path). When a session starts via `Alt+Space`, `live-state` flips `capturing: true` without emitting `LiveInfo` or running `toggleLive()`, leaving `Input`/`Buffer` telemetry stale or `"-"`, preserving old `xruns`, and merging new hotkey segments into the previous paragraph (`joinBreak` checks `prev.session !== next.session`).
  3. `toggle_from_hotkey` does not check whether `transcribe_audio_file` or `transcribe_fixture` is currently running (unlike the UI buttons, which use `controlsLocked`).
- **Reason:** Global hotkey starts should honor the same user settings, session boundaries, telemetry updates, and mutual-exclusion guards as UI-triggered starts; otherwise users silently get auto-detect instead of their chosen language, broken paragraph breaks, and concurrent `cactus.exe` CPU contention.

### 1.3 Duplicate React keys in the Pipeline stage inspector tick table — **FIXED (2026-12-11)**
- **Where:** `src/App.tsx` (`L325-327`, `L1007`), `src-tauri/src/live.rs` (`L930`, `L1060`)
- **Issue:** `Pipeline::new` resets `self.tick = 0` at the start of every live session, so each session emits `tick` values `1, 2, 3...`. Meanwhile, `App.tsx` appends ticks across sessions (`prev.slice(-(MAX_TICKS - 1))`) and renders `<tr key={t.tick}>`.
- **Reason:** After starting a second session, `ticks` holds multiple rows with identical `tick` numbers (`key={1}`, `key={2}`, etc.), triggering React duplicate-key warnings and potential row rendering/reconciliation bugs. Keying rows by `${t.utterance}-${t.tick}` (or a session-scoped ID) prevents collisions.

### 1.4 File/fixture runs wipe the live transcript and hide raw runner output — **FIXED (2026-12-11)**
- **Where:** `src/App.tsx` (`L30-38`, `L481-505`), `src-tauri/src/lib.rs` (`L65-75`)
- **Issue:** `runFile` called `setSegments([{ ..., confirmed: r.text, raw: r.text }])`, replacing the existing transcript array. Additionally, the TypeScript `TranscriptResult` type omitted `runner_text` (which `lib.rs` returns) and stored sanitized `r.text` in `seg.raw`.
- **Reason:** Testing a fixture or transcribing an audio file unintentionally destroys the user's dictated live transcript, and switching the inspector to "Raw runner output" still displays sanitized text rather than `runner_text`.
- **Fix:** Added `runner_text?: string` to `TranscriptResult`, appended file/fixture segments in `runFile` with a fresh `sessionRef.current`, and set `raw: r.runner_text ?? r.text`. Covered by `tests/bugs.test.tsx` (`1.4a`, `1.4b`).

### 1.5 Early 1–2 word revision in `LocalAgreement-2` freezes confirmation for the whole utterance — **FIXED (2026-12-11)**
- **Where:** `src-tauri/src/agreement.rs` (`L58-76`, `L104-182`)
- **Issue:** `find_anchor`'s secondary fallback (when the trailing confirmed word was substituted or dropped) only ran when `n >= 3` (`confirmed.len() >= 3`). Also, `lcp_len` did not require `!norm(x).is_empty()` like `words_match_norm` does.
- **Reason:** If only 1 or 2 words have been confirmed and a subsequent hypothesis revises one of them (e.g., `"won"` → `"one"`), `find_anchor` returns `AnchorMethod::Failed`, forcing `lcp_len = 0` on every remaining 2 s tick until `final_flush`—freezing incremental typing and tentative confirmation for up to 30 seconds.
- **Fix:** Added `!nx.is_empty()` check in `lcp_len` and extended `find_anchor` fallback to handle `n == 2` (`confirmed[0..1]`) and `n == 1` (`prev_tail[..2]`). Covered by `agreement::tests` (`early_one_word_revision_recovers_via_prev_tail`, `lcp_len_ignores_empty_normalized_tokens`).

### 1.6 Synchronous `live_debug_files` freezes the UI thread via `ffprobe` subprocesses — **FIXED (2026-12-11)**
- **Where:** `src-tauri/src/live.rs` (`L304-325`), `src-tauri/src/lib.rs` (`L173-220`)
- **Issue:** `live_debug_files` was a synchronous `#[tauri::command]` (not `async` + `spawn_blocking`). When inspecting a custom path, it ran `ffprobe -version` and then spawned `ffprobe` once per non-WAV file sequentially on the command thread.
- **Reason:** On folders containing many compressed audio files (`.mp3`, `.m4a`, etc.), spawning dozens of synchronous subprocesses freezes the Tauri UI/IPC thread until all probes finish.
- **Fix:** Made `live_debug_files` `async` and delegated directory scanning + `ffprobe` execution to `tauri::async_runtime::spawn_blocking`. Covered by `tests/bugs.test.tsx` (`1.6`).

### 1.7 Release builds hardcode compile-time `CARGO_MANIFEST_DIR` paths — **FIXED (2026-12-11)**
- **Where:** `src-tauri/src/lib.rs` (`L32-77`), `src-tauri/tauri.conf.json` (`L27-31`)
- **Issue:** `VENDOR_DIR` and `FIXTURE_WAV` used `concat!(env!("CARGO_MANIFEST_DIR"), ...)` and `tauri.conf.json` had no `bundle.resources` configuration.
- **Reason:** Packaged release binaries look for the developer's source-tree absolute path instead of bundled application resources, so `cactus.exe`, `whistle.cact`, and the fixture fail on any other machine or moved directory.
- **Fix:** Added `bundle.resources` in `tauri.conf.json` and `resolve_vendor_dir` / `resolve_fixture_wav` using `resource_dir()` + executable-dir fallback in `lib.rs`. Covered by `tests/bugs.test.tsx` (`1.7`) and `lib::tests`.

---

## 2. Live Audio Pipeline, VAD & Input-Stop Reliability

### 2.1 `stop_on_input` is overly broad, lacks a startup grace period, and fights the UI — **FIXED (2026-12-11)**
- **Where:** `src-tauri/src/live.rs` (`L457-534`)
- **Issue:** `stop_on_input` polled `GetAsyncKeyState` globally across `1..=0xFE` every 30 ms right after a single `input_pressed()` flush, with no startup grace window and no exclusion for Whistle's own window or non-typing keys (mouse clicks, media/volume keys, lock keys).
- **Reason:** Clicking Whistle's own Stop/Settings/mode buttons triggered `stop_on_input` (requiring the fragile `pointerActionRef` workaround on Stop buttons while still breaking other controls), and releasing `Alt` slightly before `Space` on `Alt+Space` could immediately cancel a just-started session.
- **Fix:** Added `INPUT_STOP_GRACE` (450 ms), `own_window_focused(&app)` check, and `should_count_vk` filtering lock/media/reserved keys. Covered by `tests/bugs.test.tsx` (`2.1`) and `live::tests::should_count_vk_filters_modifiers_locks_and_media_keys`.

### 2.2 Single-frame broadband RMS VAD triggers false decodes and freezes the noise floor during speech — **FIXED (2026-12-11)**
- **Where:** `src-tauri/src/live.rs` (`L1020-1152`)
- **Issue:** Any single 30 ms frame with `rms > (self.floor * 3.0).max(0.01)` entered `Speaking` immediately, and `self.floor` updated only in `VadState::Silence`.
- **Reason:** Desk bumps, keystrokes, or mouse clicks triggered full 1.7 s hangover utterances and `cactus.exe` invocations that could hallucinate words into the focused app. Freezing `self.floor` outside `Silence` allowed rising fan/room noise during speech to latch the utterance open until `MAX_WINDOW`.
- **Fix:** Extracted `VadTracker` with `VAD_ONSET_FRAMES = 3` (90 ms onset hold), enter/stay hysteresis, and rolling 5th-percentile `update_floor` updated across all VAD states. Covered by `tests/bugs.test.tsx` (`2.2`) and `live::tests::vad_rejects_single_frame_spike_and_adapts_floor_during_hangover`.

### 2.3 `cut_window()` at 30 s clips words mid-speech and can emit silence-only utterances
- **Where:** `src-tauri/src/live.rs` (`L984-986`, `L1032-1037`)
- **Issue:** `cut_window()` clears `self.buf` with zero overlap/preroll and increments `self.utterance`, resetting `Agreement`. If triggered while `self.state == VadState::Hangover`, `state` stays `Hangover` with an empty buffer.
- **Reason:** Words spoken across the 30 s mark are cut in half without context, and hitting 30 s during trailing silence leaves `Hangover` active so the remaining silence is flushed as a separate empty-speech utterance (risking hallucinations).

### 2.4 Per-tick `cactus.exe` spawning and full-window re-decoding
- **Where:** `src-tauri/src/live.rs` (`L1138-1156`), `src-tauri/src/lib.rs` (`L422-559`), `src-tauri/vendor/cactus/cactus.h` (`L16-80`)
- **Issue:** Each 2 s tick writes a WAV file to disk, spawns `cactus.exe`, reloads `whistle.cact` (16.9 MB), and re-decodes 0..30 s from scratch.
- **Reason:** Repeated process startup, model loading, and growing decode windows drive up `process_ms`, cause `queued_ticks` skips on longer utterances, and increase CPU contention with the capture thread. Keeping the model warm (via a persistent worker or `llvm-mingw` FFI against `libcactus.a`, noting the `libc++` vs `libstdc++` constraint in `docs/troubleshooting.md`) and bounding the decode window (`docs/roadmap.md` Slice 4) would substantially cut latency.

### 2.5 Full-file WAV buffering and inconsistent float-to-i16 conversion
- **Where:** `src-tauri/src/lib.rs` (`L261-294`, `L335-338`), `src-tauri/src/live.rs` (`L945`)
- **Issue:** `decode_wav_to_mono_f32` reads the entire `data_size` payload into a `Vec<u8>` at once; `live.rs` truncates `(x.clamp(-1.0, 1.0) * 32767.0) as i16` without `.round()`, whereas `lib.rs` uses `.round() as i16`.
- **Reason:** Streaming/chunked WAV reading bounds memory usage on large files, and sharing a single conversion helper eliminates subtle sample rounding discrepancies.

---

## 3. Typing, Storage & UX

### 3.1 Unnecessary modifier `KEYUP` events and unchunked `SendInput` batches
- **Where:** `src-tauri/src/typing.rs` (`L78-99`)
- **Issue:** `type_text` emits `KEYEVENTF_KEYUP` for all 11 `MODIFIER_KEYS` on every typed chunk regardless of whether they are pressed, and submits the entire string in a single `SendInput` call.
- **Reason:** Synthesizing stray modifier key-ups when no modifier is held can confuse VMs, RDP sessions, or games, and chunking very large flushes avoids overwhelming target input queues.

### 3.2 Unbounded debug audio disk growth
- **Where:** `src-tauri/src/live.rs` (`L34`, `L1117-1135`)
- **Issue:** `DEBUG_AUDIO_DEFAULT = true` permanently saves every utterance's final WAV to `%APPDATA%\com.whistle.dictation\debug_audio` without retention limits, rotation, or an in-app cleanup button.
- **Reason:** Normal usage quietly accumulates hundreds of megabytes of WAV files on disk.

### 3.3 Non-persisted settings, missing live Copy action, and non-cancellable batch runs
- **Where:** `src/App.tsx` (`L131`, `L236-248`, `L576-600`, `L835-869`)
- **Issue:**
  1. `theme`, `language`, `allowCommas`, `destination`, `showDrafts`, and `debugAudio` reset to defaults on every restart.
  2. `MAX_SEGMENTS = 20` silently drops older utterances from the live canvas, yet the Dictation tab has no Copy/Export button.
  3. `transcribeAll` in the Debug Audio tab loops sequentially with no Cancel control.
- **Reason:** Users lose preferences on every launch, can lose earlier dictated text after ~20 pauses without a quick copy action, and cannot abort a long batch run cleanly.

---

## 4. Maintainability, Tooling & Testing

### 4.1 Limited automated test coverage for `lib.rs`, `live.rs`, and `typing.rs`
- **Where:** `docs/troubleshooting.md` (`L37-42`), `src-tauri/src/agreement.rs` (`L6`), `src-tauri/src/sanitize.rs` (`L5`)
- **Issue:** `cargo test` on the Tauri crate exits with `STATUS_ENTRYPOINT_NOT_FOUND` (`0xc0000139`, `comctl32` v6 manifest issue with `tauri-plugin-dialog`), leaving WAV header parsing, resampling, VAD/windowing, and typing logic untested.
- **Reason:** Extracting pure audio/WAV/VAD logic into a non-Tauri crate (or embedding the v6 manifest in the test harness) enables fast, automated `cargo test` verification across the core pipeline.

### 4.2 Monolithic files, unused CSS rules, and dual JS lockfiles
- **Where:** `src/App.tsx`, `src-tauri/src/live.rs`, `src/App.css` (`L268-325`, `L363-369`, `L516-519`), `bun.lock`, `package-lock.json`
- **Issue:** `App.tsx` (1,307 lines) and `live.rs` (1,324 lines) combine multiple unrelated responsibilities; `App.css` retains dead selector rules (`.words`, `.word`, `.timeline`, `.field`, `.settings input[type="range"]`); both `bun.lock` and `package-lock.json` exist at the repository root.
- **Reason:** Splitting `App.tsx` and `live.rs` into focused components/modules, removing dead CSS, and standardizing on a single lockfile reduces cognitive load and dependency drift.
