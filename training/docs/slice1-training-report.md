# Slice 1 — Full FLEURS Turkish Baseline (Cactus Whistle)

Status snapshot: **2026-12-05**. Training finished 2026-12-04 18:07; the `.cact`
build and both built-model evaluations have since been completed — see
[`docs/reports/slice1-final-report.md`](../../docs/reports/slice1-final-report.md).
**Built-model test WER: 45.82 % — the 25–35 % exit gate is not met.**
This document is the preparation/training record; the final report supersedes its
pending rows.

Paths are relative to the repo root (`training/…`), i.e. `../` from this document.

---

## 1. Goal

Run the first real Whistle finetune for Turkish on the **full** `google/fleurs`
`tr_tr` data (one configuration, no LR sweep yet), then build a quantized
`.cact` and measure it against a zero-shot floor and a cheap reference ASR model
on the same held-out test set, using a single shared normalizer
(`tr_norm.normalize_text(..., mode="lower")`: NFC, Turkish-aware lowercasing,
apostrophes joined without spaces, digits preserved, punctuation stripped).

---

## 2. Tooling added / changed in `training/`

| File | Change |
|---|---|
| `prepare_fleurs_full.py` | **New.** Downloads `data/tr_tr/{train,dev,test}.tsv` + `audio/{...}.tar.gz` through `huggingface_hub` (cached), converts every clip to 16 kHz mono PCM16 WAV, filters `0.2 s ≤ duration ≤ 30 s` and empty normalized text, writes `data/fleurs/{train,validation,test}.jsonl` with `audio`, `text`, `language`, `duration_s`, `raw_reference`, `n_base_tokens`. Prints clip counts/hours/skips, digit counts, 320-token overflow, cross-split `file_name` and normalized-text overlap; merges into `data/fleurs/stats.json`. `--splits` prepares a subset. |
| `eval_cact.py` | **Rewritten.** Kept normalized + raw-reference WER/CER, TTFT (first clip excluded), decode tok/s, TR character counts, decomposed-mark counts, worst-k dump, `--finetune-wer`, `--memorization-check`. Added `--limit N`, `--save-report <stem>` (writes `<stem>.txt` + `<stem>.json`), U+FFFD count, hypothesis/reference character length ratio, premature-cutoff count (`len(hyp) < 0.5·len(ref)`, `len(ref) ≥ 30`), and `.cact` size. |
| `eval_whisper.py` | **New.** faster-whisper (`int8`, CPU) reference baseline using the same `tr_norm` normalizer; reuses `text_metrics`/`write_report` from `eval_cact.py`. |
| `README.md` | **Rewritten** for Slice 1: Python-CLI invocation rule, directory prerequisites, prepare → fertility → finetune → build → evaluate commands. |

Windows specifics honoured throughout: the Cactus CLI is always invoked as
`python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" …`
(a native `cactus.exe` shadows it on `PATH`), and `adapters/`, `builds/`, `logs/`,
`reports/` are created up front because `export.py` does not call `os.makedirs`.

---

## 3. Dataset (`training/data/fleurs/`)

| Split | Clips | Hours | Mean dur. | Dropped | Digit clips | Max base tokens | >320 tokens |
|---|---|---|---|---|---|---|---|
| train | 2524 | 8.283 | 11.81 s | 2 (>30 s) | 532 | 201 | 0 |
| validation (`dev`) | 337 | 1.112 | 11.88 s | 1 (>30 s) | 44 | 163 | 0 |
| test | 742 | 2.595 | 12.59 s | 1 (>30 s) | 133 | 211 | 0 |
| **total** | **3603** | **11.99** | | 4 | 709 | | **0** |

Integrity checks (verified across all three manifests):

* `train/validation`: 0 shared `file_name`, 0 shared normalized text
* `train/test`: 0 shared `file_name`, 0 shared normalized text
* `validation/test`: 0 shared `file_name`, 0 shared normalized text
* No clip exceeds Whistle's 320-token limit (max 211 on test, 201 on train).
* Within-split duplicate readings are expected FLEURS multi-speaker recordings and
  were **kept intact**: train 1401 unique texts / 2524 rows, validation 144 / 337,
  test 329 / 742.
* Digit-containing clips are **kept and counted** (532 / 44 / 133), not excluded —
  numeric-spelling policy remains an open decision (see §7).

### Tokenizer fertility (`training/reports/slice1_fertility.txt`)

Checked with the real Whistle SentencePiece model
(`site-packages/cactus/model/tokenizer.model`, 8192 pieces):

