# Turkish Whistle — Slice Plan

Vertical-slice plan for the Turkish `.cact` model. Each slice is independently
shippable: it produces a measurable artefact and has an explicit exit gate.
Adapted from [`plan.md`](plan.md) (the original phase-by-phase execution plan);
this file is the running index of what is done, what is next, and what each slice
must prove.

Status as of **2026-12-05**.

---

## Invariants (apply to every slice)

1. **One normalizer.** Every dataset and every evaluation uses
   `tr_norm.normalize_text(..., mode="lower")` — NFC, Turkish-aware lowercasing
   (`I → ı`), apostrophes joined without a space, punctuation stripped, digits
   preserved. A slice that changes this must re-score every earlier row.
2. **Judge the built archive, not the trainer.** `finetune`'s greedy WER is a
   progress signal only; WER/CER/TTFT/LID/size in a report always come from
   `cactus.transcribe` on a `.cact`.
3. **Fixed test set.** `training/data/fleurs/test.jsonl` (742 clips, 2.595 h) is
   never trained on and never modified, so all slices stay comparable. Same for
   `validation.jsonl`.
4. **Report artefacts are files.** Each evaluation writes
   `training/reports/<slice>_<what>.{txt,json}` via `--save-report`; no numbers
   live only in a terminal scrollback.
5. **CLI invocation.** On this machine a native `cactus.exe` shadows the Python
   CLI, so every command goes through
   `python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" whistle …`
   and `adapters/`, `builds/`, `logs/`, `reports/` are created before
   `finetune`/`build` (the exporter has no `os.makedirs`).

---

## Slice 0 — Plumbing and memorization gate (20 clips)

**Question:** does prepare → finetune → build → evaluate work end to end, and does
the built archive reproduce clips it was trained on?

**Do:** 20-clip FLEURS subset (`prepare_fleurs_slice0.py`), train long enough to
memorize (up to 50 epochs), build, transcribe the same 20 clips with
`eval_cact.py --memorization-check`, comparing against the greedy WER passed in
via `--finetune-wer`.

**Exit gate:** built-model WER **< 5 %** on the 20 training clips; no tokenizer or
export error.

**Status: done.** Artefacts `adapters/slice0.safetensors` (6.8 MB) and
`builds/slice0.cact` (29.35 MB) exist. Caveat: no report file was saved for this
slice, so the exact gate number is not in `reports/`.

---

## Slice 1 — Full FLEURS baseline, one configuration

**Question:** what does a single sane LoRA config reach on real Turkish, and how
far is it from a zero-shot floor and a cheap reference model?

**Do:** full `tr_tr` (2524 / 337 / 742 clips), `--epochs 3 --lr 1e-2
--batch-size 16 --lora-rank 16 --lora-alpha 32 --tokens tokens.txt`; log
zero-shot base Whistle and faster-whisper `base` on the same test set; build
`builds/slice1_baseline.cact`; evaluate forced `tr` and `auto` over 742 clips.

**Exit gate:** pipeline clean, Turkish characters render, built-model FLEURS test
WER in the **25–35 %** band (Phase-3 go/no-go for scale-up).

**Status: complete — exit gate NOT met.**
* Dataset, fertility, zero-shot and reference reports exist (`slice1_fertility.txt`,
  `slice1_zeroshot_whistle.*`, `slice1_ref_whisper.*`, `slice1_ref_whisper150.*`).
* Training finished 2026-12-04 18:07 → `adapters/slice1_baseline.safetensors`;
  greedy WER 50.1 %; val loss 0.8673 → 0.6897 → 0.7036 (epoch 3 overfits, and
  `finetune` saves only the final epoch, so the adapter **is** the overfit one).
* Built `builds/slice1_baseline.cact` and evaluated 2026-12-05: **45.82 % WER /
  13.00 % CER** on 742 clips, 100 % `tr` detection (forced and auto identical),
  27.99 MiB, built 4.28 pp better than greedy.
* Gate (25–35 % WER): **FAIL**, 10.82 pp above the band.
* Details: [`../reports/slice1-final-report.md`](../../docs/reports/slice1-final-report.md)
  and [`slice1-training-report.md`](slice1-training-report.md).

---

## Slice 2 — Export, quantization and language-ID diagnostics

**Question:** how much accuracy does building cost, and does the model label its
own language correctly?

**Do:** build the Slice 1 adapter; measure the greedy→built delta; run
`--language auto` on the full test set for LID rate; try `--layers 6` (and `4`) to
see the WER / TTFT / size trade; triage the worst-20 (spacing, `▁` artefacts,
premature cutoffs, `ı`/`i` confusion, missing `ğ`).

