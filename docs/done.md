# Done

## 2026-12-13 Step 3: decode from the end of the last confirmed word

- Live decodes now ask for `word_timestamps`. The decoder keeps a sample offset for the current
  utterance and decodes only the audio after the last confirmed word, so the decode length does not
  grow with the session.
- The next decode starts 400 ms before the end of the last confirmed word (`OVERLAP_SAMPLES`), so
  the model hears where that word ended and does not misread the next one.
- `strip_context` removes the words the overlap repeats before the comparison, so nothing is typed
  twice. It ignores case and punctuation, and still drops the context when the head word is misread.
- `confirmed_timed` matches the confirmed words to the model's timestamps in order and returns each
  end time. When a word has no timestamp, the start stays where it is, so the pipeline falls back to
  the whole window instead of guessing.
- `Agreement::rebase` starts a fresh comparison at the new window and carries the tentative words, so
  the next tick confirms them at once. Without it, every window would spend one tick learning words
  it already had.
- A tail shorter than 120 ms is not decoded. The next tick carries it.
- Debug WAVs now hold the decoded slice, so the file matches what the model heard.
- Verified: `cargo build`, `cargo test --lib`, `npm run build`.
- Not verified: `process_ms` in a real long session, and the spelling of the first word after a move.

## 2026-12-13 Step 2: pause cuts, silence trim, and one latency number

- A pause of 1.0 s inside an utterance now ends the decode window (`cut_at_pause`). The speech goes
  out at once, and the pause becomes the 400 ms lead-in of the next window. A cut needs 3 s of audio,
  so short phrases stay in one decode. The hard cap dropped from 30 s to 15 s.
- A window that holds only the silence left by a pause sends no decode, so the model never gets
  audio without speech.
- `trim_trailing_silence` drops the silence after the last speech frame and keeps 210 ms. Every job
  now sends the trimmed samples, so the decode window and `window_sec` match what the model hears.
- New `e2e_ms` per tick: last speech frame to the text in the target app, or to the panel when
  typing is off. Logged as `tick_latency`, and shown in the telemetry bar, the stage inspector, and
  the tick table.
- Verified: `cargo build`, `cargo test --lib`, `npm run build`.
- Not verified: the new numbers with a real microphone session, and the effect on long dictation.

## 2026-12-13 Personal dictionary, and the Wispr Flow gap note

- Wrote `docs/whisprflow-gap.md`: what Wispr Flow does, what this app does, the seven gaps, and the order to close them.
- Added a Settings list, **Names and terms**, one entry per line. The list caps at 200 entries of 60 characters, and duplicates are dropped.
- `LiveState` keeps the list. Live decodes read it on every tick, so a change applies to the next decode. File and fixture decodes use the same list.
- `transcribe_pcm_cancellable` now takes the list, sends it to the worker as newline-separated `keywords`, and runs `apply_personal_terms` on the text after `sanitize_transcript_text`.
- `apply_personal_terms` matches whole words, ignores case, replaces with the spelling the user typed, and tries longer terms first. A term needs two or more letters or digits to match.
- New commands: `live_terms_config`, `live_set_terms`. The front end stores the raw text in `localStorage` and sends it 400 ms after the last edit.
- Verified: `npm run build`, `cargo build`, and `cargo test --lib`.
- Not verified: the new field in the running app, and keyword spelling with the real model.

## 2026-11-30 Slice 1 prep: Tauri scaffold and GNU linker

- Scaffolded Tauri 2 React-TS app (create-tauri-app 4.7.5) into repo root; renamed to `whistle-dictation-app`.
- Added rustup override `stable-x86_64-pc-windows-gnu` on `src-tauri` only. Reason: no MSVC Build Tools on this machine, MinGW gcc 16.1.0 already present, and `libcactus.a` is likely GNU-built (unconfirmed).
- Removed `cdylib` from `[lib] crate-type` to fix MinGW export-ordinal overflow (see troubleshooting.md). Base binary now links.
- Created `src-tauri/vendor/cactus/` and `src-tauri/fixtures/`. Cactus artifacts not yet supplied.

## Slice 1 step 1: stage and inspect Cactus artifacts

- Staged `cactus.h`, `libcactus.a`, and `whistle.cact` from `whistle/` into `src-tauri/vendor/cactus/`. No WAV clip exists in `whistle/` yet, so `src-tauri/fixtures/` only has `.gitkeep`.
- The local `cactus.h` is newer than the release copy I fetched earlier. It adds `cactus_render` and `cactus_set_threads`. Used the local copy as the source of truth.
- Inspected `libcactus.a` with `nm`/`ar`/`objdump`. It contains all 14 `cactus_*` exports and needs libc++. Probe link against MinGW gcc failed (see troubleshooting.md). Stopped before `build.rs` and FFI code, per the ABI gate.

## Slice 1: transcribe_fixture via cactus.exe (no FFI)