| Metric | Value |
|---|---|
| Base fertility | 4.66 tokens/word (0.71 tokens/char) |
| Byte-fallback tokens (`<0x..>`) | 56,906 (29.5 % of all base tokens) |
| `<unk>` pieces | 0 |
| Max tokens in one clip | 201 (limit 320) |
| Estimated after `tokens.txt` | 3.98 tokens/word |

All nine `tokens.txt` entries occur in the training transcripts — `ı` 12467,
`ü` 4564, `ş` 3825, `ç` 3052, `ğ` 2671, `ö` 1843, `â` 12, `î` 1, `û` 1 — so
every added piece is justified. Characters still uncovered are loanword artefacts
(`í` 6, `¥` 4, `ã` 2, `ú` 2, `°` 2, `á` 1) and cost only a few byte-fallback
tokens.

---

## 4. Evaluation on `data/fleurs/test.jsonl`

Same normalizer (`mode="lower"`) for every row.

| System | Clips | Norm WER | CER | Mean TTFT* | Decode | `tr` LID | U+FFFD | Length ratio | Premature cutoffs | Size |
|---|---|---|---|---|---|---|---|---|---|---|
| Base Whistle, zero-shot (`--language auto`) | 150 | **135.25 %** | 73.43 % | 8554.9 ms | 27.8 tok/s | **0 %** | 0 | 1.100 | 6 | 16.1 MB |
| faster-whisper `base` int8 (`tr`) | 742 | **29.65 %** | 8.00 % | n/a | n/a | 100 % | 0 | 1.002 | 0 | ~74 M params |
| faster-whisper `base` int8 (`tr`) | 150 | 28.06 % | 7.76 % | n/a | n/a | 100 % | 0 | 1.006 | 0 | ~74 M params |
| Slice 1 LoRA, greedy W4 (from `finetune`, **not** a build) | 742 | 50.10 % | n/a | n/a | n/a | n/a | n/a | n/a | n/a | 6.8 MB adapter |
| Slice 1 baseline `.cact` (`--language tr`) | 742 | **45.82 %** | 13.00 % | 508.7 ms | 59.5 tok/s | 100 % | 0 | 1.005 | 1 | 27.99 MiB |
| Slice 1 baseline `.cact` (`--language auto`) | 742 | **45.82 %** | 13.00 % | 506.5 ms | 58.9 tok/s | 100 % | 0 | 1.005 | 1 | 27.99 MiB |

\* TTFT excludes the first clip. Zero-shot was limited to 150 clips because base
Whistle decodes at ≈12 s/clip on this CPU (≈2.5 h for all 742); the 150-clip rows
are directly comparable with the reference row at the same limit.

Report artefacts:

* `training/reports/slice1_zeroshot_whistle.{txt,json}`
* `training/reports/slice1_ref_whisper.{txt,json}` (full 742 clips)
* `training/reports/slice1_ref_whisper150.{txt,json}` (first 150 clips)
* `training/reports/slice1_fertility.txt`

### Error patterns observed

**Zero-shot base Whistle** — complete language failure, which sets the floor:

* Language ID never fires (`0/150` detected `tr`); hypotheses are Polish, English
  and French (`pol`, `en`, `fr`).
* Degenerate repetition loops (`"w krótkiej oznaczeniu"` ×11,
  `"Galicia Reni Yezomana"` ×15) inflating length ratio to 1.10.
* 6 clips cut off before half the reference length.
* Turkish-specific letters essentially absent (`ğ` 0, `ş` 0, `ı` 0).

**faster-whisper `base`** — realistic reference quality, and it shows where the
remaining error mass is:

* Errors concentrate on proper nouns and foreign names
  (`Lakkha Singh` → “Laka sink”, `Chhappan Bhog` → “Çapban Vook”).
* Digits are verbalised (`10.000` → “10 bin”).
* One repetition loop in the worst-20.
* CER 8.00 % vs WER 29.65 %: errors are mostly suffix/letter level on long
  agglutinated words, i.e. exactly what Turkish WER punishes.

**Slice 1 baseline** — cannot be assessed until training finishes; the specific
questions for its worst-20 dump are word-spacing, `▁` artefacts and premature
cutoffs compared with Slice 0.

---

## 5. Baseline training run

Configuration (single config, no sweep — sweep is Slice 3):

```text
--language tr --tokens tokens.txt --epochs 3 --lr 1e-2 --batch-size 16
--lora-rank 16 --lora-alpha 32 --out adapters/slice1_baseline.safetensors
```

Startup facts from `training/logs/slice1_train.log`:

* `backend cpu float32`, 2524 train / 337 validation / 742 test clips (497 min audio)
* `vocab 9 tokens, 18 new pieces, new languages tr`, `tokens 9/9 appear in the transcripts`
* `numerics CQ W4 STE + A8 (matches export)`, `lora rank 16 alpha 32, 15 weight groups + 19 vocabulary rows`
* `schedule 474 steps, warmup 23, cosine decay, clip 1.0`

