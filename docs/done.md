# Done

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
