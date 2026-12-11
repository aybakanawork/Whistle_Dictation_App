# Slice 1b — 2-Epoch Retrain Report

Date: **2026-12-06**
Model: `builds/slice1b_2epoch.cact` (27.99 MiB / 29,351,929 bytes, W4A8, 681 tensors)
Adapter: `adapters/slice1b_2epoch.safetensors` (6,826,112 bytes)
Evaluation set: `training/data/fleurs/test.jsonl` — 742 clips, 2.595 h, never trained on

Verdict: **FAILS the exit gate.** Built-model test WER **48.79 %** against the
required 25–35 % band — 13.79 pp above the 35 % bound.
The epoch-3 overfit hypothesis is **rejected**: 2 epochs is **2.97 pp worse** than the
3-epoch Slice 1 model, not better.

---

## 1. Purpose and what was built

Slice 1's saved adapter was the epoch-3 checkpoint, and its validation loss rose from
0.6897 (epoch 2) to 0.7036 (epoch 3) while train loss fell 0.4329 → 0.2215. The obvious
hypothesis was that those overfit epoch-3 weights cost test accuracy, and that a 2-epoch
run would score better while costing ⅔ of the training time.

This run tests exactly that: the Slice 1 recipe with `--epochs 2` and nothing else
changed.

`finetune` still writes only the final epoch (`write_adapter` is called once, after the
loop), so **`adapters/slice1b_2epoch.safetensors` is genuinely the epoch-2 weights** —
this is the checkpoint Slice 1 could not recover.

Adapter contents (from the build log, not inferred):

```
base      ~/.cache/cactus/models/whistle/88cb00eeb8928ddbcd410b491584f938ba030b07/whistle.cact  16.92 MB
merged    15 weight groups  18 new pieces  adapters/slice1b_2epoch.safetensors
depth     8 decoder layers
wrote     builds/slice1b_2epoch.cact  29.35 MB  681 tensors  W4A8  languages en, de, fr, es, it, nl, pl, tr
```

---

## 2. Exact commands run

Training (same config as Slice 1, only `--epochs 2` and `--out` differ):

```bash
cd training
PYTHONIOENCODING=utf-8 python -u -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" \
  whistle finetune data/fleurs/train.jsonl data/fleurs/validation.jsonl data/fleurs/test.jsonl \
  --language tr --tokens tokens.txt --epochs 2 --lr 1e-2 --batch-size 16 \
  --lora-rank 16 --lora-alpha 32 --out adapters/slice1b_2epoch.safetensors \
  > logs/slice1b_train.log 2>&1; echo "EXIT=$?" >> logs/slice1b_train.log
```

Startup block (as logged):

```
backend   cpu  float32
data      2524 train, 337 validation, 742 test clips  497.0 min to train on
vocab     9 tokens  18 new pieces  new languages tr
tokens    9/9 appear in the transcripts
numerics  CQ W4 STE + A8 (matches export)
lora      rank 16  alpha 32  15 weight groups  +19 vocabulary rows
schedule  316 steps  warmup 15  cosine decay  clip 1.0  (compiling...)
```

316 steps (474 in Slice 1) and warmup 15 (23 in Slice 1), so **per-step losses are not
directly comparable with the Slice 1 log** — only the epoch-boundary numbers are.

Build:

```bash
PYTHONIOENCODING=utf-8 python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" \
  whistle build --lora adapters/slice1b_2epoch.safetensors --out builds/slice1b_2epoch.cact
```

Build exit 0, wrote 29.35 MB, 681 tensors, W4A8, 8 languages — byte-identical size to
`builds/slice1_baseline.cact`.

Both evaluations, run concurrently (742 clips each):

```bash
PYTHONIOENCODING=utf-8 python eval_cact.py --jsonl data/fleurs/test.jsonl \
  --weights builds/slice1b_2epoch.cact --language tr --finetune-wer 53.6 \
  --save-report reports/slice1b_eval_tr   > logs/slice1b_eval_tr.log 2>&1

PYTHONIOENCODING=utf-8 python eval_cact.py --jsonl data/fleurs/test.jsonl \
  --weights builds/slice1b_2epoch.cact --language auto --finetune-wer 53.6 \
  --save-report reports/slice1b_eval_auto > logs/slice1b_eval_auto.log 2>&1
```

`--finetune-wer 53.6` is this run's own greedy number (§5), not Slice 1's.

Artefacts: `reports/slice1b_eval_tr.{txt,json}`, `reports/slice1b_eval_auto.{txt,json}`,
`reports/slice1b_summary.txt`, `reports/slice1b_worstdiff.txt`, `logs/slice1b_train.log`,
`logs/slice1b_build.log`, `logs/slice1b_eval_{tr,auto}.log`.