- Chose the native runner path over FFI. `libcactus.a` needs libc++ and this machine can't install LLVM-MinGW, so `build.rs` is untouched. The runner is `src-tauri/vendor/cactus/cactus.exe`.
- Runner usage (from `cactus.exe --help`): `cactus.exe --model whistle.cact --audio clip.wav`. It prints one JSON line to stdout: `{"text":...,"language":...,"ttft_ms":...,"decode_tps":...}`.
- Copied `cactus.exe` into `src-tauri/vendor/cactus/`. Added `src-tauri/vendor/` to the root `.gitignore`.
- No WAV existed in the workspace. Generated `src-tauri/fixtures/test_16k_mono.wav`: 2 s of silence, 16 kHz, mono, 16-bit PCM (64,044 bytes). Silence gives an empty transcript, so it only proves the pipeline. A real speech clip is still needed.
- Added `transcribe_fixture` in `src-tauri/src/lib.rs`. It runs `cactus.exe` in `tauri::async_runtime::spawn_blocking` and returns stdout, plus stderr when present. Errors include exit status and both streams. Used Tauri's runtime to avoid adding `tokio` as a direct dependency.
- Replaced the template `greet` command and UI in `src/App.tsx` with a "Test Whistle Fixture" button and output readout.
- Verified: `npm run build` exit 0. `cargo build` (GNU toolchain) exit 0, `whistle-dictation-app.exe` linked. Ran `cactus.exe` directly on the fixture: exit 0, JSON output as expected.
- Not verified: the button click in the running app (needs a manual `npm run tauri dev` run), and real speech recognition.

## Slice 1: real speech fixture and parsed transcript UI

- Added `whistle/` to the root `.gitignore`. It duplicates the vendor binaries, weights, and wasm.
- Replaced the silent fixture with speech from Windows `System.Speech` (built in, no installs). Output format is PCM, mono, 16,000 Hz, 16-bit, 5.4 s. The header was checked by walking the RIFF chunks.
- Ran `cactus.exe --model whistle.cact --audio test_16k_mono.wav` on it. Output: `{"text":"Whistle Speech Test. The quick brown fox jumps over the lazy dog.","language":"en","ttft_ms":256.0,"decode_tps":597.3}`. Non-empty, and the words match the prompt.
- `transcribe_fixture` now parses the runner JSON with `serde_json` into a `Transcript` struct: `text`, `language`, `ttft_ms`, `decode_tps`, plus `raw` and `stderr`. A parse failure returns an error with the raw output attached.
- The UI shows the transcript text prominently, with a fallback message when it's empty. Metadata appears on one line. Raw JSON and stderr sit in a native `<details>` element.
- Decision: parse in Rust, not in the frontend. The typed struct makes a malformed runner output fail loudly, and the UI only handles one shape.
- Verified: `npm run build` exit 0. `cargo build` (GNU toolchain) exit 0.
- Not verified: clicking the button in the running app. The live path differs from the direct runner call only in the JSON parse, which uses standard serde derives on the same fields.

## Slice 1.5: calm dictation UI mockup wired to the Whistle fixture

- Inspected first. `reference/App.jsx` uses Tailwind classes and `lucide-react` icons. Neither is installed in this repo, and the no-new-dependencies rule applies. So the design is rebuilt in plain CSS with `--` design tokens in `src/App.css`, and icons are dropped. Tokens drive light and dark via `data-theme` on `.app`.
- `src/App.tsx` implements three view modes:
  - Full: top bar (title, status chip, mode switcher, theme toggle, settings toggle), transcript canvas with confirmed and draft words, timeline bar, telemetry strip, action bar, collapsible settings, and a `<details>` diagnostics drawer.
  - Floating: in-app draggable pill with status, VAD, snippet, Start/Pause, Test, Expand, and Hide. Drag works with the pointer, and arrow keys nudge it. This is a preview, not an OS always-on-top window.
  - Hidden: a card that shows the shortcut hint and restore buttons. There is no system tray yet.
- `Test Whistle Fixture` still calls `invoke("transcribe_fixture")` unchanged. Its parsed `text`, `language`, `ttft_ms`, `decode_tps`, `raw`, and `stderr` are preserved. Confirmed words populate the canvas, and TTFT and decode show in telemetry.
- Dictation Start/Stop is a local simulation. It uses a fixed sample sentence, drafts that confirm, and a simulated VAD and level meter. Delay and stability are estimates from the speed slider and are labeled `(sim)`.
- Settings: model (tiny, base, whistle; whistle default and labeled with its 7 languages; tiny and base are marked preview only), speed vs accuracy, language, draft toggle, and text destination. Destination and language only change local state; routing is not implemented.
- Keyboard: Alt+Space toggles dictation, Alt+Shift+D toggles Full and Floating. These work only while the window has focus.
- Decision: the reference's `large` model is left out, since the request named tiny, base, and whistle.
- Verified: `npm run build` exit 0 (strict `tsc`, then Vite). No Rust changes in this slice.
- Not verified: a visual check in the running app, the keyboard shortcuts, the drag interaction, and WCAG contrast. Those need manual testing.

## Slice 2: real audio file picker and WAV validation

