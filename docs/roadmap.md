# Roadmap

Planned work, not started. Each slice is a vertical cut: a UI control, through the engine, to a result the user can see. Each version inside a slice is one testable feature, with an exit gate that must pass before the next version starts.

## Current state

- Alt+Space global toggle works (`HOTKEY` in `lib.rs`).
- Live dictation: 2 s ticks, LocalAgreement-2, and a decode of the whole utterance on every tick. The window is capped at 30 s (`MAX_WINDOW`), then cut.
- Tick guard: a tick waits while a decode is in flight. Missed intervals are counted in `queued_ticks`. Final flushes (pause end, stop, forced cut) skip the guard and wait on the single decoder thread.
- Stop on key or mouse press (`stop_on_input` in `live.rs`) runs on every session. It has no setting yet. Slice 3 turns it into an opt-in.
- Floating mode exists only inside the main window (a preview). There is no OS window.
- No start or stop sound.
- Punctuation sanitizer is on, with a "Keep commas" switch.

## Slice 1: Start and stop sound cue

Status: not started.

- v0.1 Sound cue with a mute switch
  - UI: a "Sound cues" switch in Settings. Off silences both cues.
  - Engine: play a short cue from Rust on each live-state change, so the hotkey and the button both trigger it.
  - Dependencies: none needed. Windows `PlaySound` can be called through the same direct user32/winmm declaration style as `typing.rs`. A crate such as `rodio` would be a new dependency and needs approval.
  - Exit gate: 5 start/stop cycles from the hotkey and 5 from the button. Each cue plays once per change. No cue on a failed start. The switch silences both.
  - Open: default on or off, and the sound files. Generated tones avoid licence questions.

## Slice 2: Floating pill

Status: not started. Depends on v0.9 for the queue count.

- v0.2 Static pill window
  - UI: a separate window, labelled `pill`. Frameless, transparent, always on top, not focusable, hidden from the taskbar. It shows a status dot and a Stop button. It appears when dictation starts and hides when it stops.
  - Engine: a second window created from Rust. Window option names still need checking against the Tauri 2 docs before coding.
  - Exit gate: the pill stays above Notepad during a session. Typing in Notepad while the pill shows still lands in Notepad.
- v0.3 Live words in the pill
  - UI: confirmed words in plain text, tentative words in italics.
  - Engine: the pill listens to the same `live-tick` event as the main window.
  - Exit gate: for a 30 s session, the pill text matches the main panel at each tick.
- v0.4 Pending queue count
  - UI: a count of decodes waiting. It reads 0 when idle and 1 during a slow decode.
  - Engine: needs the `pending` field from v0.9.
  - Exit gate: a deliberately slow decode shows 1 in the pill, and the count returns to 0.

Open points:
- The pill needs its own page entry in the frontend build. The app has one `index.html` today.
- A click on the pill is a mouse click. With Slice 3 on, that click would also count as input. Decide whether the pill's own buttons are excluded.
- Keep the in-app Floating mode, or replace it with the OS window.

## Slice 3: Optional stop on mouse click or typing

Status: not started. The current watcher is always on, so this is a behaviour change.

- v0.5 Opt-in switch
  - UI: a "Stop when I click or type" switch in Settings, off by default. Session-scoped, like the other live switches.
  - Engine: start the watcher only when the switch is on. The flag lives in `LiveState`.
  - Exit gate: with the switch off, 60 s of typing and clicking in another app does not stop dictation.
- v0.6 Guard rails
  - UI: a notice "Stopped by input" in the status line. The setting's note says the stop also applies to clicks in other apps.
  - Engine: ignore presses for the first 500 ms after a start. Keep the current exemptions: modifier keys alone, and Space while Alt is held.
  - Exit gate: with the switch on, a key press stops dictation within 100 ms. The notice appears. The final flush is still not typed, as in the current behaviour.

## Slice 4: Lag and window tuning

Status: not started. Each version has a measurable exit gate, so the numbers decide the next step.

See `2026-12-01_window-and-latency-ideas.md`. Its finding: v0.8 below cannot trim at a word boundary without word timestamps.

The problem: each tick decodes the full utterance, so decode time grows toward the 30 s cap. The tick guard stops ticks from piling up, but a slow decode still adds lag.

- v0.7 Lag telemetry, no behaviour change
  - UI: the stage inspector shows `interval_ms` and `pending` next to `process_ms` and `window_sec`.
  - Exit gate: a 60 s recording shows all four values for every tick.
- v0.8 Bounded rolling window
  - Target: a decode window of 8 to 12 s. The exact length is chosen from the v0.7 numbers.
  - When the window is full, trim its head at a confirmed word boundary. The hypothesis then starts at the first unconfirmed word.
  - Constraint: LocalAgreement-2 compares hypotheses from the same start point. Trimming moves that start, so the agreement state has to track the trim offset. Never cut inside a word.
  - Utterance end (`UTTERANCE_END`) and the final flush behave as before.
  - Exit gate: the fixture and a 60 s recording give the same confirmed text as the 30 s build, with differences reviewed by hand. `process_ms` stays under 2 s.
- v0.9 Adaptive interval
  - Interval becomes `max(2 s, process_ms x 1.2)`, capped at 4 s. Pause, stop, and cut flushes ignore the interval, as now.
  - Engine: expose `pending` in the tick payload for the pill.
  - Exit gate: with `LIVE_THREADS` set to 1 to simulate a slow decode, the interval grows, `queued_ticks` stays 0, and the text after stop is complete.
- v0.10 Stale-job control
  - A flush waits for the decode in flight instead of queueing a second one. This makes the existing guard explicit for flushes.
  - Exit gate: stopping during a slow decode gives one final text with no repeated words.

Must not change: LocalAgreement-2 prefix stability (confirmed words never change, and there is a test for it), the pause and stop tail flush, and the Alt+Space stop typing its final flush.

Ponytail: the v0.8 cut is at word boundaries only. A cut at a VAD pause is the upgrade path, and it would keep sentences whole.

## Decisions needed

1. Sound cues: default on or off, and the sound source.
2. Pill: its own frontend entry, and whether the in-app Floating mode stays.
3. Auto-stop: default off (proposed), and whether the pill's own clicks count.
4. Window length: 8, 10, or 12 s, chosen after measuring v0.7.

## Verification of this document

- This is a plan only. No source, Tauri configuration, build files, or dependencies were changed to write it.
- The Tauri 2 window option names are not checked yet. That check belongs at the start of v0.2.