### Result (completed)

| Epoch | Train loss | Validation loss |
|---|---|---|
| 1 | 0.8436 | 0.8673 |
| 2 | 0.4329 | 0.6897 |
| 3 | 0.2215 | **0.7036** |

* Final step loss 0.2241 at step 468/474; started 2026-12-01 ≈20:55, adapter written
  **2026-12-04 18:07**, process exit code 0.
* **Greedy WER 50.1 %** over all 742 test clips on the W4 weights — `finetune`'s own
  number, printed with the explicit warning that it is not a real-world figure.
  This is above the Phase-3 exit gate of 25–35 %, but the gate is defined on the
  **built** `.cact`, so the run is not yet judged.
* Validation loss bottoms out at epoch 2 and rises at epoch 3 (0.6897 → 0.7036)
  while train loss keeps falling (0.4329 → 0.2215): **the third epoch is already
  overfitting**. Two epochs is the better budget for the next run.
* Wall clock was ≈69 h against ≈13 h of pure step time (474 × ≈98 s) because the
  host was not continuously running. There is no resume support and the adapter is
  written only at the very end, so an interruption loses the whole run.

### Commands to finish the slice once training completes

```bash
cd training

python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" \
  whistle build --lora adapters/slice1_baseline.safetensors --out builds/slice1_baseline.cact

python eval_cact.py --jsonl data/fleurs/test.jsonl --weights builds/slice1_baseline.cact \
  --language tr   --save-report reports/slice1_eval_tr
python eval_cact.py --jsonl data/fleurs/test.jsonl --weights builds/slice1_baseline.cact \
  --language auto --save-report reports/slice1_eval_auto
```

Add `--limit 150` to compare row-for-row with the zero-shot and reference rows.

---

## 6. Verification performed

* `python -m unittest test_tr_norm test_check_fertility test_eval_cact` → **7 tests OK**
  (normalizer golden cases, apostrophe/digit rules, idempotence, byte-run decoding,
  `--language auto` omission, empty-reference handling, TTFT/`U+FFFD`/ratio lines).
* `prepare_fleurs_full.py` ran for all three splits; printed integrity block and
  `stats.json` reviewed; leak check re-verified directly across the three JSONLs.
* `check_fertility.py` run against the real 8192-piece tokenizer → report saved.
* `eval_cact.py` zero-shot run completed and wrote `.txt` + `.json`.
* `eval_whisper.py` first full run crashed after computing metrics (undefined
  variable in the worst-20 dump, so no report was written); fixed, verified
  end-to-end on a 3-clip smoke run, then re-run at 150 and 742 clips — both reports
  produced.
* Training finished with exit code 0; `adapters/slice1_baseline.safetensors` (6.8 MB)
  exists and the log ends with the greedy WER line.
* Built-model evaluation completed 2026-12-05: `builds/slice1_baseline.cact`
  (29,351,929 bytes), 45.82 % WER / 13.00 % CER on 742 clips, 100 % `tr` detection,
  1 premature cutoff, 0 U+FFFD. Built model scored 4.28 pp *better* than the greedy
  50.1 %, so building cost no accuracy.
* **Still unverified:** cross-language LID (the test set is Turkish-only), and any
  built-model number from a non-overfit checkpoint (none exists — `finetune` saves
  only the final epoch).

---

## 7. Open items / recommendations

1. **CPU cost is the binding constraint.** Full FLEURS (8.3 h) × 3 epochs is ≈13 h
   of pure step time here (474 × ≈98 s) and took ≈69 h wall clock on a host that
   was not continuously running. A GPU (`cactus-compute[train,gpu]`) makes this
   well under an hour. With the epoch-3 overfit, 2 epochs is also the better
   compute/quality trade-off.
2. **Digit policy is still undecided.** 532/2524 training clips (21 %) contain
   digits; the model must learn the spoken form from too little evidence. Either
   normalise numbers to words at prep time or drop digit clips for the first
   baseline.
3. **Vocabulary ceiling.** Base fertility is 4.66 tok/word and 29.5 % of tokens
   are byte fallbacks; `tokens.txt` recovers 3.98 tok/word. Long agglutinated
   words still fragment into 20+ pieces, which caps how low WER can go without a
   Turkish tokenizer (Phase 6 contingency).
4. **`â`, `î`, `û` are nearly dead weight** (12, 1, 1 occurrences) but harmless.
5. **Reference expectation:** faster-whisper `base` at 29.65 % WER / 8.00 % CER is
   the realistic target band for a 10 h Whistle LoRA; the plan's 25–35 % WER exit
   gate is consistent with that.