- Investigated first. `cactus.exe --help` has no `--language` flag. The option is `--audio-language <code>`, so the command passes that. `--language` would have been rejected.
- Added `tauri-plugin-dialog` pinned to `=2.8.4` in `src-tauri/Cargo.toml`, and `@tauri-apps/plugin-dialog` pinned to exact `2.8.4` in `package.json` (`npm install --save-exact`). Added `dialog:default` to `src-tauri/capabilities/default.json`. Registered the plugin in `lib.rs`.
- `src-tauri/src/lib.rs`:
  - `run_whistle` is the shared runner for both commands: it spawns `cactus.exe`, parses the JSON with `serde_json`, and returns `TranscriptResult`. On Windows it sets `CREATE_NO_WINDOW` so no console flashes.
  - `read_wav_format` reads only the RIFF header and `fmt ` chunk. It skips odd-sized chunks with the pad byte and decodes WAVE_FORMAT_EXTENSIBLE through its SubFormat GUID.
  - `validate_whistle_wav` requires PCM, mono, 16000 Hz, 16-bit. Errors use the format from the brief, e.g. `Unsupported WAV format: detected 48000 Hz, 2 ch, 16-bit. Whistle requires 16000 Hz, mono, 16-bit PCM WAV.` Non-PCM adds the format tag.
  - `transcribe_audio_file(path, language)` validates, then runs. `language` is checked against the 7 Whistle codes before it reaches the process argument list.
  - `transcribe_fixture` is unchanged in behavior, now sharing `run_whistle`.
- Deviation from the brief: `transcribe_audio_file` takes no `tauri::AppHandle`, since it was unused. It takes `language: Option<String>` instead.
- `TranscriptResult` replaces the Rust and TypeScript `Transcript` name.
- `src/App.tsx`: "Transcribe Audio File..." opens the native picker, filtered to `*.wav` with an All files option. Picking a file shows its name (full path on hover) and runs the transcription. Cancelling does nothing. Language select gained an Auto-detect option (default). Auto omits the language flag.
- Failures keep the previous transcript, result, and diagnostics. Only the error alert changes.
- Verification:
  - `npm run build` exit 0.
  - `cargo +stable-x86_64-pc-windows-gnu build` exit 0. Linked `whistle-dictation-app.exe`.
  - User ran the app and confirmed it works.
- Temporary unit tests for the WAV validator were added, but the test harness crashes at load (see troubleshooting.md). I removed them rather than leave code that can't run. The validator's error messages and the extensible and odd-chunk paths are not covered by a runnable check yet.

## Slice 3: live microphone dictation with 2 s ticks, VAD gating, LocalAgreement-2, and stage diagnostics

- Pipeline (all Rust, `src-tauri/src/live.rs`):
  - Capture: cpal 0.18.2 default input device. Accepts F32 and I16 sample formats and downmixes to mono.
  - Resample: rubato 0.16.2 `FftFixedIn` to 16,000 Hz when the device rate differs. Skipped when it's already 16 kHz.
  - VAD: 30 ms frames, RMS against a slow noise floor (threshold `max(3 x floor, 0.01)`). States `silence`, `speaking`, `hangover`. 250 ms pre-roll, 500 ms hangover.
  - Ticks: every 2 s while speaking or in hangover. No ticks during silence. Skipped while a decode is still running. Missed intervals are counted in `queued_ticks`.
  - Forced cut at 30 s of audio, then speech continues in a new utterance.
  - Decode: one decoder thread runs `cactus.exe` (via the shared `run_whistle`) on a temp 16 kHz mono 16-bit WAV. It is the only thread that calls the runner.
  - LocalAgreement-2 in `src-tauri/src/agreement.rs`: a word is confirmed when two consecutive hypotheses agree on it (longest common prefix, normalized for case and punctuation). Confirmed words never change. Final flush on hangover end, stop, or forced cut.
- Events: `live-level` (about 11 Hz: rms and VAD state), `live-tick` (full per-tick payload), `live-state` (running on or off), `live-error`.
- Commands: `live_start(language)` and `live_stop()`. Only one session at a time.
- Diagnostics: each tick carries the Audio/VAD, Runner/model, and LocalAgreement-2 fields. The UI's "Pipeline stage inspector" shows the latest tick by stage, and a log of the last 20 ticks. Its toggle switches the transcript and log between the LocalAgreement-2 output and raw runner output.
- UI (`src/App.tsx`): the simulated dictation is removed, including the sample text, the speed slider, and the simulated delay and stability values. Start live dictation replaces it. Alt+Space toggles live. The input level and VAD indicators are real. The file and fixture buttons are disabled while live dictation runs.
- Decisions:
  - rubato pinned to 0.16.2, not 5.x. 5.x requires `audioadapter` buffer crates. The 0.16 `Vec<Vec<f32>>` API is simpler, and nothing in this app needs the newer features.
  - Utterance ids are Unix milliseconds, so ids from earlier sessions can't collide with new ones in the UI.
  - The mic selector is gone. Only the default input device is used. Device selection is a later slice.
- Verification:
  - LocalAgreement-2 unit tests: 3 of 3 pass. Run standalone with `rustc --test` on `agreement.rs`, which avoids the Tauri test harness problem (see troubleshooting.md).
  - `cargo +stable-x86_64-pc-windows-gnu build`: exit 0. The only warning is the existing manifest warning.
  - `npm run build`: exit 0.
- Not verified: a live microphone session. The pipeline needs a real mic run to check VAD thresholds, tick timing, and `process_ms` against the 2 s interval.

## Slice 3 fix: underrun or overrun no longer ends live dictation

