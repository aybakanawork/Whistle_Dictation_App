# Troubleshooting

## MinGW link fails: `export ordinal too large`

- Signature: `ld.exe: error: export ordinal too large: 90654` while linking `whistle_dictation_app_lib.dll` (target `x86_64-pc-windows-gnu`).
- Root cause: the Tauri template sets `crate-type = ["staticlib", "cdylib", "rlib"]`. The `cdylib` exports every public symbol of the Tauri dependency tree, which exceeds the 65,535 export ordinals a PE/COFF DLL allows. MSVC hits this less often; MinGW `ld` fails hard.
- Fix: drop `cdylib` (only needed for mobile targets). Desktop now uses `["staticlib", "rlib"]`.

## MinGW link warning: `.rsrc merge failure: multiple non-default manifests`

- Signature: `warning: linker stderr: ld.exe: .rsrc merge failure: multiple non-default manifests` when linking the bin. Build still finishes.
- Status: open, not yet investigated. Two resource objects each embed an application manifest (likely tauri-winres plus another). If the app shows old-style controls or DPI issues, check which manifest won.

## Shell tool drops commands on this machine

- Foreground commands sometimes return nothing and never write their redirected log files. Background processes (`cmd /k cargo build`) do stream output reliably.
- Note: the rustup override is directory-based. Always run cargo with cwd = `src-tauri`; `--manifest-path` from another folder uses the global MSVC toolchain instead.

## Cactus libcactus.a links against libc++, not libstdc++ (MinGW gcc)

- Signature: `undefined reference to 'std::__1::basic_string<char, ...>::append(char const*)'`, `undefined reference to 'operator delete(void*)'`, `undefined reference to '__gxx_personality_seh0'`, `undefined reference to 'vtable for std::length_error'` when linking any program against `libcactus.a` with `gcc` (x86_64-w64-mingw32, gcc 16.1.0).
- Root cause: `libcactus.a` has one member, `cactus.cpp.obj` (PE x86-64 COFF). Its C++ imports use the `std::__1::` namespace, which is LLVM libc++. MinGW gcc ships `libstdc++` only (`std::__cxx11::`), so the symbols cannot resolve. The archive also imports UCRT (`__acrt_iob_func`) and clang-style helpers (`___chkstk_ms`), so it was built with clang targeting MinGW, not with gcc.
- Status: resolved via `libcactus.dll`. Cactus publishes a prebuilt self-contained C-ABI `libcactus.dll` (via `cactus engine` / runtime wheel) that statically links `libc++` and only imports `KERNEL32.dll` + Windows UCRT. `src-tauri/src/cactus_ffi.rs` loads `libcactus.dll` dynamically via `LoadLibraryW` inside the persistent `--worker` subprocess, requiring no C++ compiler or static linking against `libcactus.a`.
- Verified with: `nm -g --defined-only libcactus.a` (14 `cactus_*` exports) and a probe link (`gcc probe.c -L. -lcactus`).

## Background runner `cwd` prefix fails on this machine

- Signature: `The system cannot find the path specified.` printed as the first line of output, with the command echoed as `cd "<path>" ; ...`. The command then never runs and no log file is written.
- Root cause: the shell tool prepends a `cd` to the `cwd` argument. It fails intermittently on this machine, even for valid workspace paths.
- Workaround: omit `cwd` and use absolute paths in the command. Drop `cargo`'s override reliance by selecting the toolchain explicitly: `cargo +stable-x86_64-pc-windows-gnu build --manifest-path <abs Cargo.toml>`.

## cactus.exe on silence returns empty text, not an error

- Signature: `{"text":"","language":"","ttft_ms":0.0,"decode_tps":0.0}` with exit 0.
- Not a failure. The runner did run. A 2-second silent clip has no speech to transcribe. Use a real speech clip to check recognition.

## `cargo test` exits with STATUS_ENTRYPOINT_NOT_FOUND (0xc0000139) after adding tauri-plugin-dialog

- Signature: `process didn't exit successfully: ...whistle_dictation_app_lib-....exe (exit code: 0xc0000139, STATUS_ENTRYPOINT_NOT_FOUND)`. The app binary (`whistle-dictation-app.exe`) runs fine.
- Likely cause, not confirmed: the dialog plugin enables `rfd`'s `common-controls-v6` feature, which needs Common Controls v6 (`TaskDialogIndirect`). tauri-winres embeds that manifest into the app binary, but not into the lib test harness, so the older comctl32 loads and the import fails at load time.
- Status: open. Not fixed. The test harness was the only thing that failed; the app works. Options: embed the v6 manifest into the test harness, or accept runnable checks in a separate non-Tauri crate.
- Note: this also means we currently have no runnable checks for the WAV validator.

## Adding tauri-plugin-dialog moved tauri from 2.13.0 to 2.12.7 in Cargo.lock

