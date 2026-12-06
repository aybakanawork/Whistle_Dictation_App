# Slice 1 — Final Report (full FLEURS baseline)

Date: **2026-12-05**
Model: `builds/slice1_baseline.cact` (27.99 MiB / 29,351,929 bytes, W4A8, 681 tensors)
Evaluation set: `training/data/fleurs/test.jsonl` — 742 clips, 2.595 h, never trained on

Verdict: **FAILS the exit gate.** Built-model test WER **45.82 %** against the
required 25–35 % band. Every other check passes.

---

## 1. Which weights were built (the checkpoint question)

Checked in the installed package's `cactus/model/whistle_finetune.py::finetune_main`:

```python
for epoch in range(args.epochs):
    ...
    print(f"  {'epoch':<9} {epoch + 1}/{args.epochs}  loss {last:.4f}  val {val:.4f}")
# after the loop, once:
os.makedirs(os.path.dirname(os.path.abspath(out)), exist_ok=True)
write_adapter(out, {...})
```

**Answer: `finetune` saves only the final epoch's LoRA weights.** There is no
per-epoch checkpoint, no best-by-validation-loss selection, no early stopping and no
`--resume`. Validation loss is printed once per epoch and never persisted. `--out` is
the only artefact, written after the last step of the last epoch.

Consequently `adapters/slice1_baseline.safetensors` **is the epoch-3 (overfit)
checkpoint**: validation loss 0.6897 at epoch 2 rose to 0.7036 at epoch 3 while train
loss fell 0.4329 → 0.2215.

**Could epoch 2 be recovered cheaply?** No.

* Nothing was written during training; the LoRA factors and embedding rows existed only
  in JAX memory until the single `write_adapter` call.
* `training/checkpoints/` contains exactly one file — `whistle_cq4.safetensors`
  (220,618,364 bytes, mtime 2026-12-01 20:20), which is the **base** CQ4 model the
  adapter was trained against (the adapter's own metadata records
  `base = checkpoints/whistle_cq4.safetensors`). It predates the training run that
  ended 2026-12-04 18:07 and holds no Turkish LoRA state.

So the run proceeded with the epoch-3 weights, as allowed by the task. **Flagged:** any
Slice 1 number below is a lower bound on what this configuration can do; a 2-epoch
retrain is the obvious next experiment (see §8).

Adapter metadata (read from the safetensors header, not inferred):

```
base       checkpoints/whistle_cq4.safetensors
rank       16     scale 2.0     seed 0
languages  en, de, fr, es, it, nl, pl, tr
pieces     18     tensors 31     bytes 6,826,112
```

---

## 2. Exact commands run

Build:

```bash
cd training
PYTHONIOENCODING=utf-8 python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" \
  whistle build --lora adapters/slice1_baseline.safetensors --out builds/slice1_baseline.cact
```

Build output:

```
  base      C:\Users\wayvi/.cache\cactus\models\whistle\88cb00...\whistle.cact  16.92 MB
  merged    15 weight groups  18 new pieces  adapters/slice1_baseline.safetensors
  depth     8 decoder layers
  wrote     builds/slice1_baseline.cact  29.35 MB  681 tensors  W4A8  languages en, de, fr, es, it, nl, pl, tr
```

Both evaluations were run concurrently (two processes, 742 clips each, ≈23 min wall
clock for both):

```bash
PYTHONIOENCODING=utf-8 python eval_cact.py --jsonl data/fleurs/test.jsonl \
  --weights builds/slice1_baseline.cact --language tr --finetune-wer 50.1 \
  --save-report reports/slice1_eval_tr    > logs/slice1_eval_tr.log 2>&1

PYTHONIOENCODING=utf-8 python eval_cact.py --jsonl data/fleurs/test.jsonl \
  --weights builds/slice1_baseline.cact --language auto --finetune-wer 50.1 \
  --save-report reports/slice1_eval_auto  > logs/slice1_eval_auto.log 2>&1
```

Artefacts: `reports/slice1_eval_tr.{txt,json}`, `reports/slice1_eval_auto.{txt,json}`,
`logs/slice1_eval_tr.log`, `logs/slice1_eval_auto.log`, `logs/slice1_build.log`.

---

## 3. Results

