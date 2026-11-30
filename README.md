# Whistle Dictation

A Windows desktop dictation app built on the Whistle speech model. It turns speech from your microphone, or from a WAV file, into text. Live dictation can type the text into whichever app has keyboard focus.

The app is a Tauri 2 shell with a React and TypeScript front end. The speech work runs in Rust, which calls the Cactus runner (`cactus.exe`) with the Whistle model.

## Status

This is an early build for personal testing. Windows is the only supported platform. Several planned features are not built yet. See `docs/roadmap.md`.

## What it does

- Live dictation from the default microphone. Audio is checked by a voice activity detector (VAD). While you speak, the app decodes the current utterance every 2 seconds.
- Confirmed words use LocalAgreement-2. A word is confirmed once two consecutive hypotheses agree on it. Confirmed words do not change. Words still being decided are shown in italics.
- Typing into the focused app. Confirmed words are sent as keystrokes to whichever window has focus. Nothing is typed while the Whistle window itself has focus, so the app never types into its own controls.
- Global shortcut: `Alt+Space` starts or stops live dictation from any app.
- File transcription for WAV files, and a fixture test that checks the runner works.
- Punctuation cleanup. Quotation marks, dashes, brackets, colons, and symbols are removed. Full stops and question marks are kept. A Settings switch keeps commas.
- Debug audio. Each decode window can be saved as the exact WAV that the runner reads.
- Languages: auto-detect, English, German, French, Spanish, Italian, Dutch, and Polish.

## Requirements

- Windows (64-bit). Windows 10 or 11 is untested here, so check on your version.
- Node.js with npm, for the front end.
- Rust, installed with rustup.
- The GNU Windows toolchain, `stable-x86_64-pc-windows-gnu`, with MinGW gcc. The project directory `src-tauri` is set to this toolchain with a rustup override.
- The Cactus runner and the Whistle model files. They are not in the repository. Place them as follows:
  - `src-tauri/vendor/cactus/cactus.exe`
  - `src-tauri/vendor/cactus/whistle.cact`
  - `src-tauri/vendor/cactus/cactus.h` and `libcactus.a`, if you rebuild the runner
- A test clip for the fixture, `src-tauri/fixtures/test_16k_mono.wav`. The file must be 16 kHz, mono, 16-bit PCM.

The `vendor/` and `whistle/` folders are in `.gitignore`. Check the licence terms of the Cactus runner and the Whistle model before you share them.

## Setup

```
npm install
```

## Run

For development, with hot reload for the front end:

```
npm run tauri dev
```

## Build

Check the front end types and bundle:

```
npm run build
```

Check the Rust side from `src-tauri`:

```
cargo +stable-x86_64-pc-windows-gnu build
```

## Using the app

1. Choose a language in Settings, or keep Auto-detect.
2. Click **Start live dictation**, or press `Alt+Space` from any app.
3. Speak. Confirmed text appears in the panel. In the default setting, it is also typed into the focused app.
4. Press `Alt+Space` again, or click **Stop live dictation**. The last words are flushed before the session ends.

To transcribe a file, click **Transcribe Audio File...** and choose a 16 kHz, mono, 16-bit PCM WAV file. Other formats are rejected before the runner starts.

### Settings

- **Model.** Whistle is the only model that runs. Tiny and Base show as previews.
- **Language.** Applies when a session starts. Hotkey starts use Auto-detect for now.
- **Show tentative words.** Shows unconfirmed words in italics.
- **Text destination.** Type into the focused app, or keep the text in this panel only.
- **Keep commas.** Off keeps only full stops and question marks.
- **Save debug audio.** Writes each decode window to `%APPDATA%\com.whistle.dictation\debug_audio\`. Files are not deleted automatically, so turn this off when you are not testing.

## Known limits

- Typing does not reach apps that run as administrator, because Windows blocks input from lower-privilege apps. Run the app elevated or dictate into a normal app.
- `Alt+Space` is a global hotkey, so other apps that use it, such as some launchers, will not get it while this app runs. If another app owns it, the app shows a notice. Use the Start button instead.
- While the hotkey is registered, `Alt+Space` does not open the window menu in other apps. This is expected but not checked on every app.
- Each live decode loads the model again, because the runner is a one-shot program. Long utterances slow down, and the decode is capped at 30 seconds.
- Stop on keyboard or mouse input is always on in live sessions. A key press or a click in any app ends dictation. A setting for this is planned.
- Typed text cannot be undone from the app.
- The floating bar is a preview inside the main window. A separate always-on-top window is planned.
- No system tray yet.

## Repository layout

- `src/`: React front end (`App.tsx`, `App.css`).
- `src-tauri/src/lib.rs`: app setup, global shortcut, file and fixture commands, WAV checks, and the runner call.
- `src-tauri/src/live.rs`: microphone capture, VAD, the 2-second decode loop, and the stop-on-input watcher.
- `src-tauri/src/agreement.rs`: LocalAgreement-2.
- `src-tauri/src/sanitize.rs`: punctuation cleanup.
- `src-tauri/src/typing.rs`: typing into the focused app with `SendInput`.
- `docs/done.md`: task log.
- `docs/troubleshooting.md`: known failures and their causes.
- `docs/roadmap.md`: planned work.

## Tests

The agreement and sanitizer tests have no Tauri dependency, so they run on their own:

```
rustc +stable-x86_64-pc-windows-gnu --edition 2021 --test src-tauri/src/agreement.rs -o %TEMP%\agreement_check.exe
%TEMP%\agreement_check.exe
```

Replace `agreement.rs` with `sanitize.rs` to run the sanitizer tests. Running the tests inside the Tauri crate fails on this setup. See `docs/troubleshooting.md`.
