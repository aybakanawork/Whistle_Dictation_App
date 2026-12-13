# Wispr Flow comparison

Written 2026-12-13. This note answers two questions.

1. How good is this app next to Wispr Flow?
2. What is missing, and in what order do we close the gap?

Wispr Flow facts come from the vendor's site and help pages. They are claims, not measured here.
This app's facts come from the code in this repository.

## Short answer

We are close on the core loop. Speech goes in, text goes into the focused app, offline.
We are behind on five things: text quality, personal words, the way text arrives, the controls, and
install.

The largest technical gap is latency. A decode takes 341 ms at a 2 s window and 6764 ms at a 30 s
window (`docs/reports/agreement-anchor-fix-report.md`). Wispr states a target under 700 ms from the
end of speech to text.

## What Wispr Flow does

- Platforms: Windows, Mac, iOS, Android.
- Cloud model. No offline path. 100+ languages.
- Under 700 ms from the end of speech to text, as the vendor states.
- Auto Cleanup: None, Light, Medium. Removes filler words and fixes punctuation and casing.
- Personal dictionary and snippets that expand short phrases into longer text.
- Backtrack: say a word to delete the text before the cursor.
- Styles per app category: email, chat, document.
- Command Mode: edit selected text with a spoken instruction.
- Flow Bar: a small always-on-top bar near the cursor.
- Push-to-talk key, and a hotkey to start and stop.
- Price: Pro is $15 per user per month.

## What this app does now

- Windows only. Tauri 2 shell with a React front end.
- Whistle model runs offline through `libcactus.dll` in a persistent `--worker` process.
- Live dictation every 2 s, LocalAgreement-2 for stable words, typing with `SendInput`.
- `F8` hotkey. Tray icon. Stop when you touch the keyboard or mouse.
- Punctuation cleanup. Full stops and question marks stay. Commas are optional.
- Personal dictionary: names and terms go to the model as keywords, and the output uses the exact
  spelling the user typed.
- File and fixture transcription, debug audio, a pipeline inspector.
- Languages: auto, en, de, fr, es, it, nl, pl.

## Gap table

| Area | Wispr Flow | This app | Gap |
| --- | --- | --- | --- |
| Latency | Under 700 ms stated | 341 ms at 2 s, 6764 ms at 30 s | Large |
| Text quality | Cleanup, casing, punctuation | Removes symbols, keeps few marks | Large |
| Personal words | Dictionary and snippets | Dictionary, no snippets | Small |
| Text arrival | Smooth, undo, backtrack | Keystrokes only, no undo | Medium |
| Floating bar | Real OS window near cursor | Preview inside the main window | Medium |
| Controls | Push-to-talk, settings | Hotkey, always-on stop-on-input | Small |
| Install | Signed installer, onboarding | Dev build only | Large |
| Offline | No | Yes | We are ahead |
| Turkish | Supported by list, quality unknown | Not tuned | We can win here |

## Gap 1: latency

The window grows to 30 s, and each tick decodes the whole window again. Decode time grows with the
window, so the last words of a long sentence wait seconds.

How to close it:

1. Cut the window at the last pause, not only at the cap. **Done 2026-12-13.** A pause of 1.0 s
   inside an utterance ends the window. The pause becomes the lead-in of the next window. The hard
   cap is now 15 s, and the low-energy cut still applies when a speaker gives no pause.
2. Trim trailing silence before each decode. **Done 2026-12-13.** The samples after the last speech
   frame are dropped, with 210 ms kept.
3. Measure end to end, from the last speech frame to the text in the target app. **Done 2026-12-13.**
   One number per tick (`e2e_ms`), in the timing log and in the app telemetry.
4. Decode only new audio after the last confirmed word. **Done 2026-12-13.** The live decoder asks
   for `word_timestamps`, finds the end of the last confirmed word, and starts the next decode 400 ms
   before it. That overlap gives the model the end of the last word, and the repeated words are
   dropped before the comparison, so nothing is typed twice. The words after the boundary are
   carried into the fresh comparison, so confirmation keeps its pace. A short tail waits for the
   next tick, and a word the model did not time leaves the start unchanged.
5. Next: a fixed test sentence that runs for 30 s, to show `process_ms` stays flat on screen.

## Gap 2: text quality

Whistle returns words. The app removes marks and does not add case or punctuation. Wispr Flow adds
both, and removes filler words.

How to close it:

1. Add capital at the start of a sentence and after `.` and `?`.
2. Add a full stop at the end of an utterance, and after a long pause.
3. Remove filler words (`um`, `uh`, `erm`) as an option.
4. Keep a small list of spoken punctuation: "comma", "full stop", "question mark".
5. Keep this layer separate from `sanitize.rs`, so tests stay simple.

## Gap 3: personal words

Done on 2026-12-13 in part:

- Settings has **Names and terms**, one entry per line.
- The list goes to the model as newline-separated `keywords` on every decode.
- `apply_personal_terms` then replaces whole words with the spelling the user typed.

Still open:

- Snippets: a short phrase expands to longer text.
- Per-language lists.

## Gap 4: text arrival

`typing.rs` sends characters with `SendInput`. There is no undo and no way to fix a word after it is
typed.

How to close it:

1. Keep a session log of typed text and length.
2. Add a hotkey that sends Backspace for the last segment, or a "Delete last" button.
3. Add an optional paste path: set the clipboard, send `Ctrl+V`, restore the clipboard. This is
   faster for long text in some apps.
4. Add a "Hold to review" mode that shows the text before it is typed.

## Gap 5: floating bar

The pill in `Floating` mode is a preview inside the main window. It cannot sit over another app.

How to close it:

1. Add a second Tauri window: `visible: false`, `always_on_top`, no decorations, skip the taskbar.
2. Show it near the cursor while a session runs.
3. Add it to `tauri.conf.json` and keep the current in-app preview for development.

## Gap 6: controls

`F8` starts and stops. Any key or click ends the session, and there is no setting to turn that off.

How to close it:

1. Add a setting for stop-on-input, on by default.
2. Add push-to-talk: hold a key to record, release to flush.
3. Let the hotkey be changed, and show the current one in Settings.

## Gap 7: install

There is no installer, no signing, and no first-run check for the model files.

How to close it:

1. Build an NSIS or MSI bundle with `tauri build`, and bundle `libcactus.dll` and `whistle.cact`.
2. On first run, check the files and show a clear message when one is missing.
3. Add a short first-run page: microphone, hotkey, dictionary.

## Order of work

1. Personal dictionary. **Done.** Keywords on every decode, exact-match replacement.
2. Pause-aware window cut and trailing-silence trim, plus an end-to-end latency number. **Done.**
3. Timestamped rolling window: decode from the last confirmed word. **Done.**
4. Undo and delete-last, then the paste path.
5. Cleanup layer: case, final stop, filler words.
6. Floating bar as a real window.
7. Installer and first-run check.

## What not to copy

- Cloud inference. Our offline path is the reason to use this app.
- 100+ languages. Seven good languages beat many weak ones.
- Command Mode, Styles, teams. These are large features with no proof of need here.
- Per-seat pricing. This is a local tool.

## How to check progress

- One number per live tick: last speech frame to first typed character, in ms. Target: under 700 ms.
- `process_ms` should stay flat as the window grows. Today it grows from 341 ms to 6764 ms.
- A fixed test sentence per language, with names from the dictionary, checked by eye for spelling.