| Metric | Forced `tr` | `auto` (LID) |
|---|---|---|
| Clips scored | 742 / 742 | 742 / 742 |
| **Normalized WER** | **45.82 %** | **45.82 %** |
| Normalized CER | 13.00 % | 13.00 % |
| Raw-reference WER (un-normalized FLEURS text) | 60.05 % | 60.05 % |
| Raw-reference CER | 16.68 % | 16.68 % |
| `finetune` greedy WER (input) | 50.10 % | 50.10 % |
| **Built minus greedy** | **−4.28 pp** | **−4.28 pp** |
| Mean TTFT (excl. first clip) | 508.7 ms | 506.5 ms |
| Mean decode | 59.5 tok/s | 58.9 tok/s |
| Detected `tr` | 742/742 (100.0 %) | 742/742 (100.0 %) |
| Length ratio (hyp chars / ref chars) | 1.005 (96,244 / 95,720) | 1.005 |
| Premature cutoffs | 1 clip | 1 clip |
| U+FFFD | 0 | 0 |
| Model size | 27.99 MiB | 27.99 MiB |

**The two runs are numerically identical.** With `--language auto` all 742 clips were
labelled `tr`, so auto-LID costs nothing on this set — but this is a Turkish-only test
set, so 100 % here measures that `<|tr|>` fires reliably, **not** that the model can
discriminate Turkish from English/Polish. Cross-language LID is still unmeasured.

### Turkish characters in hypotheses vs references

Reference side: 95,720 normalized characters (the `ref_chars` the report itself
counts). Hypothesis side: 96,244 characters.

| char | ref count / 1000 chars | hyp count / 1000 chars | hyp÷ref |
|---|---|---|---|
| ğ | 746 / 7.79 | 827 / 8.59 | 1.10 |
| ş | 1239 / 12.94 | 1267 / 13.17 | 1.02 |
| ı | 3719 / 38.85 | 4100 / 42.60 | 1.10 |
| ç | 889 / 9.29 | 863 / 8.97 | 0.97 |
| ö | 621 / 6.49 | 567 / 5.89 | 0.91 |
| ü | 1436 / 15.00 | 1552 / 16.13 | 1.08 |
| â / î / û | 8 / 3 / 0 | 0 / 0 / 0 | — |

Turkish letters are produced at 0.91–1.10× the reference rate, i.e. **no systematic
loss of `ğ`, `ı`, `ş`, `ç`, `ö`, `ü`** — the zero-shot model produced literally zero of
them. `â`, `î`, `û` never appear in hypotheses (they occur 8 / 3 / 0 times in 96,461
reference chars, so this is not a measurable defect). No U+FFFD and no decomposed
combining marks (U+0307/U+0327/U+0306 all 0).

---

## 4. Exit gate

| Gate | Requirement | Measured | Result |
|---|---|---|---|
| Pipeline runs end to end | clean build + eval | build exit 0; both evals exit 0; 742/742 scored | **PASS** |
| Turkish characters render | present, no corruption | all six letters present at 0.91–1.10× ref rate; 0 U+FFFD; 0 decomposed marks | **PASS** |
| **FLEURS test WER** | **25–35 %** | **45.82 %** | **FAIL (10.82 pp above the 35 % bound)** |
| Quantization cost | small delta | built is 4.28 pp *better* than the greedy training estimate | **PASS** |
| Auto LID | reliable | 742/742 `tr` | **PASS (on Turkish-only data)** |

Slice 1 does **not** clear its gate. The build, export, tokenizer merge and decode path
are all sound; the shortfall is model quality from 8.28 h of audio in 3 epochs with the
last epoch overfitting.

---

## 5. Quantization delta

`finetune`'s greedy number on the W4 STE weights was **50.1 %**; the built, actually
quantized `.cact` scores **45.82 %**, i.e. **−4.28 percentage points** — the built model
is *better*, so building costs no accuracy here.

Treat this as an ordering, not a precise delta: the trainer's greedy pass and
`cactus.transcribe` do not share a decode implementation, and the greedy number is a
single pass over the same test clips inside the training process. The useful conclusion
is that **there is no quantization penalty to chase** — no point exploring
`--layers`/precision trades to recover the gap.

---

## 6. Worst-20 analysis (`reports/slice1_eval_tr.json`)

Worst-20 spread: 240.0 % down to 85.0 % WER. Corpus CER of 13.00 % against WER of
45.82 % (≈3.5×) is itself the headline: character accuracy is decent, but Turkish
agglutination means a single wrong suffix letter marks a whole long word wrong.