- Signature: `Cargo.lock` now pins `tauri` 2.12.7 and adds `tauri-plugin-fs` 2.7.1. Earlier builds used 2.13.0.
- Cause: `tauri-plugin-dialog` 2.8.4 requires `tauri = ^2.12` and depends on `tauri-plugin-fs`. Cargo re-resolved the graph. I did not find out why it chose 2.12.7 over 2.13.0.
- Impact: the app builds and runs on 2.12.7. Only `tauri-plugin-fs` is new. Its commands are not exposed, since the capability grants only `dialog:default`.
- Action if it matters: check `Cargo.lock` diffs when upgrading tauri.

## Security note: `transcribe_audio_file` accepts any path from the frontend

- Any frontend code with `core:default` can call it with any path. The command only transcribes a file that passes the WAV header check. Otherwise it returns an error without running `cactus.exe`.
- Remaining exposure: the header is read from any path the user account can read. Valid WAV contents are sent back to the UI as text. Acceptable for a local single-user app. Revisit if the app loads remote content.

## Each live tick reloads whistle.cact because cactus.exe is one-shot (RESOLVED)

- Root cause: the legacy CLI runner loaded `whistle.cact` on every call and required writing a temp WAV per tick.
- Fix applied: replaced `cactus.exe` with a persistent `whistle-dictation-app.exe --worker` subprocess (`worker_client.rs` / `worker_server.rs` / `cactus_ffi.rs`) that loads `libcactus.dll` and `whistle.cact` once at startup (pre-warmed asynchronously), runs at `BELOW_NORMAL_PRIORITY_CLASS` inside a `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` Windows Job Object, and streams raw `f32` PCM over a length-prefixed binary pipe with ~12 ms hard-cancellation and automatic respawn recovery.

## Live VAD thresholds are untuned

- The VAD uses `rms > max(3 x noise_floor, 0.01)`, where the noise floor is a slow average over silence frames. Pre-roll is 250 ms and hangover is 500 ms.
- If speech gets clipped, lower the factor or the 0.01 minimum. If silence gets decoded, raise them. The `rms_level` and `vad_state` fields in the stage inspector show what the VAD sees.

## cargo test harness crashes at load time with STATUS_ENTRYPOINT_NOT_FOUND (0xc0000139)

- Same cause as the earlier test-harness entry above. Standalone tests for code with no Tauri dependency avoid this. `agreement.rs` is one such file: run it with `rustc +stable-x86_64-pc-windows-gnu --edition 2021 --test src-tauri/src/agreement.rs -o <exe>` and then run the exe.

## Background runner output sometimes comes back empty on this machine

- Symptom: `control_pwsh_process` and `execute_pwsh` return no output, and the redirected log file is never created. The command may still have run.
- Workaround: write results to a file with PowerShell (`cmd | Out-File`) and read the file. Check file timestamps (`Get-Item ... | LastWriteTime`) to confirm a build ran after an edit.

## cpal 0.18 and rubato 5.x APIs differ from older examples

- `cpal::Stream` is built and kept on the pipeline thread (`pipeline_thread`), so it never crosses threads.
- rubato 5.x needs `audioadapter` buffers for `process`. The app pins rubato 0.16.2 (`FftFixedIn::<f32>::new(in_rate, 16000, chunk, 2, 1)`, `process(&[Vec<f32>], None)`).

## "Microphone stream error: A buffer underrun or overrun occurred." ends live dictation

- Signature: `Microphone stream error: A buffer underrun or overrun occurred.` The live session stops.
- Root cause: cpal reports this as `ErrorKind::Xrun`. The first version treated every stream error as fatal, so one glitch ended the session.
- Likely trigger, not confirmed: `cactus.exe` defaults to up to 4 threads. A decode can take the cores the WASAPI capture thread needs.
- Fix applied:
  - `Xrun` is now a warning. It emits `live-warning`, increments an `xruns` counter shown in the stage inspector, and the session keeps running. Other stream errors still end the session.
  - Live decodes run with `cactus.exe --threads 2` (`LIVE_THREADS` in `live.rs`). File and fixture runs keep the default.
- Check after testing: if `xruns` still climbs, the cause is not the runner's thread count. Then try a larger device buffer or lower the decoder priority. If decodes are too slow with 2 threads, raise `LIVE_THREADS`.

## PowerShell blocks npm.ps1 with "running scripts is disabled"

- Signature: `npm : File C:\Program Files\nodejs\npm.ps1 cannot be loaded because running scripts is disabled on this system.`
- Workaround: call `npm.cmd` from PowerShell (`cmd /c npm.cmd run build`), or call `npm` from cmd.

## Audio callback did allocations and channel sends on every buffer (xrun source, fixed)

