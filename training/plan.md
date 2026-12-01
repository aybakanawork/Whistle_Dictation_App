Here is a practical, phased plan to take **Whistle** from zero to a working, benchmarked Turkish `.cact` model—starting with a fast 10-hour MVP to validate the pipeline before scaling up to ~100+ hours.

---

### Step 0: Lock In 3 Decisions Before Writing Code

1. **Compute Environment**
   * **MVP (Phase 1–3, ~10 hours audio):** Works on Apple Silicon (`[train,metal]`) or a single mid-range CUDA GPU (`[train,gpu]`).
   * **Scale-Up (Phase 4+, ~100+ hours audio):** Strongly recommend an NVIDIA GPU (e.g., 16–24 GB+ VRAM locally or on cloud).
2. **Transcript Formatting (Cased vs. Lowercase)**
   * Whistle copies the exact casing and punctuation of your training data.
   * **Option A — Lowercase, unpunctuated (Recommended for fast scale-up):** Matches the cleanest large public Turkish corpus (`KaanAydinli/tsc-tr-filtered-94h-clean`, 94h) directly. Great for commands, voice agents, and fast ASR.
   * **Option B — Cased & punctuated:** Better for user-facing dictation. Uses FLEURS `raw_transcription` + Common Voice `tr` (if adding TSC later, you would need to restore casing/punctuation on TSC so formats don't clash).
3. **Monolingual Turkish vs. Bilingual (`tr` + `en`)**
   * **Monolingual `tr`:** Simplest and highest accuracy for Turkish; always pass `language="tr"` at inference.
   * **Bilingual (`tr` + `en`):** If you want auto language detection between Turkish and English, mix ~10–15% English clips into `train.jsonl` so Whistle does not forget English.

---

### Phase 1: Workspace & Environment Setup (Day 1)

1. **Create a clean directory layout:**
   ```text
   whistle-tr/
   ├── scripts/
   │   ├── prepare_fleurs.py
   │   ├── prepare_tsc.py
   │   ├── check_data.py
   │   └── eval_cact.py
   ├── data/
   │   ├── fleurs/          # Phase 2 MVP (~10h)
   │   └── scaled/          # Phase 4 Scale-up (~100h+)
   ├── tokens.txt
   ├── adapters/
   └── builds/
   ```
2. **Install dependencies (Python 3.10–3.12):**
   ```bash
   # Choose ONE depending on hardware:
   pip install -U "cactus-compute[train,gpu]"    # NVIDIA CUDA
   pip install -U "cactus-compute[train,metal]"  # Apple Silicon

   # Audio, dataset download, and WER/CER evaluation tools:
   pip install soundfile huggingface_hub datasets jiwer tqdm
   ```
3. **Verify CLI access:**
   Run `cactus whistle finetune --help` and `cactus whistle build --help` to confirm your installed version matches the commands below.
   The Python API was checked locally: `cactus.transcribe(audio, language=None, ..., weights=None)` accepts these options, returns `text`, `language`, `ttft_ms`, and `decode_tps`, and reuses a loaded model. The `cactus` executable is not installed in the current environment, so CLI positional arguments and flags below remain unverified until those help commands run successfully.

---

### Phase 2: MVP Data Pipeline — FLEURS Turkish (~10h)

Start with **`google/fleurs` (`tr_tr`)** so you can test the entire training → export → evaluation loop in a couple of hours.

1. **Download `google/fleurs` (`tr_tr`):**
   * Confirmed paths: `data/tr_tr/{train,dev,test}.tsv` and `data/tr_tr/audio/{train,dev,test}.tar.gz`. Current archive sizes are approximately 199 MB (dev), 464 MB (test), and 1.47 GB (train); do not rely on the older smaller estimates.
   * Fetch via `huggingface_hub` (this avoids `datasets` script deprecation errors on newer `datasets` versions).
2. **Preprocess & normalize (`prepare_fleurs_slice0.py`):**
   * Extract audio and resample/verify as **16 kHz mono WAV** (recommended so training doesn't resample on the fly).
   * Filter out any clip `> 30.0s` or `< 0.2s`.
   * Use shared `tr_norm.py` for NFC and Turkish-aware casing in both preparation and evaluation.
   * Slice 0 excludes and reports clips with digits rather than silently mixing digit transcriptions with spoken-out numbers. Numeric spelling/expansion remains an explicit future policy decision.
   * Write `data/fleurs/{train,validation,test}.jsonl` in Cactus format:
     ```json
     {"audio": "audio/train/1234.wav", "text": "örnek türkçe cümle", "language": "tr"}
     ```
3. **Create `tokens.txt`:**
   * If **Option A (lowercase)**:
     ```text
     ğ
     ş
     ı
     ç
     ö
     ü
     â
     î
     û
     ```
   * If **Option B (cased)**: also add `Ğ`, `Ş`, `İ`, `Ç`, `Ö`, `Ü`, `Â`, `Î`, `Û`.
   * *(Optional)* Extract the top 50–100 highest-frequency Turkish function words/suffixes from `train.jsonl` (only words appearing ≥ 30 times) and include them in `tokens.txt`—leaving `<|tr|>` out.
4. **Sanity-check dataset (`check_data.py`):**
   * Verify 100% of audio paths resolve relative to the JSONL directory.
   * Verify zero empty transcripts, zero NFD decomposed characters, and check total hours per split.
   * Run `check_fertility.py --spm-model <tokenizer.model>` using the tokenizer from the exact Whistle base model being trained. The script does not assume the `needle3` tokenizer; it reports byte fallback, `<unk>` pieces, and `tokens.txt` entries absent from the transcripts.

---

### Phase 3: MVP Baseline Training & Evaluation

Because `<|tr|>` and Turkish characters (`ğ`, `ş`, `ı`, `İ`) start from scratch, run a short **learning-rate sweep** on FLEURS (matching the methodology Cactus used for Portuguese):

1. **Run baseline sweeps (5 epochs each, batch size 16, LoRA rank 16 / alpha 32):**
   ```bash
   # Sweep A: lr = 1e-3
   cactus whistle finetune data/fleurs/train.jsonl data/fleurs/validation.jsonl data/fleurs/test.jsonl \
     --language tr --tokens tokens.txt --epochs 5 --lr 1e-3 --batch-size 16 \
     --lora-rank 16 --lora-alpha 32 --out adapters/mvp_1e3.safetensors

   # Sweep B: lr = 3e-3
   cactus whistle finetune data/fleurs/train.jsonl data/fleurs/validation.jsonl data/fleurs/test.jsonl \
     --language tr --tokens tokens.txt --epochs 5 --lr 3e-3 --batch-size 16 \
     --lora-rank 16 --lora-alpha 32 --out adapters/mvp_3e3.safetensors

   # Sweep C: lr = 1e-2 (the rate that worked best for Cactus's 10h Portuguese run)
   cactus whistle finetune data/fleurs/train.jsonl data/fleurs/validation.jsonl data/fleurs/test.jsonl \
     --language tr --tokens tokens.txt --epochs 5 --lr 1e-2 --batch-size 16 \
     --lora-rank 16 --lora-alpha 32 --out adapters/mvp_1e2.safetensors
   ```
   * Check the terminal logs at startup: verify `tokens.txt` entries are reported as appearing in transcripts without unexpected fallback warnings.
   * Pick the run with the lowest **validation loss** (if val loss is still falling at epoch 5, try 8–10 epochs).
   * For the 20-clip Slice 0 memorization test, train up to 50 epochs before treating a failure as evidence of a pipeline bug; short runs can simply be under-trained.

2. **Build `.cact` and benchmark properly (`eval_cact.py`):**
   Do **not** judge solely by the fast greedy WER printed at the end of `finetune`. Build the actual quantized archive and run `cactus.transcribe` over `data/fleurs/test.jsonl`:
   ```bash
   cactus whistle build --lora adapters/mvp_best.safetensors --out builds/whistle-tr-mvp.cact
   ```
   Measure with `eval_cact.py`:
   * **WER and CER** (with `language="tr"`). Character Error Rate is critical for Turkish because a single wrong suffix letter marks an entire long word as a WER error.
   * **Auto language-ID accuracy** (run without `language="tr"` on 100 test clips to verify `<|tr|>` fires reliably).
   * **Qualitative error inspection:** Print the worst 20 predictions to check for systematic issues (e.g., `ı`/`i` confusion, missing `ğ`, truncation near 320 tokens).
   * On the same Slice 0 clips, pass the greedy WER printed by `finetune` as `--finetune-wer <percent>` and use `--memorization-check`; the built model passes only below 5% WER. This side-by-side delta helps isolate training issues from export/quantization/tokenizer regressions.
   * `eval_cact.py --language auto` omits the language argument for LID. It excludes the first clip from mean TTFT, filters empty references from corpus scores, counts decomposed Turkish combining marks before normalization, and only prints raw-reference scores when a `raw_reference` is present in the eval manifest.

3. **Phase 3 Exit Gate (Go/No-Go to Phase 4):**
   * Pipeline runs end-to-end cleanly.
   * Turkish characters render properly.
   * FLEURS test WER is in the ~25–35% range (confirming learning is working as expected for 10h).

---

### Phase 4: Scale-Up Training (~100–200+ Hours)

Once the MVP pipeline is verified, scale up data to push WER down significantly:

1. **Ingest `KaanAydinli/tsc-tr-filtered-94h-clean` (94h, 72,245 utterances):**
   * Derived from the ISSAI Turkish Speech Corpus (218h), filtered to remove music/heavy background noise, already 16 kHz mono WAV, and—crucially—has ~8,400 corrupted transcripts repaired where upstream processing broke `İ` (`i stanbul` → `istanbul`) and detached apostrophe suffixes (`adana dan` → `adanadan`).
   * *Note:* Since it is lowercase and unpunctuated, match FLEURS to lowercase/unpunctuated as well (Option A) so the combined dataset is 100% consistent.
2. **Optional additional data:**
   * **Mozilla Common Voice (`tr`)**: Adds diverse microphone conditions and speaker accents.
   * **Your target domain clips**: Even 2–5 hours of your real target environment (e.g., noisy room, phone mic, domain commands) mixed in will dramatically improve real-world performance.
   * **Strict data hygiene:** Keep `google/fleurs` `validation.jsonl` and `test.jsonl` completely out of `train.jsonl` so you have an apples-to-apples benchmark against Phase 3.
3. **Train scaled LoRA runs:**
   * Compare `--lora-rank 16 --lora-alpha 32` vs. `--lora-rank 32 --lora-alpha 64`.
   * Because 100h has ~10× more steps per epoch, test `--lr 1e-3` and `--lr 3e-3` for `--epochs 3` to `5` (and `--batch-size 32` if VRAM permits).
4. **Build & benchmark `builds/whistle-tr-v1.cact`:**
   * Re-score on FLEURS `test.jsonl` + a held-out TSC/domain test set.
   * Test `keywords=[...]` biasing on Turkish proper nouns and commands.

---

### Phase 5: Deployment Optimization & Edge Testing

1. **Latency & size tuning:**
   * Default 8-layer export is ~29 MB. If targeting very tight RAM/CPU budgets, test `cactus whistle build --layers 6` (or `4`) and compare WER vs. `ttft_ms` / `decode_tps`.
2. **Native packaging:**
   * Build for your target device with `--platform <target>` (e.g., `android-arm64`, `ios-arm64`, `linux-arm64`, `macos-arm64`).
3. **Live mic / VAD testing:**
   * Run `cactus whistle playground` with your `.cact` weights and test in noisy rooms; add Silero VAD in front if using an always-on stream.

---

### Phase 6: Contingency Plan (If Phase 4 WER Plateaus)

Because `cactus whistle finetune` freezes Whistle’s 8,192-piece European BPE vocabulary, Turkish agglutinative words still split into smaller European subwords. If Phase 4 does not hit your target accuracy for unconstrained Turkish dictation:

* **Switch to full fine-tuning + a custom Turkish tokenizer** (the approach used by `MaorB/whistle-he`):
  1. Train a 4,096 or 8,192 SentencePiece BPE tokenizer directly on Turkish transcripts.
  2. Train Whistle’s full encoder/decoder weights with quantization-aware training (QAT) on GPU using TSC + Common Voice + FLEURS (~150–250h).
  3. Export to `.cact` via `cactus/model/export.py`.

---

### Next Step
If you'd like to start executing right away, tell me:
1. **What machine/GPU** you plan to train on (Mac Apple Silicon, local NVIDIA GPU + VRAM, or cloud GPU), and
2. **Option A (lowercase/no punctuation)** vs. **Option B (cased/punctuated)**.

I can then write the ready-to-run Python scripts for **Phase 2 & 3** (`prepare_fleurs.py`, `tokens.txt`, `eval_cact.py`, and the exact launch commands) tailored to your setup.