---

## 3. Epoch-by-epoch losses, against Slice 1

| Epoch | Slice 1b train | Slice 1b val | Slice 1 train | Slice 1 val |
|---|---|---|---|---|
| 1 | 0.7875 | 0.8235 | 0.8436 | 0.8673 |
| 2 | **0.4796** | **0.6964** | 0.4329 | **0.6897** |
| 3 | — | — | 0.2215 | 0.7036 |

Epoch 2 validation loss reproduces Slice 1's epoch-2 value to within **+0.0067 nats**
(0.6964 vs 0.6897), as required — the two runs are on the same trajectory at the epoch
boundary. Epoch 1 differs more (1b is lower on both train and val), which is expected
from the different warmup/step schedule, not from a config change.

Per-step trace at the tail (from `logs/slice1b_train.log`): 300 0.4185, 306 0.4418,
312 0.4382, then `epoch 2/2 loss 0.4796 val 0.6964`, then the greedy pass, then
`adapter adapters/slice1b_2epoch.safetensors`, `EXIT=0`.

Post-epoch note on cost: `finetune` runs a silent 742-clip greedy scoring pass **after**
the last step and **before** `write_adapter`, using `_score_quantised` in
`cactus/model/whistle_finetune.py`. Nothing is written to disk until that pass finishes,
which is why the adapter only appeared long after the `epoch 2/2` line (10:22 → 14:30
wall clock on this host, including host sleep). That pass is why the log stays silent for
so long at the end of a run.

---

## 4. Results

| Metric | Forced `tr` | `auto` (LID) |
|---|---|---|
| Clips scored | 742 / 742 | 742 / 742 |
| **Normalized WER** | **48.79 %** | **48.79 %** |
| Normalized CER | 13.58 % | 13.58 % |
| Raw-reference WER (un-normalized FLEURS text) | 62.06 % | 62.06 % |
| Raw-reference CER | 17.24 % | 17.24 % |
| `finetune` greedy WER (input) | 53.60 % | 53.60 % |
| **Built minus greedy** | **−4.81 pp** | **−4.81 pp** |
| Mean TTFT (excl. first clip) | 374.3 ms | 374.8 ms |
| Mean decode | 80.7 tok/s | 80.7 tok/s |
| Detected `tr` | 742/742 (100.0 %) | 742/742 (100.0 %) |
| Length ratio (hyp chars / ref chars) | 1.000 (95,677 / 95,720) | 1.000 |
| Premature cutoffs | 1 clip | 1 clip |
| U+FFFD | 0 | 0 |
| Model size | 27.99 MiB | 27.99 MiB |

The two runs are numerically identical apart from `language` and the TTFT field (checked
by diffing the two JSON reports with those two fields stripped). As with Slice 1, this is
a Turkish-only test set: 100 % `tr` measures that `<|tr|>` fires reliably, **not** that
the model discriminates Turkish from other languages.

**Timing caveat:** TTFT dropped 508.7 → 374.3 ms and decode rose 59.5 → 80.7 tok/s
against Slice 1, with the same architecture, layer count, tensor count and file size.
That is host state (load/thermals), not a property of these weights; do not read it as a
model improvement.

### Turkish characters in hypotheses vs references

Reference side: 95,720 normalized characters. Hypothesis side: 95,677.

| char | hyp count / 1000 chars | Slice 1 ref rate / 1000 | hyp÷ref |
|---|---|---|---|
| ğ | 824 / 8.61 | 7.79 | 1.11 |
| ş | 1266 / 13.23 | 12.94 | 1.02 |
| ı | 4041 / 42.24 | 38.85 | 1.09 |
| ç | 884 / 9.24 | 9.29 | 0.99 |
| ö | 556 / 5.81 | 6.49 | 0.90 |
| ü | 1612 / 16.85 | 15.00 | 1.12 |

Turkish letters are produced at 0.90–1.12× the reference rate — no systematic loss, same
range as Slice 1 (0.91–1.10×). No U+FFFD and no decomposed combining marks
(U+0307 / U+0327 / U+0306 all 0).

---

## 5. Quantization delta

`finetune`'s greedy number on the W4 STE weights was **53.6 %**; the built and actually
quantized `.cact` scores **48.79 %** — **−4.81 pp**, i.e. the built model is better, and
the direction and size match Slice 1's −4.28 pp. There is **no quantization penalty** to
chase here, and this replicates across two independently trained checkpoints.