- cpal `ErrorKind::Xrun` is a warning, not a fatal error. It emits `live-warning`, the UI shows it as a notice, and the `xruns` count appears in the stage inspector's Audio/VAD section. Other stream errors still stop the session.
- Live decodes use `cactus.exe --threads 2` (`LIVE_THREADS`), leaving cores free for capture. File and fixture runs keep the default. `run_whistle` takes an optional thread count.
- Verification: `cargo +stable-x86_64-pc-windows-gnu build` exits 0 (binary is newer than the edited sources). `npm run build` passes (tsc and Vite ran to completion).
- Not verified: whether the xruns stop. The thread-count change is a hypothesis. Check `xruns` during a live session.

## Slice 3 fix 2: allocation-free capture callback, fixed buffer size, and xrun notice

- Investigated: the xrun source is the cpal input callback in `open_input` (`live.rs`). The callback allocated a `Vec` and sent it over `mpsc` for every buffer. The error callback allocated a `String` per event. No resampling, file I/O, or locks ran in the callback.
- Changed:
  - Buffer recycling: the callback takes a buffer from a pool. The pipeline returns each buffer after use (`run_loop`). New buffers are only made if the pool runs dry.
  - Buffer size: `BufferSize::Fixed(LIVE_BUFFER_FRAMES = 1024)` when the device's advertised range includes it. Otherwise, or if the driver rejects it, `BufferSize::Default`. Reported as `buffer` in `LiveInfo` and shown in the telemetry strip.
  - Xrun events: `Event::Xrun` increments a counter and emits `live-xrun { total }`. The UI shows a non-blocking notice with the count. Fatal errors still stop the session with an alert.
  - `run_whistle` (shared by live, file, and fixture paths) is unchanged apart from taking the optional thread count from the previous fix.
- Verification: `cargo +stable-x86_64-pc-windows-gnu build` exits 0, with only the pre-existing manifest warning. `npm run build` exits 0.
- Not verified: whether the xruns stop on your machine. Check the `xruns` count and the `Buffer` value during a live session.

## Slice 3 fix 3: sentence continuity (endpointing and inline joining)

- Found: the VAD ended an utterance after 500 ms of silence (`HANGOVER`). That flushed the audio buffer and reset LocalAgreement-2, so a breath split a sentence. The UI also made each utterance its own `<p>`, which put a paragraph break on every flush.
- Endpointing (`src-tauri/src/live.rs`):
  - `PAUSE_HANG` = 550 ms: ticks pause after this much silence. The utterance stays open.
  - `UTTERANCE_END` = 1.7 s of continuous silence: final flush, then the buffer and LocalAgreement-2 state reset.
  - `PREROLL` = 400 ms (was 250 ms). At each flush, the last 400 ms of the flushed buffer is kept as the lead-in for the next utterance. It's silence, so it doesn't repeat committed words.
  - Speech resuming inside the 1.7 s window continues the same utterance, with the same agreement state.
- Joining (`src/App.tsx`):
  - One inline transcript paragraph instead of one `<p>` per utterance.
  - Segments join with a single space. A paragraph break (two `<br>`) is used only when the pause before a segment is over `PARAGRAPH_GAP_MS` = 3000 ms, or when a new session starts (each Start).
  - Pause length comes from `speech_end_ms`, the wall-clock time of the last speech frame (new `TickEvent` field), compared with the next utterance's start (its id, unix ms).
- Unchanged: the 2 s tick, LocalAgreement-2, `cactus.exe`, the 30 s forced cut, and the file and fixture commands.
- Trade-offs:
  - No ticks run during pauses over 550 ms. Tentative words from before a pause stay tentative until the flush at 1.7 s of silence. Words can appear to lag for up to about 1.7 s.
  - Each flush decodes up to 1.7 s of trailing silence, so decodes after pauses cost a little more.
- Verification: `cargo +stable-x86_64-pc-windows-gnu build` exit 0 (only the pre-existing manifest warning). `npm run build` exit 0.
- Not verified: a live session. Check that a breath keeps the sentence in one segment, and that a pause over 3 s starts a new paragraph.

## Slice 3 debug audio: save each decode window as the exact WAV cactus.exe reads

