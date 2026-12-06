# Slice 0 — Retroactive Verification Report

Date: **2026-12-05**
Scope: verify the Slice 0 artefacts still exist at the recorded sizes, and that the
built `slice0.cact` actually memorized the 20 training clips.

Verdict: **PASS.** Built-model WER **0.00 %** on 20/20 clips against a `< 5 %` gate.

---

## 1. Artefact check

| Artefact | Expected | Actual bytes | Actual size | Match |
|---|---|---|---|---|
| `training/adapters/slice0.safetensors` | 6.8 MB | 6,826,112 | 6.83 MB (6.51 MiB) | yes |
| `training/builds/slice0.cact` | 29.35 MB | 29,351,929 | 29.35 MB (27.99 MiB) | yes |

The recorded figures were decimal MB; both files are byte-identical in size to what
the Slice 0 build produced. Adapter metadata, read from the safetensors header:

```
base       checkpoints/whistle_cq4.safetensors
rank       16      scale 2.0    seed 0
languages  en, de, fr, es, it, nl, pl, tr
pieces     18        tensors 31
```

`adapters/slice0.safetensors` is 6,826,112 bytes — the same byte count as
`adapters/slice1_baseline.safetensors`, which is expected: the LoRA adapter shape is
fixed by `--lora-rank 16` regardless of how much data was trained on.

---

## 2. Original greedy WER: unrecoverable

`--finetune-wer` was **not** passed, because the Slice 0 training run's greedy WER no
longer exists anywhere on disk:

* `training/logs/` contains only Slice 1 logs (`slice1_*.log`); no `slice0_*.log`.
* No Slice 0 report was ever written (`reports/` had only Slice 1 files before this run).
* `docs/done.md`, `docs/roadmap.md`, `docs/troubleshooting.md` and `training/README.md`
  do not record the number.

The greedy-vs-built delta for Slice 0 therefore cannot be reconstructed. Since the
built model scores 0.00 %, the missing greedy number could only have been ≥ 0, i.e. it
cannot change the gate result.

---

## 3. Command run

```bash
cd training
PYTHONIOENCODING=utf-8 python eval_cact.py \
  --jsonl data/slice0/slice0.jsonl \
  --weights builds/slice0.cact \
  --language tr \
  --memorization-check \
  --save-report reports/slice0_memorization \
  > logs/slice0_memorization.log 2>&1
```

Manifest: `training/data/slice0/slice0.jsonl`, 20 clips, the same 20 used to train
Slice 0 (re-derived from `prepare_fleurs_slice0.py` output, not re-downloaded).

Duration: well under two minutes for all 20 clips.

---

## 4. Results (exact, from `reports/slice0_memorization.json`)

```
Weights        : builds/slice0.cact
Language arg   : tr
Clips          : 20
Scored clips   : 20 (skipped empty references: 0)
Normalized WER : 0.00%   (CER: 0.00%)  [mode=lower]
Slice 0 memorization gate (<5% built-model WER): PASS
Mean TTFT (excluding first clip): 343.9 ms
Mean Decode    : 90.2 tok/s
Detected 'tr'  : 20/20 (100.0%)
Length ratio   : 1.000 (hyp 2557 / ref 2557 chars)
Premature cuts : 0 clips
Replacement ch : 0 U+FFFD in raw hypotheses
Model size     : 27.99 MB (builds\slice0.cact)
TR char counts : {'ğ': 21, 'ş': 28, 'ı': 95, 'ç': 23, 'ö': 14, 'ü': 58}
Decomposed marks: {'U+0307': 0, 'U+0327': 0, 'U+0306': 0}
```

All 20 hypotheses are character-identical to the references after normalization, so
the worst-20 list is simply all 20 clips at `WER=0.0 %`.

Report files written: `reports/slice0_memorization.txt`, `reports/slice0_memorization.json`.

---

## 5. Exit gate

| Gate | Requirement | Measured | Result |
|---|---|---|---|
| Built-model WER on the 20 memorized clips | `< 5 %` | **0.00 %** | **PASS** |
| Tokenizer / export error | none | none; 18 new pieces merged, build exit 0, `tr` detected 20/20, all six Turkish letters present | **PASS** |

---

## 6. What this does and does not prove

**Proves:** the pipeline is sound end to end. Audio preparation, transcript
normalization, `tokens.txt` piece mapping, LoRA training, W4A8 merge and `.cact`
export all work, and a built archive reproduces its training clips exactly — with
native Turkish characters (`ı` 95, `ü` 58, `ş` 28, `ç` 23, `ğ` 21) and no U+FFFD or
decomposed combining marks.

**Does not prove:** anything about generalization. 20 clips memorized means the model
can fit; it says nothing about WER on unseen Turkish speech. That is Slice 1's job.

**Data artefact worth knowing:** two of the 20 references contain an upstream FLEURS
defect — `başlıca yerel birasınumber onedır` (English "number one" glued into the
Turkish word). The model reproduced the defect exactly, which is the correct
memorization behaviour but a reminder that reference transcripts have their own noise.

---

## 7. Note on `finetune` checkpointing (relevant to Slice 1)

Inspecting `cactus/model/whistle_finetune.py::finetune_main` (installed package,
version as used for both runs): the training loop keeps `train` (LoRA factors +
embedding rows) only in memory, evaluates validation loss once per epoch and **prints**
it, then after the final epoch calls `write_adapter(out, ...)` exactly once.

* There is **no per-epoch checkpoint**, no best-checkpoint selection, no early
  stopping, and no `--resume`.
* `--checkpoint-dir`/`checkpoints/` holds the **base** model
  (`checkpoints/whistle_cq4.safetensors`, 220,618,364 bytes, written 2026-12-01 20:20 —
  before Slice 0 training at 21:37), not a training checkpoint.

So every adapter on disk is the final epoch's weights, and validation-loss history is
only ever in the log.
