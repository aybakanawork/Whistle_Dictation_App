# Turkish Whistle — Slice 1 (full FLEURS baseline)

Pipeline for one baseline LoRA config on the full `google/fleurs` `tr_tr` data,
using `mode="lower"` normalization from `tr_norm.py`.

**Windows note:** a native `cactus.exe` shadows the Python CLI on `PATH`. Always
invoke Cactus through Python:

```bash
python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()"
```

`cactus`'s export code does not create parent directories, so create
`adapters/`, `builds/`, `logs/` and `reports/` before running `finetune`/`build`.

## 1. Prepare the data

```bash
# train, validation (FLEURS dev) and test (FLEURS test)
python prepare_fleurs_full.py                            # all splits
python prepare_fleurs_full.py --splits dev,test           # subset
```

Downloads the FLEURS `tr_tr` TSVs and audio archives via `huggingface_hub`
(cached), converts every clip to 16 kHz mono PCM16 WAV under
`data/fleurs/audio/{train,validation,test}/`, filters clips outside
0.2 s - 30.0 s and clips whose normalized text is empty, and writes
`data/fleurs/{train,validation,test}.jsonl` with `audio`, `text`, `language`,
`duration_s`, `raw_reference` and `n_base_tokens`. It prints clip counts, hours,
per-split digit counts, cross-split `file_name` / normalized-text overlap and
how many clips exceed Whistle's 320 base tokens, and saves `data/fleurs/stats.json`.

## 2. Check tokenizer fertility

```bash
python check_fertility.py --jsonl data/fleurs/train.jsonl --tokens tokens.txt \
  --spm-model "C:/Users/wayvi/AppData/Roaming/Python/Python311/site-packages/cactus/model/tokenizer.model"
```

`--spm-model` is required; it must be the SentencePiece model of the exact
Whistle checkpoint being trained (default: `cactus.model.tokenizer.TOKENIZER_PREFIX + ".model"`).

## 3. Train one baseline config

```bash
python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" \
  whistle finetune data/fleurs/train.jsonl data/fleurs/validation.jsonl data/fleurs/test.jsonl \
  --language tr --tokens tokens.txt --epochs 3 --lr 1e-2 --batch-size 16 \
  --lora-rank 16 --lora-alpha 32 --out adapters/slice1_baseline.safetensors
```

## 4. Build the quantized `.cact`

```bash
python -c "import sys; from cactus.cli import main; sys.argv = ['cactus'] + sys.argv[1:]; main()" \
  whistle build --lora adapters/slice1_baseline.safetensors --out builds/slice1_baseline.cact
```

## 5. Evaluate on `data/fleurs/test.jsonl`

```bash
# trained model, forced Turkish and auto language ID
python eval_cact.py --jsonl data/fleurs/test.jsonl --weights builds/slice1_baseline.cact \
  --language tr --save-report reports/slice1_eval_tr
python eval_cact.py --jsonl data/fleurs/test.jsonl --weights builds/slice1_baseline.cact \
  --language auto --save-report reports/slice1_eval_auto

# zero-shot base Whistle floor (no Turkish token, so no --language tr)
python eval_cact.py --jsonl data/fleurs/test.jsonl --language auto --limit 150 \
  --save-report reports/slice1_zeroshot_whistle

# cheap reference model: faster-whisper base with the same normalizer
python eval_whisper.py --jsonl data/fleurs/test.jsonl --model base --language tr \
  --save-report reports/slice1_ref_whisper
```

`eval_cact.py` reports normalized/raw-reference WER and CER, mean TTFT (first clip
excluded), decode tok/s, `<|tr|>` detection rate, `U+FFFD` count, hypothesis /
reference character length ratio, premature-cutoff count and `.cact` size.
`--save-report <path>` writes `<path>.txt` (the printed report) and `<path>.json`
(the same metrics). `--limit N` runs only the first N clips; `--finetune-wer` and
`--memorization-check` compare the built model against finetune's greedy WER.

## Tests

```bash
python -m unittest test_tr_norm test_check_fertility test_eval_cact -v
```
