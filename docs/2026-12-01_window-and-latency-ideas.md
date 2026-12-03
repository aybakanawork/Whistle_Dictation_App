# Window and latency ideas (2026-12-01)

Ideas only. Nothing here is implemented, except where marked. Feeds Slice 4 in `roadmap.md`.

## Findings from the code (`live.rs`)

- Each 2 s tick sends the whole utterance buffer from its start. Ticks overlap heavily.
- The buffer clears only at an utterance end (`UTTERANCE_END`, 1.7 s of silence) or at the forced cut (`MAX_WINDOW`, 30 s). Breaths do not end an utterance, so continuous speech reaches 30 s.
- Total audio decoded for 30 s of speech is about 240 s (2, 4, 6 ... 30 s), roughly 8 times the real audio.
- Every tick starts a new `cactus.exe`, which reloads `whistle.cact`.
- The tick guard already gives latest-frame-wins: `maybe_tick` skips while `in_flight > 0`, and the next tick sends the newest buffer at once.
- Not measured yet: whether `process_ms` grows with `window_sec`. Compare the two columns in the tick log. Flat means fixed per-run cost (item 4). Growing means window length (items 1 and 2).

## Verified limits

- The runner output seen so far has `text`, `language`, `ttft_ms`, `decode_tps`. No word timestamps.
- Not checked: `cactus.exe --help` for prompt or prefix options, and whether the `cactus_*` C API has streaming, prompt, or timestamp calls.

## Recommendations, in order

1. Measure `process_ms` against `window_sec` on a 60 s session.
2. Pause-aware cuts (small change in `live.rs`):
   - Commit at a pause (`PAUSE_HANG`, 550 ms) once the window is over about 3 s.
   - Near the cap, cut at the quietest frame of the last second.
   - Hard cap about 6 s for speech with no pause. Replaces the 30 s cap.
   - No overlap between windows. A cut in a silent valley does not split a word. Add overlap only if testing shows dropped words at the hard cap.
3. Trim trailing silence on the final flush to about 200 ms. Leading pre-roll stays at 250 ms. Justified by compute. Hallucination on silence is not verified for this model.
4. Resident worker, if step 1 shows a large fixed cost per run:
   - A small separate exe linked against `libcactus.a`, built with clang and libc++ (llvm-mingw), the toolchain `libcactus.a` was built with. The app talks to it over stdin/stdout.
   - This keeps the libc++ vs libstdc++ problem (see troubleshooting) inside one binary. A MinGW gcc build would hit the same link errors.
   - Needs a C++ toolchain and about 100 lines of C++. Check the C API first.
5. Text-conditioned or timestamp-based sliding window. Only after step 4, and only if the runner or C API exposes prompt conditioning or word timestamps.

## Dropped, with reasons

- Raising the tick interval to 3 s when `process_ms` is over 1500: weak. Slice 4 v0.9 (adaptive interval) already covers it better.
- Backpressure and latest-frame-wins as a new feature: already how `maybe_tick` works.
- 200 to 300 ms overlap with word deduplication: extra work for a problem a quiet-frame cut avoids.
- Sidecar JSON or metadata in debug filenames: the file is written before the decode, so `process_ms` cannot be in the name. The filename has the utterance and tick, and the Debug audio tab shows results next to files.
- Re-decoding only the tail after a committed prefix: needs the audio position of confirmed words. Without timestamps, the only safe place to commit audio is a pause cut.

## Conflict with the roadmap

Slice 4 v0.8 says to trim the window head at a confirmed word boundary. Without word timestamps the audio position of that boundary is unknown, so this cannot be done as written. Replace it with the pause-aware cut in item 2, or wait for timestamps (item 5).

## Already done (same day)

- Debug audio saves only the final window of each utterance, not every tick.
- Debug audio tab lists saved WAVs and transcribes them in a batch with the current language.