**Exit gate:** quantization delta small (target ≤ 2 points absolute WER), auto LID
≥ 95 % on test, default 8-layer build ≤ 30 MB.

**Status: planned.** Needs Slice 1's adapter (already on disk).

---

## Slice 3 — Learning-rate sweep at fixed data

**Question:** is `lr 1e-2` actually the right rate for Turkish, and do 2 epochs
beat 3?

**Do:** three runs at `1e-3`, `3e-3`, `1e-2` (epochs 3, everything else fixed as
in Slice 1), plus a 2-epoch run of the winner. Select on validation loss, confirm
on test WER.

**Exit gate:** best config beats the Slice 1 result by ≥ 2 points WER, or the
report documents a genuine plateau with the numbers that show it.

**Status: planned.** Slice 1's epoch-3 overfit (val 0.690 → 0.704) is the prior
that 2 epochs + a lower rate may win.

---

## Slice 4 — Digit policy

**Question:** what should 532 train clips (21 %) containing digits become?

**Do:** compare three preparations on the winning config: keep digits as-is
(current), drop digit clips, expand numbers to Turkish words. Score all three on
the same test set, reporting on the digit-containing subset separately (133 test
clips) so the effect is not diluted.

**Exit gate:** one policy chosen by measured test WER, documented with the
per-subset numbers.

**Status: planned.** Currently an explicit open decision, not a silent default.

---

## Slice 5 — Scale-up (~100–200 h)

**Question:** how far does 10× more Turkish audio move WER?

**Do:** add `KaanAydinli/tsc-tr-filtered-94h-clean` (94 h, 72,245 utterances,
already 16 kHz, lowercase/unpunctuated — matches the Option A formatting), optional
Common Voice `tr` and 2–5 h of the actual target microphones. Keep FLEURS
validation/test strictly out. Train rank 16/32 with `lr 1e-3`/`3e-3`, 3–5 epochs,
`batch-size 32` if memory allows. Build `builds/whistle-tr-v1.cact`; re-score on
FLEURS test plus a held-out TSC/domain set; test `keywords=[...]` biasing on
Turkish proper nouns.

**Exit gate:** WER ≤ 20 % on FLEURS test, no regression on the domain set, and the
build still fits the deployment budget from Slice 2.

**Status: planned.**

---

## Slice 6 — Deployment and edge testing

**Question:** does the model survive the real product path?

**Do:** layer/size tuning against TTFT and decode tok/s, platform builds
(`--platform android-arm64`, `ios-arm64`, `linux-arm64`, `macos-arm64`), live
microphone and VAD testing in `whistle playground` (noisy room, phone mic),
always-on streaming behaviour.

**Exit gate:** the chosen build meets the latency/RAM target on the target device
with ≤ 1 point WER loss versus the unpruned build.

**Status: planned.**

---

## Slice 7 — Contingency: custom Turkish tokenizer (only if Slice 5 plateaus)

**Question:** is the frozen 8,192-piece European BPE the ceiling?

Base fertility is 4.66 tokens/word with 29.5 % byte-fallback tokens; `tokens.txt`
only brings it to 3.98. Turkish agglutination still fragments long words into 20+
pieces, which caps achievable WER.

**Do:** train a 4,096- or 8,192-piece SentencePiece BPE on Turkish transcripts,
then full encoder/decoder QAT fine-tuning (~150–250 h: TSC + Common Voice +
FLEURS), export through `cactus/model/export.py`. Reference approach:
`MaorB/whistle-he`.

**Exit gate:** the custom-tokenizer model beats the Slice 5 LoRA build by a margin
that justifies losing the shared vocabulary (and therefore multilingual reuse).

**Status: planned, gated on Slice 5.** Do not start before Slice 5 has numbers.

---

## Where the evidence lives

| What | Path |
|---|---|
| Slice 1 full report | `training/docs/slice1-training-report.md` |
| Original phase plan | `training/docs/plan.md` |
| Dataset manifests + stats | `training/data/fleurs/{train,validation,test}.jsonl`, `stats.json` |
| Fertility | `training/reports/slice1_fertility.txt` |
| Zero-shot floor | `training/reports/slice1_zeroshot_whistle.{txt,json}` |
| Reference model | `training/reports/slice1_ref_whisper.{txt,json}`, `slice1_ref_whisper150.*` |
| Training log | `training/logs/slice1_train.log` |
| Adapters / builds | `training/adapters/`, `training/builds/` |

Reproduction commands: [`../README.md`](../README.md).