| Pattern | Count in worst-20 | Evidence |
|---|---|---|
| **Word-boundary / segmentation artefacts** | dominant (≈15 of 20) | `başkomiser` → `baş komiser`; `radyoaktif` → `radio aktiv`; `itfaiye ekipleri` → `itfaiyekleri`; `ateş açtı` → `atişaçtı`; `süper g` → `superjii` |
| **Digits: spoken/written inconsistency** | 8 of 20 refs contain digits | `117` → `yüzongiye de`; `12.00` → `on iki sıbır`; `11:35` → `on gürotuzu beşte`; `20si` → `yirmisi`; but `m16` → `emun altı` (verbalized) and `11`, `16` sometimes kept as digits |
| **Proper nouns / loanwords mangled** | ≈8 of 20 | `lakkha singh` → `lakasıyınk`; `rolando mendoza` → `roğlan domandoza`; `chandra shekhar` → `chandra şek har`; `chhappan bhog` → `çapbank bu` |
| **Runaway repetition** | 1 of 20 | one clip loops `ve bililli konularını` 20+ times → 240 % WER, 159 % CER |
| **Over-generation (hyp longer than ref)** | 3 of 20 exceed 1.3× ref words; 19 of 20 exceed 1.0× | word-count ratios 1.00–2.90 |
| **Premature cutoff / truncation** | **1 clip in the whole corpus** | hyp < 0.8× ref words in 1 of 20 worst; corpus length ratio 1.005 |
| **`ı`/`i` confusion** | not systematic | `ı` at 1.10× ref rate, `ğ` at 1.11×, `ş` at 1.02× |
| **`▁` artefacts** | none observed | no `▁` character appears in any stored hypothesis |

**Reading the evidence:** the errors are not language failure (unlike zero-shot's
0/150 `tr` and 135 % WER). They are *orthographic segmentation* errors — the model
splits or glues Turkish words at the wrong boundary, spells numbers in the opposite
convention from the reference, and mangles unseen proper nouns. Truncation, the classic
`.cact` export failure mode, is almost absent (1 clip), which is further evidence the
build is correct.

---

## 7. Comparison with the baselines on the same test set

| System | Clips | WER | CER | `tr` LID | Notes |
|---|---|---|---|---|---|
| Base Whistle zero-shot (`auto`) | 150 | 135.25 % | 73.43 % | 0 % | language failure, repetition loops |
| faster-whisper `base` int8 (`tr`) | 742 | 29.65 % | 8.00 % | 100 % | 74 M params, reference quality |
| **Slice 1 LoRA `.cact` (`tr`)** | **742** | **45.82 %** | **13.00 %** | **100 %** | 8.28 h audio, 3 epochs, epoch-3 overfit |

Slice 1 is **89.4 points better than zero-shot** and **16.2 points worse than the
faster-whisper `base` reference**, which has ~9× the parameters and far more data. The
gap to the reference is in the expected direction for 8 h of training data; the size of
the gap is what the exit gate was there to catch.

---

## 8. What to do next (Slice 2/3/4 inputs)

1. **Retrain 2 epochs** with the same config — validation loss already showed epoch 3
   is overfit, and this is the cheapest possible improvement (≈2/3 of the run cost).
   That is Slice 3's first experiment and should be run before any LR sweep.
2. **Digit policy (Slice 4) is now evidence-backed**: the model verbalizes digits it
   should keep and keeps digits it should verbalize, on 8 of the worst 20. 532 training
   clips (21 %) contain digits; expanding numbers to Turkish words at prep time is the
   strong candidate.
3. **Word-boundary errors point at the tokenizer, not the acoustic model.** Base
   fertility is 4.66 tok/word with 29.5 % byte fallback; the boundary confusion is
   consistent with segmenting long agglutinated words into European subwords. Worth
   checking `tokens.txt` additions of frequent Turkish suffixes (top 50–100 pieces
   appearing ≥ 30 times) before considering the Phase-6 custom tokenizer.
4. **Do not chase the quantization delta** — there isn't one (built is 4.28 pp better
   than greedy).
5. **Cross-language LID is unverified.** 100 % on Turkish-only data proves `<|tr|>`
   fires; it does not prove the model rejects English. Needs a mixed-language probe.
