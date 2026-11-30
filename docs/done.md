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
