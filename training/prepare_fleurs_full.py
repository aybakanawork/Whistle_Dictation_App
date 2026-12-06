"""Prepare the full Turkish FLEURS splits for Slice 1 training and evaluation.

Downloads `google/fleurs` `tr_tr` metadata + audio archives via huggingface_hub
(cached between runs), converts every clip to 16 kHz mono PCM16 WAV, applies the
shared `tr_norm` normalizer, filters unusable clips, and prints dataset integrity
checks before writing `data/fleurs/{train,validation,test}.jsonl`.

Usage:
    python prepare_fleurs_full.py
    python prepare_fleurs_full.py --spm-model <tokenizer.model>
"""

from __future__ import annotations

import argparse
import io
import json
import sys
import tarfile
from math import gcd
from pathlib import Path

import numpy as np
import soundfile as sf
from huggingface_hub import hf_hub_download
from scipy.signal import resample_poly

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tr_norm import normalize_text  # noqa: E402

TARGET_SR = 16000
WHISTLE_MAX_TOKENS = 320
REPO = "google/fleurs"
# FLEURS split name -> (TSV/archive name, output split name)
SPLITS = (("train", "train"), ("dev", "validation"), ("test", "test"))


def to_mono_16k(wav_bytes: bytes) -> tuple[np.ndarray, float]:
    audio, sr = sf.read(io.BytesIO(wav_bytes), dtype="float32")
    if audio.ndim > 1:
        audio = audio.mean(axis=1)
    if sr != TARGET_SR:
        g = gcd(sr, TARGET_SR)
        audio = resample_poly(audio, TARGET_SR // g, sr // g).astype(np.float32)
    duration = len(audio) / float(TARGET_SR)
    return np.clip(audio, -1.0, 1.0), duration


def read_tsv(path: str) -> dict[str, dict[str, str]]:
    """FLEURS TSV columns: id, file_name, raw_transcription, transcription, samples, gender."""
    records: dict[str, dict[str, str]] = {}
    with open(path, "r", encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 4:
                continue
            records[parts[1]] = {"id": parts[0], "raw": parts[2], "fleurs_norm": parts[3]}
    return records


def default_spm_model() -> Path | None:
    try:
        from cactus.model import tokenizer as cactus_tokenizer

        path = Path(cactus_tokenizer.TOKENIZER_PREFIX + ".model")
        return path if path.is_file() else None
    except Exception:
        return None


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--out-dir", type=Path, default=Path("data/fleurs"))
    parser.add_argument("--mode", default="lower", choices=["lower", "cased"])
    parser.add_argument("--splits", default="train,dev,test",
                        help="Comma-separated subset of train,dev,test to prepare.")
    parser.add_argument("--min-dur", type=float, default=0.2)
    parser.add_argument("--max-dur", type=float, default=30.0)
    parser.add_argument("--spm-model", type=Path, default=None,
                        help="Whistle SentencePiece model for the 320-token check "
                             "(defaults to cactus.model.tokenizer.TOKENIZER_PREFIX + '.model').")
    args = parser.parse_args()

    sp = None
    spm_path = args.spm_model or default_spm_model()
    if spm_path and Path(spm_path).is_file():
        import sentencepiece as spm

        sp = spm.SentencePieceProcessor(model_file=str(spm_path))
        print(f"Tokenizer      : {spm_path} ({sp.get_piece_size()} pieces)")
    else:
        print("Tokenizer      : not found; skipping the 320-token check")

    args.out_dir.mkdir(parents=True, exist_ok=True)
    stats: dict[str, dict] = {}
    fname_sets: dict[str, set[str]] = {}
    text_sets: dict[str, set[str]] = {}

    wanted = {name.strip() for name in args.splits.split(",") if name.strip()}
    for split, out_split in SPLITS:
        if split not in wanted:
            continue
        print(f"\n[{out_split}] fetching {REPO} data/tr_tr/{split} ...")
        tsv_path = hf_hub_download(REPO, f"data/tr_tr/{split}.tsv", repo_type="dataset")
        tar_path = hf_hub_download(REPO, f"data/tr_tr/audio/{split}.tar.gz", repo_type="dataset")
        records = read_tsv(tsv_path)

        audio_dir = args.out_dir / "audio" / out_split
        audio_dir.mkdir(parents=True, exist_ok=True)

        rows: list[dict] = []
        skipped_missing = skipped_duration = skipped_empty = 0
        digit_clips = 0
        over_limit = 0
        missing_meta = 0

        with tarfile.open(tar_path, "r:gz") as tar:
            for member in tar:
                if not member.isfile() or not member.name.endswith(".wav"):
                    continue
                fname = Path(member.name).name
                meta = records.get(fname)
                if meta is None:
                    missing_meta += 1
                    continue

                raw_bytes = tar.extractfile(member).read()
                audio, dur = to_mono_16k(raw_bytes)
                if dur < args.min_dur or dur > args.max_dur:
                    skipped_duration += 1
                    continue

                text = normalize_text(meta["raw"], mode=args.mode)
                if not text:
                    skipped_empty += 1
                    continue

                sf.write(audio_dir / fname, audio, TARGET_SR, subtype="PCM_16")

                if any(ch.isdigit() for ch in text):
                    digit_clips += 1
                n_tokens = len(sp.encode(text, out_type=str)) if sp is not None else 0
                if sp is not None and n_tokens > WHISTLE_MAX_TOKENS:
                    over_limit += 1

                rows.append({
                    "audio": Path("audio", out_split, fname).as_posix(),
                    "text": text,
                    "language": "tr",
                    "duration_s": round(dur, 2),
                    "raw_reference": meta["raw"],
                    "n_base_tokens": n_tokens,
                })

        skipped_missing = max(0, len(records) - len(rows) - skipped_duration - skipped_empty)
        rows.sort(key=lambda r: r["audio"])
        jsonl_path = args.out_dir / f"{out_split}.jsonl"
        with open(jsonl_path, "w", encoding="utf-8") as f:
            for row in rows:
                f.write(json.dumps(row, ensure_ascii=False) + "\n")

        hours = sum(r["duration_s"] for r in rows) / 3600.0
        fname_sets[out_split] = {Path(r["audio"]).name for r in rows}
        text_sets[out_split] = {r["text"] for r in rows}
        stats[out_split] = {
            "clips": len(rows),
            "hours": round(hours, 3),
            "mean_duration_s": round(sum(r["duration_s"] for r in rows) / max(len(rows), 1), 2),
            "skipped_duration": skipped_duration,
            "skipped_empty_text": skipped_empty,
            "skipped_missing_metadata": skipped_missing,
            "tsv_rows": len(records),
            "digit_clips": digit_clips,
            "over_320_base_tokens": over_limit,
            "max_base_tokens": max((r["n_base_tokens"] for r in rows), default=0),
        }
        print(f"[{out_split}] {len(rows)} clips | {hours:.2f} h | mean {stats[out_split]['mean_duration_s']}s")
        print(f"[{out_split}] skipped: {skipped_duration} duration, {skipped_empty} empty text, "
              f"{skipped_missing} missing metadata")
        print(f"[{out_split}] digits: {digit_clips} clips | >320 base tokens: {over_limit} "
              f"(max {stats[out_split]['max_base_tokens']})")
        print(f"[{out_split}] wrote {jsonl_path}")

    print("\n=== Dataset Integrity ===")
    for out_split, s in stats.items():
        print(f"{out_split:<11} clips={s['clips']:<6} hours={s['hours']:<7} "
              f"digits={s['digit_clips']:<5} >320tok={s['over_320_base_tokens']}")
    print(f"Total       clips={sum(s['clips'] for s in stats.values())} "
          f"hours={sum(s['hours'] for s in stats.values()):.2f}")

    names = list(fname_sets)
    leaked = False
    for i, a in enumerate(names):
        for b in names[i + 1:]:
            name_overlap = fname_sets[a] & fname_sets[b]
            text_overlap = text_sets[a] & text_sets[b]
            print(f"Overlap {a}/{b}: file_name={len(name_overlap)} "
                  f"normalized_text={len(text_overlap)}")
            leaked = leaked or bool(name_overlap)
    print(f"File-name leakage across splits: {'FOUND' if leaked else 'none'}")

    stats_path = args.out_dir / "stats.json"
    previous = {}
    if stats_path.is_file():
        previous = json.loads(stats_path.read_text(encoding="utf-8"))
    previous.update(stats)
    stats_path.write_text(json.dumps(previous, indent=2), encoding="utf-8")
    print(f"Stats written to {stats_path}")


if __name__ == "__main__":
    main()