Note the greedy number itself got worse with fewer epochs (50.1 → 53.6 %), on a
checkpoint whose validation loss is within 0.007 nats of Slice 1's epoch-2 checkpoint.
Greedy WER and validation loss are therefore only loosely coupled at this scale; neither
is a reliable early-stopping signal on its own.

---

## 6. Worst-20 analysis (`reports/slice1b_eval_tr.json`)

Worst-20 spread: **128.6 % down to 88.9 %** WER (Slice 1: 240.0 % → 85.0 %). Corpus CER
13.58 % against WER 48.79 % (≈3.6×) — the same shape as Slice 1 (13.00 / 45.82 ≈ 3.5×):
character accuracy is decent, but Turkish agglutination marks a long word wrong for one
bad suffix letter.

| Pattern | Count in worst-20 | Evidence |
|---|---|---|
| **Word-boundary / segmentation artefacts** | dominant (≈14 of 20) | `başkomiser` → `baş komiser`; `radyoaktif` → `radio aktiv`; `milletvekili` → `milet fekili` / `mületmekili`; `güreşçi` → `güreşti`; `ateş açtı` → `ateşactı` |
| **Digits: spoken/written inconsistency** | 7 of 20 refs contain digits | `802.11a` → `600 ki nokta on bira`; `12.00` → `on ikusubur`; `70 km` → `75 kilometre` (also a value error); `m16` → `emun altı` / `emonal` |
| **Proper nouns / loanwords mangled** | 11 of 20 | `rolando mendoza` → `rılan dumayan duza` (×3 clips); `chandra shekhar` → `shan dıra şek har` (×3); `lakkha singh` → `lakasıyın` (×2); `huhne` → `hunu` / `hugne` (×2); `802.11a` → `600 ki nokta on bira` |
| **Runaway repetition** | **0 of 20** | Slice 1's 240 % loop clip (`9137960629485773774.wav`) is gone from the worst-20 entirely |
| **Over-generation (hyp > 1.3× ref words)** | 1 of 20 (Slice 1: 3 of 20) | corpus length ratio 1.000 |
| **Premature cutoff / truncation** | **1 clip in the whole corpus** | `15582687392435515976.wav`, hyp 0.28× ref words (89.7 % WER, 78.9 % CER) — this is the corpus's single cutoff |
| **`ı`/`i` confusion** | not systematic | `ı` at 1.09× ref rate, `ğ` at 1.11×, `ş` at 1.02× |
| **`▁` artefacts** | none observed | no `▁` character in any stored hypothesis |

**Reading the evidence:** the failure mode is unchanged from Slice 1 — orthographic
segmentation, number convention, unseen proper nouns — but the *tail* is shorter. The
catastrophic repetition loop and two of the three over-generation cases are gone; the new
worst-20 members are ordinary hard clips (sports list, `802.11a/b/g` standards, a named
politician) rather than degenerate decodes. Truncation stays at 1 clip, the same as
Slice 1, which continues to indicate the export path is correct.

---

## 7. Comparison with Slice 1 and the baselines

| System | Clips | WER | CER | `tr` LID | Notes |
|---|---|---|---|---|---|
| Base Whistle zero-shot (`auto`) | 150 | 135.25 % | 73.43 % | 0 % | language failure, repetition loops |
| faster-whisper `base` int8 (`tr`) | 742 | 29.65 % | 8.00 % | 100 % | 74 M params, reference quality |
| **Slice 1 — 3 epochs (`tr`)** | **742** | **45.82 %** | **13.00 %** | **100 %** | epoch-3 (overfit?) checkpoint |
| **Slice 1b — 2 epochs (`tr`)** | **742** | **48.79 %** | **13.58 %** | **100 %** | epoch-2 checkpoint |

Against Slice 1, the 2-epoch model is **+2.97 pp worse on WER** and **+0.58 pp worse on
CER**; raw-reference WER/CER move the same way (+2.01 / +0.56 pp). It is still **86.46 pp
better than zero-shot** and **19.14 pp worse than faster-whisper `base`**.

Worst-20 overlap between the two runs is **11 of 20 clips**. Of those 11, Slice 1b is
better on 3, worse on 4 and identical on 4 — the hard clips are hard for both models,
with no systematic shift:

| Clip | Slice 1 | Slice 1b |
|---|---|---|
| `10147164563742619338.wav` (güreşçi) | 116.7 % | 100.0 % |
| `9394144658822050352.wav` (radyoaktif) | 109.1 % | 90.9 % |
| `9443279441624427239.wav` (başkomiser) | 100.0 % | 90.0 % |
| `11446785038892875951.wav` (lakkha singh) | 90.0 % | 90.0 % |
| `1769159075613236297.wav` (12.00 gmt) | 88.9 % | 88.9 % |
| `5146096610952736525.wav` (chandra shekhar) | 100.0 % | 100.0 % |
| `16009002066458451578.wav` (rolando mendoza) | 114.3 % | 114.3 % |
| `14629699940852218879.wav` (chandra shekhar) | 90.0 % | 110.0 % |
| `16673229312040116612.wav` (rolando mendoza) | 85.7 % | 100.0 % |
| `16759922620181283289.wav` (televizyon haberleri) | 85.7 % | 100.0 % |
| `6287505816645827074.wav` (rolando mendoza) | 114.3 % | 128.6 % |

`eval_cact.py` stores only the worst 20 per run, so a paired per-clip test over all 742
clips is not possible from these artefacts; the corpus-level gap and this 11-clip table
are what the saved data supports.

---

## 8. Exit gate

| Gate | Requirement | Measured | Result |
|---|---|---|---|
| Pipeline runs end to end | clean build + eval | train exit 0; build exit 0; both evals exit 0; 742/742 scored | **PASS** |
| Turkish characters render | present, no corruption | all six letters at 0.90–1.12× ref rate; 0 U+FFFD; 0 decomposed marks | **PASS** |
| **FLEURS test WER** | **25–35 %** | **48.79 %** | **FAIL — 13.79 pp above the 35 % bound, 23.79 pp above the 25 % bound** |
| Quantization cost | small delta | built is 4.81 pp *better* than the greedy training estimate | **PASS** |
| Auto LID | reliable | 742/742 `tr` | **PASS (on Turkish-only data)** |

Two epochs does **not** clear the gate, and it does not come close: it lands 2.97 pp
*higher* than the 3-epoch model.

---

## 9. Verdict on the epoch-3 overfit hypothesis

**Rejected.** The epoch-3 validation-loss uptick (0.7036 vs 0.6897) did not correspond to
worse test transcription — the 3-epoch checkpoint scores 45.82 %, the 2-epoch checkpoint
48.79 %.

What that means concretely:

1. **Loss on the 337-clip validation split is not a proxy for FLEURS test WER here.** A
   0.014-nat difference in val loss at epoch 3 (upward) accompanied a 2.97 pp *better*
   test WER, while a 0.007-nat difference between the two epoch-2 checkpoints accompanied
   a 3.5 pp difference in the trainer's own greedy WER. Validation loss at this data
   scale is too noisy to select checkpoints; a WER-on-dev held-out measurement is the
   only trustworthy selector.
2. **More Turkish data beats fewer epochs.** The direction is what the step count
   predicts: 474 steps (3 epochs) fit Turkish better than 316 steps (2 epochs) despite
   the val curve turning up.
3. **Do not spend more time on epoch/LR scheduling as the fix.** The gap to the gate is
   13.79 pp; the whole epoch-3-vs-epoch-2 effect is under 3 pp. The lever is data
   quantity/quality and tokenization, not the schedule.

---

## 10. What to do next

1. **Keep the 3-epoch weights** (`builds/slice1_baseline.cact`) as the current best
   Turkish model; Slice 1b is a diagnostic, not a replacement.
2. **Grow the Turkish hours.** 8.28 h of FLEURS is the binding constraint: this run is
   19.1 pp worse than faster-whisper `base` (the 3-epoch model: 16.2 pp) with ~9× fewer
   parameters — a data/coverage gap, not a training-schedule gap. Adding Turkish Common
   Voice / MLS / internal audio is the highest-expected-value change.
3. **Digits (Slice 4) stays evidence-backed** — 7 of this run's worst-20 refs contain
   digits, including a spoken form of `802.11a/b/g` and `12.00` as `on iki sıbır`.
   Expanding numbers to Turkish words at prep time is still the strong candidate.
4. **Word-boundary errors still point at the tokenizer** (`milletvekili` → `milet fekili`
   ×2 clips in the worst-20). Slice 1's suggestion stands: add frequent Turkish
   suffix pieces to `tokens.txt` before considering a custom tokenizer.
5. **Fix the checkpoint-selection workflow before the next long run.** Since `finetune`
   writes only the final epoch and spends a long silent stretch in the post-training
   greedy pass, every future experiment costs a full run for one checkpoint. A small
   wrapper that evaluates a dev split by WER per epoch (or a patched `finetune` that
   writes per-epoch adapters) would make the next round of experiments 3× cheaper.
6. **Cross-language LID is still unverified** — 100 % on Turkish-only data proves
   `<|tr|>` fires, not that English or Polish audio is routed elsewhere.
