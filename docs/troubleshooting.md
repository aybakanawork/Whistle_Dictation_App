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
- Status: blocked. A fix needs either a libc++ build for MinGW (the llvm-mingw toolchain ships one) or a different Cactus artifact built for the gnu target. Not applied yet; awaiting a decision.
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