- Found: live dictation wrote one temp file per process (`temp_dir()/whistle_live_<pid>.wav`), overwrote it every tick, and deleted it when the session ended. Debug files use a different folder and names, so they can't collide with it or be wiped by it.
- Toggle: `save_debug_audio` is `DEBUG_AUDIO_DEFAULT` (`true`). The UI switch in Settings sets it at runtime through `live_set_debug_audio`, and the setting is read on every tick, so it works during a session. It resets to the default on restart. Set the constant to `false` to default to off.
- When on: each tick writes its window once, to `<app data>\debug_audio\dictation_<UTC yyyymmdd_hhmmss_mmm>_utt<utterance>_tick<NNN>.wav`, and `cactus.exe` reads that same file. The file is the exact 16 kHz mono 16-bit PCM buffer, so there's no second copy. Files are kept.
- When off: the original temp-file path runs unchanged, with no extra writes and no files kept.
- Visibility: each `live-tick` carries `debug_wav` (empty when off). The inspector's Audio/VAD section shows the latest path. Settings shows the folder.
- Location: `%APPDATA%\com.whistle.dictation\debug_audio\`. That's outside the repo. `.gitignore` also lists `debug_audio/` and `src-tauri/debug_audio/` in case they're ever written under the repo.
- Trade-offs:
  - Files are never deleted. Each one holds a whole window (up to 30 s, about 960 KB), and a window is saved on every 2 s tick. A long session can write many megabytes. Pruning is not built yet.
  - Timestamps are UTC.
- Verification: `cargo +stable-x86_64-pc-windows-gnu build` exit 0 (only the pre-existing manifest warning). `npm run build` exit 0. The UTC name calculation was checked by hand for the Unix epoch (1970-01-01).
- Not verified: a live session that writes files and plays back correctly.

## Type dictation into any app (SendInput) with a global hotkey

- Added `src-tauri/src/typing.rs`. It declares `SendInput` for user32 directly, so there's no new crate. Each character is a Unicode key event (`KEYEVENTF_UNICODE`), so the clipboard is not used and any layout works. Newlines are sent as Enter. A compile-time check pins the INPUT struct to 40 bytes, the 64-bit layout.
- Before typing, `type_text` releases Ctrl, Shift, Alt, and Win. The hotkey's modifiers would otherwise turn letters into shortcuts in the target app.
- What gets typed: only confirmed words, from the decoder after LocalAgreement-2. Tentative words are never typed, since they can change and typed text can't be reliably deleted. Chunks after the first start with a space.
- Focus rule: nothing is typed while this app's main window has focus. Otherwise a typed Space could click a button in this UI. Confirmed text produced during that time is kept in the panel only, not typed. The status line shows "paused: this window has focus".
- Global hotkey: `CommandOrControl+Shift+Space` (`HOTKEY` in `lib.rs`), via `tauri-plugin-global-shortcut` 2.4.1, pinned exactly. It acts on key press only. It starts or stops dictation without showing or focusing this window, so the target app keeps the keyboard.
- Settings: the "Text destination" control is now "Type into the focused app" (default) or "This panel only". It calls `live_set_inject`, which sets an `AtomicBool` read on every tick. The panel-only option drops the clipboard entry, since clipboard output isn't built.
- Failure handling: if Windows rejects the key events (for example, the focused app is elevated), the UI shows a "Typing failed" notice. Dictation continues.
- Verification: `cargo +stable-x86_64-pc-windows-gnu build` exit 0 on the final Rust code, with only the existing manifest warning.
- Not verified: the TypeScript build for the final frontend edits (the terminal stopped returning output). Typing into a real app, the hotkey, and the focus rule still need a manual test. Notepad is a good first target.
- Known gaps: no undo of typed text. Apps running as administrator won't accept input from this app. Password fields may accept typed text, depending on the app.

## Alt+Space global shortcut, stop dictation on keyboard or mouse input

- Alt+Space is the global toggle (`HOTKEY` in `lib.rs`). It is registered in `setup()` with `on_shortcut`, not with the plugin builder. A registration failure now shows a notice in the UI instead of aborting startup. The shortcut is unregistered on `RunEvent::Exit`.
- The in-app Alt+Space keydown handler was removed, so the global shortcut is the only trigger and cannot toggle twice.
- Registration stays in Rust, so the frontend needs no `@tauri-apps/plugin-global-shortcut` package and no global-shortcut capability permissions. The webview never calls plugin commands.
- Stop on input (`stop_on_input` in `live.rs`): a watcher thread starts with each session and polls `GetAsyncKeyState` every 30 ms. Any key or mouse button press ends the session.
  - Why polling, not a low-level hook: no hook thread to install and remove, and the watcher exits with the session. Trade-off: up to about 30 ms latency. Presses shorter than the interval are still seen, because the low bit stays set until read.
  - Ignored: modifier keys alone (`MODIFIER_KEYS` in `typing.rs`), and Space while Alt is held, so the Alt+Space hotkey does not count as input. `VK_PACKET` is ignored, which is how our typed text is sent.
  - Decision: after an input stop, the final flush still shows in the panel but is not typed. Otherwise up to about 2 s of speech could land in the window the user just clicked. `input_stopped` resets at each start. A stop by Alt+Space still types its final flush.
- Not built or run, per request. Test: a click and a key press each stop the session. Alt+Space starts without stopping at once. Alt+Space stop still types its last words. Typed text does not stop the session.

## Punctuation sanitizer for Whistle output

- Added `src-tauri/src/sanitize.rs` with `sanitize_transcript_text(raw, allow_commas)`. It keeps letters, digits, whitespace, `.` and `?`, plus `,` when allowed. Apostrophes (straight and curly) and hyphens stay only between two letters or digits. Everything else becomes a space. So quotes, dashes, brackets, colons, semicolons, `!`, and symbols go.
- Spacing and marks are tidied after mapping: runs of spaces collapse, no space sits before `.`, `?`, or `,`, repeats collapse (`...` and `..` become `.`), and leading marks are dropped. `…` becomes `.`.
- Applied once, in `run_whistle` (`lib.rs`). That covers live ticks, the file command, and the fixture. `TranscriptResult.text` is sanitized. The new `runner_text` keeps the trimmed runner output, and the live raw view shows it, so debugging still sees what Whistle returned.
- Commas are a Settings switch, "Keep commas", default off. It is stored in `LiveState.allow_commas` and resets to off on restart, like the other settings. With commas off, a comma between digits is dropped (`1,000` becomes `1000`). Otherwise it becomes a space.
- LocalAgreement-2 is unchanged. Its comparison already lowercases and drops non-alphanumerics, and it now receives sanitized tokens, so displayed tokens are clean.
- Decision: symbols become spaces rather than being deleted, so `hello—world` stays two words. The ponytail note in `sanitize.rs` covers the one known gap (`email@host` reads as two words).
- Verification: the four sanitizer tests pass, run standalone with `rustc --test` on `sanitize.rs`. That run used no Tauri code and no new installs. The full `cargo build` and `npm run build` were not run in this pass, so the wiring in `lib.rs`, `live.rs`, and `App.tsx` is checked by reading only.
- Not verified: real Whistle output through the sanitizer, the Settings switch, and the live path.

## Roadmap: future dictation features recorded as vertical slices

- Added `docs/roadmap.md`. The repo had no roadmap or scratchpad file, so this is the first one. Slices follow the vertical-slice rule: each has a UI result and an exit gate. Each version inside a slice is one testable feature.
- Covered: start and stop sound cue, floating pill (v0.2 to v0.4), opt-in stop on click or typing (v0.5 and v0.6), and lag and window tuning (v0.7 to v0.10).
- Recorded a gap: the stop-on-input watcher runs on every session with no setting. Slice 3 makes it opt-in.
- Recorded that the 30 s decode window is the current cap, and that the tick guard already stops ticks from piling up. Slice 4 starts from these facts.
- Open decisions are listed in the roadmap: sound defaults, pill entry point, auto-stop default, and window length.
- No source, Tauri configuration, build files, or packages were changed. The Tauri 2 window option names are still unverified (the web search was declined), and the roadmap says so.

## README rewritten with app overview, setup, and known limits

- Replaced the two-line README with an overview, current features, requirements, setup, run and build commands, usage, settings, known limits, repository layout, and how to run the standalone tests.
- Facts come from the code and docs. Known limits are the ones recorded in `troubleshooting.md` and `roadmap.md`. The Windows version is not claimed beyond "Windows (64-bit)".
- No source, Tauri configuration, or build files were changed.

## Debug audio: one file per utterance, plus a batch test tab

- Debug WAVs are now saved only for the `final_flush` window of each utterance (`decoder_thread`). Ticks grow the same buffer from its start, so the final window already holds all earlier tick audio. Ticks decode from the reused temp file. Trade-off: the exact audio of intermediate ticks is no longer kept.
- New command `live_debug_files` lists the saved WAVs (name, path, seconds from file size).
- New "Debug audio" view (top bar switch). "Transcribe all" runs `transcribe_audio_file` on each file in turn with the current language, and fills a result per row. Disabled during a live session. A failing file only marks its own row.
- Verification: `tsc` + `vite build` pass, `cargo check` (gnu toolchain) finishes clean. Not run in the app yet.
- Known gap: the Alt+Space hotkey can still start live dictation during a batch run. Batch and live would then compete for CPU.

## 2026-12-11 TDD fixes for VAD CSS state, hotkey session/language sync, and tick table keys

- **Bug 1.1 — Active VAD badge styling (`src/App.css`):** Changed `.vad[data-state="speech"]` to `.vad[data-state="speaking"]` and added `.vad[data-state="hangover"]`, matching `VadState` (`"silence" | "speaking" | "hangover"`) serialized from Rust and bound in `App.tsx`.
- **Bug 1.2 — Hotkey language sync, UI session state, and file-job mutual exclusion (`src-tauri/src/live.rs`, `src-tauri/src/lib.rs`, `src/App.tsx`):**
  - Added `selected_language` and `file_busy` to `LiveState`, plus `live_language_config` and `live_set_language` Tauri commands validated via `validate_language`. `toggle_from_hotkey` now reads `LiveState::language()` instead of hardcoding `None`.
  - Added `FileJobGuard` (`try_begin_file_job` / `end_file_job`) in `transcribe_fixture` and `transcribe_audio_file`, and `can_start_live()` in `live::start` so `Alt+Space` and file/batch transcriptions cannot run concurrently.
  - `pipeline_thread` now emits `"live-info"` (`LiveInfo`) alongside `ready.send`, and `App.tsx` listens to `"live-info"` so hotkey starts populate telemetry.
  - Moved session boundary reset (`sessionRef.current += 1`, `setXruns(0)`, `setError("")`) into `applyLiveState` on `false -> true` `capturing` transitions, so hotkey starts begin a new paragraph and clear prior xruns/errors.
  - `App.tsx` now loads `live_language_config` on mount and calls `live_set_language` when changing `#lang`.