- Signature: `A buffer underrun or overrun occurred.` from `cpal::ErrorKind::Xrun` during live dictation, with the session continuing.
- Source found: `open_input` in `src-tauri/src/live.rs`. The cpal input callback called `send_mono`, which built a new `Vec<f32>` with `collect()` and sent it over `mpsc` on every callback. The error path also built a `String`. Nothing in the callback resampled, wrote files, or took a lock. Resampling runs on the pipeline thread.
- Likely contributor, not measured: the allocations and the channel hand-off compete for the heap with the decoder thread, which allocates heavily (sample clones, process spawn). Also, the decode runs on other cores, and cpal does not raise the capture thread's priority.
- Fix applied:
  - The callback pulls a buffer from a pool (`POOL_BUFFERS` of capacity `POOL_CAPACITY`). The pipeline returns each buffer after use, so steady-state callbacks don't allocate.
  - Fixed 1024-frame callbacks (`LIVE_BUFFER_FRAMES`) when the device's advertised range includes it. If that range is missing or the driver rejects the size, the stream uses `BufferSize::Default`. The `Buffer` value in the telemetry strip shows which one is active.
  - Underruns and overruns are a `live-xrun` event with a running total. The UI shows a notice with the count. Fatal stream errors still show as an alert and stop the session.
- Does the stream keep running after an Xrun? Yes. Our code never stops or restarts the stream on `Xrun`. cpal documents it as a potential glitch rather than a stream failure. I did not read cpal's WASAPI backend source to confirm the behavior inside the driver.
- Caveat: cpal's docs say `BufferSize::Default` is often large, so a 1024-frame fixed size may be smaller than your device default. If `xruns` gets worse, set `LIVE_BUFFER_FRAMES` to a larger value or disable the fixed size (`fixed_ok = false`).

## Sentences split at breaths because the utterance ended after 500 ms of silence

- Signature: one sentence appears as two segments, or two separate paragraphs, when the speaker takes a breath.
- Root cause: the utterance end timeout (`HANGOVER`, 500 ms) was the same as the pause that should only pause decode ticks. At that point the buffer was flushed and the LocalAgreement-2 state reset, so the next decode had no context from before the breath.
- Fix: separate the two timeouts. `PAUSE_HANG` (550 ms) pauses ticks. `UTTERANCE_END` (1.7 s) ends the utterance. The UI joins segments with spaces and uses a paragraph break only for pauses over 3 s or a new session.
- If it still splits: lengthen `UTTERANCE_END`. If transcripts lag too much after pauses: shorten it, or add a tick at the start of each pause.
- Watch for: tentative words stay unconfirmed during pauses, because no ticks run. That is expected.

## Debug WAVs fill the disk over a long session

- Signature: `%APPDATA%\com.whistle.dictation\debug_audio\` grows quickly. Each file is a whole decode window (up to 30 s, about 960 KB), and one is saved on every 2 s tick.
- Status: no pruning yet. Turn off "Save debug audio" in Settings, or set `DEBUG_AUDIO_DEFAULT` to `false`, when you're not testing.
- If you need pruning: delete the oldest files after a size or count limit, in `decoder_thread`, before writing.

## Typed text doesn't appear, or Typing failed notice

- Signature: "Typing failed: Windows accepted N of M key events. The focused app may be running with higher privileges."
- Cause: Windows (UIPI) blocks SendInput into a window of higher integrity, such as an elevated app. Run this app elevated, or dictate into a normal-privilege app.

## Keystrokes come out as shortcuts (for example, Ctrl+letters) in the target app

- Cause: a modifier was still held. `type_text` sends key-up events for Ctrl, Shift, Alt, and Win first. If it still happens, check that the target app is receiving `VK_PACKET` input and not a different key sequence.

## Clicking in this app makes the Space key press a button

- Cause: typing into this app's own window. The focus rule (`own_window_focused`) skips typing whenever the main window is focused. If the window is focused under a different label, update the label in `own_window_focused`.

## Global hotkey does nothing, or the app fails to start with "HOTKEY is not a valid shortcut"

- The shortcut string is in `HOTKEY` (`lib.rs`), in the form `CommandOrControl+Shift+Space`. If another app already owns the combination, Windows won't deliver it. Change `HOTKEY` and rebuild.

## "Cannot read the microphone settings: ... Cannot change thread mode after it is set (os error -2147417850)" after plugging in a mic

- Signature: `Cannot read the microphone settings: Failed to get audio client: Cannot change thread mode after it is set. (os error -2147417850)`. Only the default input device fails. Enumerated devices still open.
- Error code: 0x80010106 = `RPC_E_CHANGED_MODE`. Sticks for the rest of the process. Only a restart clears it.
- Root cause (from cpal issue RustAudio/cpal#1402, reported on cpal 0.18.2, which this app pins): Windows fires default-device notifications (`OnDeviceStateChanged` / `OnDeviceRemoved`) on MMDevAPI thread-pool threads. cpal's `com_initialized()` runs there with `COINIT_APARTMENTTHREADED`. The pool thread becomes an STA and stays one. The default-device activation (`ActivateAudioInterfaceAsync`) then fails on that thread once the process also has an MTA thread.
- Trigger here: plugging in a mic changes the device state, which fires the notification.
- Status: open. Not reproduced locally. The fix belongs upstream in cpal, or needs a workaround in the app.
