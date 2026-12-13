# Whistle Dictation

A Windows desktop dictation app built on the Whistle speech model. It turns speech from your microphone, or from a WAV file, into text. Live dictation can type the text into whichever app has keyboard focus.

The app is a Tauri 2 shell with a React and TypeScript front end. The speech work runs in Rust using a persistent `--worker` subprocess that loads `libcactus.dll` and `whistle.cact` once at startup.

## Status

This is an early build for personal testing. Windows is the only supported platform. Several planned features are not built yet. See `docs/roadmap.md`.

## What it does

- Live dictation from the default microphone. Audio is checked by a voice activity detector (VAD). While you speak, the app decodes the current utterance every 2 seconds.
- Confirmed words use LocalAgreement-2. A word is confirmed once two consecutive hypotheses agree on it. Confirmed words do not change. Words still being decided are shown in italics.
- Typing into the focused app. Confirmed words are sent as keystrokes to whichever window has focus. Nothing is typed while the Whistle window itself has focus, so the app never types into its own controls.
- Global shortcut: `F8` starts or stops live dictation from any app.
- Tray icon, with Start/stop, Show window, Hide window and Quit. The app starts with no window, so the tray icon is the only way in and out. Left click on the icon shows the window. The floating bar has a Hide button that does the same thing.
- File transcription for WAV files, and a fixture test that checks the runner works.
- Punctuation cleanup. Quotation marks, dashes, brackets, colons, and symbols are removed. Full stops and question marks are kept. A Settings switch keeps commas.
- Personal dictionary. Names and terms from Settings go to the model as keywords, and the text uses the exact spelling you type.
- Debug audio. Each decode window can be saved as the exact WAV that the runner reads.
- Languages: auto-detect, English, German, French, Spanish, Italian, Dutch, and Polish.

## Requirements

- Windows (64-bit). Windows 10 or 11 is untested here, so check on your version.
- Node.js with npm, for the front end.
- Rust, installed with rustup.
- The GNU Windows toolchain, `stable-x86_64-pc-windows-gnu`, with MinGW gcc. The project directory `src-tauri` is set to this toolchain with a rustup override.
- The Cactus runtime library and the Whistle model files. They are not in the repository. Place them as follows:
  - `src-tauri/vendor/cactus/libcactus.dll` (from Cactus's Windows runtime wheel / `cactus engine`)
  - `src-tauri/vendor/cactus/whistle.cact`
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

1. Start the app. It opens no window. Click the Whistle tray icon to show the window.
2. Choose a language in Settings, or keep Auto-detect.
3. Click **Start live dictation**, or press `F8` from any app.
4. Speak. Confirmed text appears in the panel. In the default setting, it is also typed into the focused app.
5. Press `F8` again, or click **Stop live dictation**. The last words are flushed before the session ends.

To transcribe a file, click **Transcribe Audio File...** and choose a 16 kHz, mono, 16-bit PCM WAV file. Other formats are rejected before the runner starts.

### Settings

- **Model.** Whistle is the only model that runs. Tiny and Base show as previews.
- **Language.** Applies when a session starts. Hotkey starts use Auto-detect for now.
- **Show tentative words.** Shows unconfirmed words in italics.
- **Text destination.** Type into the focused app, or keep the text in this panel only.
- **Names and terms.** One name or term per line. Whistle gets the list as keywords, so it spells them right. The text also uses the exact spelling you type here. Applies to the next decode, live or file.
- **Save debug audio.** Writes each decode window to `%APPDATA%\com.whistle.dictation\debug_audio\`. Files are not deleted automatically, so turn this off when you are not testing.

## Known limits

- Typing does not reach apps that run as administrator, because Windows blocks input from lower-privilege apps. Run the app elevated or dictate into a normal app.
- `F8` is a global hotkey, so other apps will not get it while this app runs. If another app owns it, the app shows a notice. Use the Start button instead.
- `F8` has no modifier, so it does not open any window or system menu in the app you dictate into. `Alt+Space` did, which could make the text cursor disappear in some apps.
- Each decode covers only the audio after the last confirmed word, plus a 400 ms overlap that is dropped before typing. Decode time stays the same as a session gets longer. A pause of 1 second also ends the window, and speech with no pause stops at a 15-second cap.
- Stop on keyboard or mouse input is always on in live sessions. A key press or a click in any app ends dictation. A setting for this is planned.
- Typed text cannot be undone from the app.
- The floating bar is a preview inside the main window. A separate always-on-top window is planned.
- The window starts hidden and there is no way to show it from the keyboard alone, because `Alt+Shift+D` needs the window to have focus. Use the tray icon.
- If `F8` cannot be registered, the window opens at startup so you can read the notice.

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