- **Bug 1.3 — Duplicate React keys in stage inspector (`src/App.tsx`):** Changed `<tr key={t.tick}>` to `<tr key={`${t.utterance}-${t.tick}`}>` so ticks from new sessions (where `Pipeline::new` resets `tick` to 0) do not collide with earlier sessions.
- **Verification (TDD):**
  - `bun test tests/bugs.test.tsx`: all 5 frontend tests failed before the fix and passed (`5 pass, 0 fail`) after the fix.
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib`: `13 passed, 0 failed` (including 2 new `LiveState` tests in `live.rs`).
  - `cmd /c "npm run build"`: `tsc && vite build` passed.

## 2026-12-11 TDD fixes for file transcript preservation, agreement recovery, and async debug file listing

- **Bug 1.4 — Preserve transcript and expose `runner_text` on file/fixture runs (`src/App.tsx`):**
  - Added `runner_text?: string` to `TranscriptResult` in `App.tsx` to match `TranscriptResult` in `src-tauri/src/lib.rs`.
  - Updated `runFile` to bump `sessionRef.current` and append the new file/fixture segment (bounded by `MAX_SEGMENTS`) rather than replacing `segments`, and set `raw: r.runner_text ?? r.text` so `"Raw runner output"` displays the runner's actual unsanitized text.
- **Bug 1.5 — `LocalAgreement-2` early revision recovery and empty-norm guard (`src-tauri/src/agreement.rs`):**
  - Updated `lcp_len` to require `!norm(x).is_empty()` before counting token matches, matching `words_match_norm` so standalone punctuation tokens never produce false LCP agreement.
  - Extended `find_anchor` secondary fallback to cover `n == 2` (`confirmed[0..1]`) and added `n == 1` recovery via `prev_tail[..2]` matching so revising an early 1–2 word confirmed prefix does not freeze confirmation for the rest of the utterance (while preserving `AnchorMethod::Failed` when all confirmed words disappear for `n >= 2`).
- **Bug 1.6 — Non-blocking `live_debug_files` (`src-tauri/src/live.rs`):**
  - Converted `live_debug_files` to `pub async fn` offloading `collect_debug_files` (filesystem reads and `ffprobe` subprocess calls) onto `tauri::async_runtime::spawn_blocking`.
- **Verification (TDD):**
  - `bun test tests/bugs.test.tsx`: `8 pass, 0 fail` (Bugs 1.1–1.4 and 1.6).
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib`: `15 passed, 0 failed` (all 11 original tests + 2 `live::tests` + 2 `agreement::tests` for Bug 1.5).
  - `cmd /c "npm run build"`: `tsc && vite build` passed.

