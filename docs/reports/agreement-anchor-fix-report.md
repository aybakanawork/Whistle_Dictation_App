# Report: Fix Tentative-Word Confirmation Freeze via Confirmed-Boundary Anchoring

## Summary

Fixed the tentative-word confirmation freeze in `src-tauri/src/agreement.rs`. Previously, `Agreement::update()` called `lcp_len(&self.prev, &cur)` from index `0` of the full-utterance hypothesis on every 2-second decode tick, so any revision inside the already-confirmed prefix (e.g., homophones, contraction merges/splits, dropped filler words) truncated `lcp` early and prevented later words from promoting to confirmed until `final_flush`.

`Agreement` now stores only the previous unconfirmed tail (`prev_tail`) and keeps `confirmed` strictly append-only. Each tick locates `cur_offset` where `confirmed` ends in `cur` via `find_anchor()` (exact prefix match -> windowed `±3` tail search including token merge/split & single boundary-word drop recovery -> fallback-failure hold), then computes `lcp_len(&self.prev_tail, &cur[cur_offset..])` solely on the unconfirmed tails. Diagnostic fields `anchor_offset` and `anchor_method` (`exact`, `fallback_search`, `failed`) are exposed on `Step`, forwarded in `live-tick` + `text_output` logs, and displayed in the LocalAgreement-2 inspector and Recent Ticks table.

---

## Changes by File

### 1. Confirmed-Boundary Anchoring & Diagnostics (`src-tauri/src/agreement.rs`)