## 2026-12-11 TDD fixes for bundled resources, input-stop guardrails, and VAD onset/floor

- **Bug 1.7 — Bundled resources & portable path resolution (`src-tauri/tauri.conf.json`, `src-tauri/src/lib.rs`, `src-tauri/src/live.rs`):**
  - Added `"resources": ["vendor/cactus/cactus.exe", "vendor/cactus/whistle.cact", "fixtures/test_16k_mono.wav"]` under `bundle` in `tauri.conf.json`.
  - Added `resolve_vendor_dir` / `resolve_vendor_dir_from` and `resolve_fixture_wav` / `resolve_fixture_wav_from` in `lib.rs` to check `app.path().resource_dir()` and executable directory before falling back to `CARGO_MANIFEST_DIR`, and updated `transcribe_fixture`, `transcribe_audio_file`, and `live::decoder_thread` to use the resolved paths.
- **Bug 2.1 — `stop_on_input` grace window, own-window exclusion, and key filter (`src-tauri/src/live.rs`):**
  - Added `INPUT_STOP_GRACE` (450 ms) in `stop_on_input` so `Alt+Space` key-release skew does not immediately end a new session.
  - Added `own_window_focused(&app)` exclusion in `stop_on_input` (while still consuming press bits via `input_pressed()`) so clicking UI controls inside Whistle does not stop dictation via `input_stopped`.
  - Extracted `should_count_vk(vk, alt_down)` to filter out lock keys (`VK_CAPITAL`, `VK_NUMLOCK`, `VK_SCROLL`), media/browser/app-launch keys (`0xA6..=0xB7`), and reserved/unassigned Win32 VK ranges.
- **Bug 2.2 — Multi-frame VAD onset hold & continuous adaptive noise floor (`src-tauri/src/live.rs`):**
  - Extracted `VadTracker` with `VAD_ONSET_FRAMES = 3` (90 ms consecutive speech onset hold) and hysteresis (`enter_thresh` vs `stay_thresh`) so single-frame clicks/thumps no longer trigger 1.7 s hangover utterances.
  - Replaced silence-only EMA with `VadTracker::update_floor` using a rolling 250-frame (~7.5 s) 5th-percentile floor estimator clamped to `[0.0005, 0.025]` and updated across all VAD states (`Silence`, `Speaking`, `Hangover`).