- **Diagnostic types & tail-only state** ([`src-tauri/src/agreement.rs#L8-L49`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/agreement.rs#L8-L49)):
  - Added `AnchorMethod` (`Exact`, `FallbackSearch`, `Failed`) with `as_str(&self) -> &'static str` (`"exact"`, `"fallback_search"`, `"failed"`), preserving zero external dependencies so `rustc --test` still runs standalone.
  - Added `pub anchor_offset: usize` and `pub anchor_method: AnchorMethod` to `Step`, and updated `Step.lcp_len` to report `tail_lcp` (LCP of the unconfirmed tail starting at `anchor_offset`).
  - Replaced `Agreement.prev` with `Agreement.prev_tail` and set `ANCHOR_SEARCH_RADIUS = 3`.
- **Token matching & merge/split helpers** ([`src-tauri/src/agreement.rs#L65-L99`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/agreement.rs#L65-L99)):
  - `words_match_norm(a, b)` checks normalized slice equality requiring non-empty normalized tokens (avoiding spurious matches on punctuation-only tokens).
  - `pair_matches_merged(first, second, merged)` handles 2-to-1 merges and 1-to-2 splits both by exact concatenation (`norm(a) + norm(b) == norm(m)`) and common English elisions (`"I am"` <-> `"I'm"`, `'s`, `'re`, `'ll`, `'ve`, `'d`, `n't`).
- **3-tier `find_anchor` resolution** ([`src-tauri/src/agreement.rs#L101-L141`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/agreement.rs#L101-L141)):
  1. **Primary (`Exact`):** If `n == 0` returns `(0, Exact)`. If `cur.len() >= n` and `cur[..n]` equals `confirmed` normalized, returns `(n, Exact)`.
  2. **Fallback (`FallbackSearch`):** Searches candidate end offsets in `n ± 3` ordered closest-to-`n` first:
     - Last 2 confirmed words (`confirmed[n-2..n]`) matching `cur[end-2..end]` or merged into `cur[end-1]`;
     - Last 1 confirmed word (`confirmed[n-1]`) split into `cur[end-2..end]` or matching `cur[end-1]`;
     - If the very last confirmed word `confirmed[n-1]` itself was dropped or substituted while `n >= 3`, searches for `confirmed[n-3..n-1]` within `(n - 1) ± 3` and distinguishes drop (`cur[end] == prev_tail[0]`, returning `end`) from 1-for-1 substitution (`end + 1`).
  3. **Fallback failure (`Failed` — Option 2a chosen):** Returns `(n.min(cur.len()), AnchorMethod::Failed)`.
- **Chosen fallback-failure policy (Option 2a — Hold Tentative) & why** ([`src-tauri/src/agreement.rs#L153-L181`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/agreement.rs#L153-L181)):
  - When `anchor_method == AnchorMethod::Failed`, `tail_lcp` is held at `0` (`new_confirmed = []` on normal ticks), `self.confirmed` is untouched, and `cur[cur_offset..]` (`cur_offset = confirmed.len().min(cur.len())`) is kept as `tentative` / `prev_tail` so the next tick can align cleanly (with `final_flush == true` still committing any remaining tail slice at utterance end).
  - **Rationale:** If neither exact prefix matching nor windowed search finds any confirmed boundary token in `cur`, aligning `prev_tail` against `cur[confirmed.len()..]` (Option 2b) could accidentally match repeated or shifted words from the wrong offset and permanently commit mis-aligned text into append-only `confirmed`. Holding one tick tentative is non-destructive, keeps the UI from duplicating `"won too..."`-style revised prefixes, preserves the `confirmed_words_are_never_revised` invariant, and self-recovers as soon as subsequent ticks re-stabilize.
- **Unit tests** ([`src-tauri/src/agreement.rs#L188-L353`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/agreement.rs#L188-L353)):
  - Preserved `commits_only_the_agreed_prefix` (updating `s3.lcp_len` from full-utterance `3` to tail LCP `1` at `anchor_offset = 2`, while total agreed depth `anchor_offset + lcp_len` remains `3`), `disagreeing_words_stay_tentative`, and `confirmed_words_are_never_revised`.
  - Added 4 tests:
    - `early_word_revision_does_not_freeze_tail_confirmation` (`"one two three four"` -> `"won two three four five"` confirms `"three", "four"` via `FallbackSearch` at offset `2`).
    - `token_merge_and_split_in_committed_prefix_still_confirms_tail` (both `"I am going home now"` -> `"I'm going home now today"` merge and `"I'm..."` -> `"I am..."` split confirm `"going", "home", "now"`).
    - `failed_fallback_search_holds_tentative_and_preserves_confirmed` (`AnchorMethod::Failed` holds tentative with `lcp_len == 0` and empty `new_confirmed`, preserves `confirmed`, then recovers on the next aligned tick).
    - `boundary_confirmed_word_drop_still_recovers_and_confirms_tail` (`"so you said the"` -> `"so you said simply it is while"` recovers from dropping the last confirmed word `"the"` and confirms `"simply"`, then `"it", "is", "while"`).

### 2. Diagnostic Wiring in Pipeline & UI (`src-tauri/src/live.rs`, `src/App.tsx`)

- **`src-tauri/src/live.rs`:**
  - Added `anchor_offset: usize` and `anchor_method: &'static str` to `TickEvent` ([`#L128-L132`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L128-L132)) and populated them in `decoder_thread()` ([`#L1187-L1209`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1187-L1209)).
  - Extended the existing `text_output` `timing_log` line ([`#L1248-L1259`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src-tauri/src/live.rs#L1248-L1259)) with `anchor={} anchor_offset={} lcp={} committed_total={}`.
  - Did **not** alter `capturing`/`transcribing`, `live_cancel`/Cancel, or capture/decode timing logs.
- **`src/App.tsx`:**
  - Added `anchor_offset` and `anchor_method` to `TickEvent` ([`#L70-L75`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L70-L75)), displayed both in the `LocalAgreement-2` inspector `<dl>` ([`#L970-L979`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L970-L979)), and added an `Anchor` column (`{t.anchor_method}@{t.anchor_offset}`) in the Recent Ticks table ([`#L994-L1014`](file:///c:/Users/wayvi/Documents/01_Repos/30_Whistle_Dictation_App/src/App.tsx#L994-L1014)).

---

## Verification

### Automated Checks (All Run After Final Edit)

1. **Standalone Rust tests for `agreement.rs` (`rustc --edition 2021 --test`):**
   - **7 passed, 0 failed** (`commits_only_the_agreed_prefix`, `disagreeing_words_stay_tentative`, `confirmed_words_are_never_revised`, `early_word_revision_does_not_freeze_tail_confirmation`, `token_merge_and_split_in_committed_prefix_still_confirms_tail`, `failed_fallback_search_holds_tentative_and_preserves_confirmed`, `boundary_confirmed_word_drop_still_recovers_and_confirms_tail`).
2. **Standalone Rust tests for `sanitize.rs` (`rustc --edition 2021 --test`):**
   - **4 passed, 0 failed**.
3. **Frontend TypeScript + Vite build (`cmd /c "npm run build"`):**
   - **Passed** (`✓ 20 modules transformed`, `dist/assets/index-D2zMi_W-.js 245.08 kB`, `built in 396ms`, exit code 0).
4. **Rust backend build (`cargo build --no-default-features` inside `src-tauri`):**
   - **Passed** (`Finished dev profile`, `20.86s`, exit code 0).

### Progressive Real-Speech Replay Through `cactus.exe` + `Agreement` (Verified After Final Edit)

Live interactive GUI dictation from a physical microphone cannot be driven from the isolated `WinSta0\exebox-*` shell desktop, so we replayed the real 30.01-second recorded dictation WAV `dictation_20261206_123557_976_utt1796560519010_tick010.wav` (saved from an earlier desktop dictation session in `%APPDATA%\com.whistle.dictation\debug_audio`) in progressive 2.0-second windows through `src-tauri\vendor\cactus\cactus.exe`, `sanitize_transcript_text`, and `Agreement::update`:

```text
[whistle-timing 1796561212224] tick=01 window=2.00s process_ms=341 final_flush=false anchor=exact anchor_offset=0 lcp=0 committed_total=0 committed_new=0 tentative=5 | raw="My purpose is actually to" | new_conf=[] | tent=["My", "purpose", "is", "actually", "to"]
[whistle-timing 1796561212922] tick=02 window=4.00s process_ms=693 final_flush=false anchor=exact anchor_offset=0 lcp=5 committed_total=5 committed_new=5 tentative=4 | raw="My purpose is actually to understand a problem one." | new_conf=["My", "purpose", "is", "actually", "to"] | tent=["understand", "a", "problem", "one."]
[whistle-timing 1796561216207] tick=03 window=6.00s process_ms=3280 final_flush=false anchor=exact anchor_offset=5 lcp=2 committed_total=7 committed_new=2 tentative=8 | raw="My purpose is actually to understand a probable one. So you said the same thing." | new_conf=["understand", "a"] | tent=["probable", "one.", "So", "you", "said", "the", "same", "thing."]
[whistle-timing 1796561218650] tick=04 window=8.00s process_ms=2433 final_flush=false anchor=exact anchor_offset=7 lcp=6 committed_total=13 committed_new=6 tentative=2 | raw="My purpose is actually to understand a probable one. So you said the simply it's" | new_conf=["probable", "one.", "So", "you", "said", "the"] | tent=["simply", "it's"]
[whistle-timing 1796561221448] tick=05 window=10.00s process_ms=2786 final_flush=false anchor=fallback_search anchor_offset=12 lcp=1 committed_total=14 committed_new=1 tentative=6 | raw="My purpose is actually to understand a probable one. So you said simply it is while you are actively." | new_conf=["simply"] | tent=["it", "is", "while", "you", "are", "actively."]
[whistle-timing 1796561224255] tick=06 window=12.00s process_ms=2795 final_flush=false anchor=fallback_search anchor_offset=13 lcp=6 committed_total=20 committed_new=6 tentative=1 | raw="My purpose is actually to understand a probable one. So you said simply it is while you are actively talking." | new_conf=["it", "is", "while", "you", "are", "actively"] | tent=["talking."]
[whistle-timing 1796561227337] tick=07 window=14.00s process_ms=3069 final_flush=false anchor=fallback_search anchor_offset=19 lcp=1 committed_total=21 committed_new=1 tentative=8 | raw="My purpose is actually to understand the problem one. So you said simply it is while you are actively talking. The app keeps really listening to your whole." | new_conf=["talking."] | tent=["The", "app", "keeps", "really", "listening", "to", "your", "whole."]
[whistle-timing 1796561230901] tick=08 window=16.00s process_ms=3544 final_flush=false anchor=fallback_search anchor_offset=20 lcp=8 committed_total=29 committed_new=8 tentative=5 | raw="My purpose is actually to understand the problem one. So you said simply it is while you are actively talking. The app keeps really listening to your whole sentence so far and regards." | new_conf=["The", "app", "keeps", "really", "listening", "to", "your", "whole"] | tent=["sentence", "so", "far", "and", "regards."]
[whistle-timing 1796561235049] tick=09 window=18.00s process_ms=4133 final_flush=false anchor=fallback_search anchor_offset=28 lcp=4 committed_total=33 committed_new=4 tentative=6 | raw="My purpose is actually to understand a probable one. So you said simply it is while you are actively talking. The app keeps really listening to your whole sentence so far and regasing the texts or an over." | new_conf=["sentence", "so", "far", "and"] | tent=["regasing", "the", "texts", "or", "an", "over."]
[whistle-timing 1796561239513] tick=10 window=20.00s process_ms=4447 final_flush=false anchor=fallback_search anchor_offset=31 lcp=6 committed_total=39 committed_new=6 tentative=4 | raw="My purpose is actually to understand a probable one. So you said simply it is while you are actively talking. The app keeps relistening to your whole sentence so far and regasing the texts or an over several times a second." | new_conf=["regasing", "the", "texts", "or", "an", "over"] | tent=["several", "times", "a", "second."]
[whistle-timing 1796561244422] tick=11 window=22.00s process_ms=4883 final_flush=false anchor=fallback_search anchor_offset=38 lcp=4 committed_total=43 committed_new=4 tentative=4 | raw="My purpose is actually to understand the probable one. So you said simply it is while you are actively talking. The app keeps really listening to your whole sentence so far and regazing the texts or an over several times a second. Each time it compare" | new_conf=["several", "times", "a", "second."] | tent=["Each", "time", "it", "compare"]
[whistle-timing 1796561249810] tick=12 window=24.00s process_ms=5368 final_flush=false anchor=fallback_search anchor_offset=40 lcp=3 committed_total=46 committed_new=3 tentative=4 | raw="My purpose is actually to understand a probable one. So you said simply it is while you are actively talking. The app keeps relistening to your whole sentence so far and re-gazing the texts or an over several times second. Each time it compares its new guest." | new_conf=["Each", "time", "it"] | tent=["compares", "its", "new", "guest."]
[whistle-timing 1796561255760] tick=13 window=26.00s process_ms=5928 final_flush=false anchor=fallback_search anchor_offset=43 lcp=4 committed_total=50 committed_new=4 tentative=7 | raw="My purpose is actually to understand a probable one. So you said simply it is while you are actively talking. The app keeps relistening to your whole sentence so far and re-gazing the texts or an over several times second. Each time it compares its new guest to its previous guest word by one." | new_conf=["compares", "its", "new", "guest"] | tent=["to", "its", "previous", "guest", "word", "by", "one."]
[whistle-timing 1796561262233] tick=14 window=28.00s process_ms=6449 final_flush=false anchor=fallback_search anchor_offset=47 lcp=6 committed_total=56 committed_new=6 tentative=6 | raw="My purpose is actually to understand a probable one. So you said simply it is while you are actively talking. The app keeps relistening to your whole sentence so far and re-gazing the texts or an over several times second. Each time it compares its new guest to its previous guest word by words starting from the first word." | new_conf=["to", "its", "previous", "guest", "word", "by"] | tent=["words", "starting", "from", "the", "first", "word."]
[whistle-timing 1796561269029] tick=15 window=30.00s process_ms=6764 final_flush=false anchor=fallback_search anchor_offset=53 lcp=6 committed_total=62 committed_new=6 tentative=3 | raw="My purpose is actually to understand the probable one. So you said simply it is while you are actively talking. The app keeps relistening to your whole sentence so far and re-gazing the texts all and over several times second. Each time it compares its new guest to its previous guest word by words starting from the first word of the sentence." | new_conf=["words", "starting", "from", "the", "first", "word"] | tent=["of", "the", "sentence."]
[whistle-timing 1796561276362] tick=16 window=30.01s process_ms=7302 final_flush=true anchor=fallback_search anchor_offset=59 lcp=3 committed_total=67 committed_new=5 tentative=0 | raw="My purpose is actually to understand the probable one. So you said simply it is while you are actively talking. The app keeps relistening to your whole sentence so far and re-gazing the texts all and over several times second. Each time it compares its new guest to its previous guest word by words starting from the first word of the sentence. Thank you." | new_conf=["of", "the", "sentence.", "Thank", "you."] | tent=[]
```

Notice what the real replay demonstrates:
- At **tick 05**, `cactus.exe` dropped `"the"` right at the end of `confirmed` (`"... So you said the"` -> `"... So you said simply ..."`). `find_anchor` hit `fallback_search` (`anchor_offset=12`), confirmed `"simply"`, and then confirmed `6, 1, 8, 4` words across ticks 06–09.
- At **tick 10**, `"really listening"` merged into `"relistening"` (`-1` token shift), and `fallback_search` adjusted `anchor_offset=31` cleanly to confirm 6 more words; at **tick 11** it split back (`+1` shift, `anchor_offset=38`) and at **tick 12** merged again (`anchor_offset=40`), confirming steadily through tick 16 (`67` total confirmed words, zero freeze).

*(Note: Live UI desktop verification of a fresh spoken 15–20s dictation session with `Pipeline inspector` open and a normal clean dictation session without revisions remains for the user to confirm in the active desktop app window.)*

---

## Known Gaps & Edge Cases

- **Token count shifts larger than `±3` tokens:** `ANCHOR_SEARCH_RADIUS` is `3`. Because `find_anchor` centers its search around `confirmed.len()`, any permanent early token-count delta (`confirmed.len() - cur_anchor`) remains in the offset difference for the rest of the utterance; if cumulative merges/splits/insertions shift the boundary by more than `±3` tokens in one utterance, `find_anchor` will hit `Failed` and hold tentative until `final_flush`. Tracking a cumulative `last_anchor_offset` in a follow-up would eliminate drift beyond `±3` tokens across long utterances.
- **2-word splits where both adjacent confirmed words merge in an unlisted irregular way:** `pair_matches_merged` covers exact normalized concatenation and standard English contractions (`'m`, `'s`, `'re`, `'ll`, `'ve`, `'d`, `n't`). Unusual 2->1 phonetic collapses (e.g. `"going to"` -> `"gonna"` at the exact `confirmed` boundary) rely on `confirmed[n-3..n-1]` if `n >= 3` and the single token is treated as a 1-word substitution, which covers `gonna`-style merges only if `prev_tail` aligns at `end + 1`.
- **Two simultaneous boundary drops/revisions (`confirmed[n-2]` and `confirmed[n-1]` both altered):** If both of the final 2 confirmed words vanish/change simultaneously while earlier confirmed words are intact, the `n-3..n-1` check also misses and intentionally triggers `AnchorMethod::Failed` (Option 2a) rather than guessing deeper into `confirmed`.