- **Verification:**
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib`: `18 passed, 0 failed` (added tests in `lib.rs` and `live.rs` for resource resolution, `should_count_vk`, and `VadTracker`).
  - `cmd /c "npm run build"`: `tsc && vite build` passed.

## 2026-12-11 TDD fixes for 30 s window cuts, chunked WAV decoding, and SendInput batching

- **Bug 2.3 — Energy-aware 30 s window cut & Hangover reset (`src-tauri/src/live.rs`):**
  - Added `find_low_energy_cut_index(buf, CUT_LOOKBACK, FRAME)` (1.5 s lookback) and `VadTracker::reset_to_silence()`.
  - Updated `Pipeline::cut_window()` so hitting `MAX_WINDOW` during `VadState::Hangover` ends the utterance cleanly into `Silence` instead of spawning a silence-only utterance, and hitting `MAX_WINDOW` during `Speaking` splits at the lowest-energy trailing frame (`self.buf.split_off(cut_idx)`) and carries the post-cut tail into the next utterance.
- **Bug 2.5 — Streaming WAV decode & unified float-to-i16 rounding (`src-tauri/src/lib.rs`, `src-tauri/src/live.rs`):**
  - Added shared `f32_to_i16(sample)` (`round()` after clamping) and used it in both `resample_to_16k_i16` (`lib.rs`) and `Pipeline::on_frame` (`live.rs`).
  - Refactored `decode_wav_to_mono_f32` to read in bounded 4096-frame chunks (`WAV_DECODE_CHUNK_FRAMES`) instead of allocating `vec![0u8; info.data_size as usize]`.
- **Bug 3.1 — Held-only modifier keyups & bounded `SendInput` batching (`src-tauri/src/typing.rs`):**
  - Added `GetAsyncKeyState` check (`held_modifiers()`) so `type_text` only emits `KEYEVENTF_KEYUP` for modifier keys that are actually held down.
  - Extracted `build_input_batches(text, held_modifiers, MAX_SEND_INPUT_BATCH)` (128 events/batch) splitting on Rust `char` boundaries so keydown/keyup and UTF-16 surrogate pairs are never split across `SendInput` calls.
- **Verification:**
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib`: `25 passed, 0 failed` (added 7 new Rust unit tests across `lib.rs`, `live.rs`, and `typing.rs`).
  - `bun test tests/bugs.test.tsx`: `14 pass, 0 fail`.
  - `cmd /c "npm run build"`: `tsc && vite build` passed.

## 2026-12-11 TDD fixes for debug audio retention, preferences/copy/batch cancel, and CSS/lockfile cleanup

- **Bug 3.2 — Bounded debug audio retention & clear command (`src-tauri/src/live.rs`, `src-tauri/src/lib.rs`, `src/App.tsx`):**
  - Added `MAX_DEBUG_AUDIO_FILES` (50), `MAX_DEBUG_AUDIO_BYTES` (50 MB), and `prune_debug_audio(dir, max_files, max_bytes)` deleting oldest `.wav` files before saving each new debug recording.
  - Added `live_clear_debug_audio` async command (registered in `lib.rs`) and a `"Clear saved"` button in the Debug audio tab.
- **Bug 3.3 — Persisted settings, live Copy button, and cancellable batch runs (`src/App.tsx`):**
  - Added `localStorage` persistence (`whistle.prefs.v1`) for `theme`, `language`, `showDrafts`, `allowCommas`, `destination`, and `debugAudioEnabled`, syncing saved preferences to Rust on startup.
  - Added a `"Copy"` button in the Dictation `.canvas-head` using `formatTranscriptText` and `copyTextToClipboard`.
  - Added `batchCancelRef` and a `"Cancel"` button during `busy === "batch"` so `"Transcribe all"` stops cleanly before starting remaining files.
- **Bug 4.2 — Dead CSS & dual lockfile cleanup (`src/App.css`, `package-lock.json`):**
  - Removed unused `.words`, `.word`, `.word.draft`, `.word.revised`, `.timeline*`, `.field`, and `.settings input[type="range"]` CSS rules.
  - Removed stale `package-lock.json` (which still referenced `@tauri-apps/api@2.13.0`), keeping `bun.lock` (`@tauri-apps/api@2.12.5`) as the single lockfile.
- **Verification:**
  - `bun test tests/bugs.test.tsx`: `19 pass, 0 fail`.
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib`: `26 passed, 0 failed` (including `prune_debug_audio_enforces_file_and_byte_caps_and_keeps_non_wavs`).
  - `cmd /c "npm run build"`: `tsc && vite build` passed.

## 2026-12-11 TDD fixes for sanitizer non-speech tags/punctuation, Floating pill UX, and stale notices

- **Bug 5.1 — Strip bracketed non-speech tags & collapse mixed punctuation (`src-tauri/src/sanitize.rs`):**
  - Added `strip_non_speech_tags(raw)` to strip short balanced `[...]` and `(...)` spans (e.g., `[BLANK_AUDIO]`, `[MUSIC]`, `(sighs)`) before character mapping so non-speech tags are never typed as literal words.
  - Added `mark_rank` (`?` > `.` > `,`) in Step 2 so mixed adjacent punctuation (`"wait..., really?"`, `"really?."`, `"hello, . world"`) collapses cleanly to the highest-precedence mark.
- **Bug 5.2 — Floating pill draft visibility and error display (`src/App.tsx`, `src/App.css`):**
  - Updated Floating mode `.pill-text` to display `error` with `role="alert"` (`.pill-error`) when present, respect `showDrafts` (hiding `.draft` when turned off), and honor `textView === "raw"`.
- **Bug 5.3 — Clear stale `typingStatus` and `xruns` notices (`src/App.tsx`):**
  - Reset `typingStatus` on `capturing` `false -> true` transitions in `applyLiveState`, and reset `typingStatus`, `xruns`, and `copiedTranscript` in `clearAll()`.
- **Verification:**
  - `bun test tests/bugs.test.tsx`: `23 pass, 0 fail`.
  - `cargo test --manifest-path src-tauri/Cargo.toml --lib`: `28 passed, 0 failed`.
  - `cmd /c "npm run build"`: `tsc && vite build` passed.
