"""Prepare a 20-clip Turkish FLEURS slice for Slice 0 plumbing & memorization."""

from __future__ import annotations

import argparse
import io
import json
import sys
import tarfile
from pathlib import Path

import numpy as np
import soundfile as sf
from huggingface_hub import hf_hub_download
from scipy.signal import resample_poly

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tr_norm import normalize_text  # noqa: E402

TARGET_SR = 16000


def to_mono_16k(wav_bytes: bytes) -> tuple[np.ndarray, float]:
    audio, sr = sf.read(io.BytesIO(wav_bytes), dtype="float32")
    if audio.ndim > 1:
        audio = audio.mean(axis=1)
    if sr != TARGET_SR:
        from math import gcd

        g = gcd(sr, TARGET_SR)
        audio = resample_poly(audio, TARGET_SR // g, sr // g).astype(np.float32)
    duration = len(audio) / float(TARGET_SR)
    return np.clip(audio, -1.0, 1.0), duration


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--split", default="dev", choices=["dev", "train", "test"],
                        help="Using 'dev' keeps Slice 0 download tiny (~150 MB); 'train' (~850 MB) is reused in Slice 1.")
    parser.add_argument("--limit", type=int, default=20)
    parser.add_argument("--mode", default="lower", choices=["lower", "cased"])
    parser.add_argument("--out-dir", type=Path, default=Path("data/slice0"))
    args = parser.parse_args()

    args.out_dir.mkdir(parents=True, exist_ok=True)
    audio_dir = args.out_dir / "audio"
    audio_dir.mkdir(parents=True, exist_ok=True)

    print(f"[1/3] Fetching google/fleurs tr_tr ({args.split}) metadata & archive...")
    tsv_path = hf_hub_download("google/fleurs", f"data/tr_tr/{args.split}.tsv", repo_type="dataset")
    tar_path = hf_hub_download("google/fleurs", f"data/tr_tr/audio/{args.split}.tar.gz", repo_type="dataset")

    # FLEURS TSV columns: id, file_name, raw_transcription, transcription, _, num_samples, gender
    records_by_fname: dict[str, dict[str, str]] = {}
    with open(tsv_path, "r", encoding="utf-8") as f:
        for line in f:
            parts = line.rstrip("\n").split("\t")
            if len(parts) < 4:
                continue
            utt_id, file_name, raw_tr, norm_tr = parts[0], parts[1], parts[2], parts[3]
            records_by_fname[file_name] = {
                "id": utt_id,
                "raw": raw_tr,
                "fleurs_norm": norm_tr,
            }

    print(f"[2/3] Extracting up to {args.limit} valid clips (0.2s - 30.0s)...")
    written = []
    excluded_digit_clips = 0

    with tarfile.open(tar_path, "r:gz") as tar:
        for member in tar:
            if not member.isfile() or not member.name.endswith(".wav"):
                continue
            fname = Path(member.name).name
            meta = records_by_fname.get(fname)
            if meta is None:
                continue

            raw_bytes = tar.extractfile(member).read()
            audio, dur = to_mono_16k(raw_bytes)
            if dur < 0.2 or dur > 30.0:
                continue

            # Prefer raw_transcription as source so our spec controls casing/apostrophes uniformly
            text = normalize_text(meta["raw"], mode=args.mode)
            if not text:
                continue

            if any(ch.isdigit() for ch in text):
                excluded_digit_clips += 1
                continue

            out_wav_rel = Path("audio") / fname
            out_wav_abs = args.out_dir / out_wav_rel
            sf.write(out_wav_abs, audio, TARGET_SR, subtype="PCM_16")

            written.append({
                "audio": str(out_wav_rel),
                "text": text,
                "language": "tr",
                "duration_s": round(dur, 2),
                "raw_reference": meta["raw"],
            })

            if len(written) >= args.limit:
                break

    jsonl_path = args.out_dir / "slice0.jsonl"
    with open(jsonl_path, "w", encoding="utf-8") as f:
        for row in written:
            # Whistle reads audio, text, language; drop extra fields from training JSONL
            f.write(json.dumps({
                "audio": row["audio"],
                "text": row["text"],
                "language": row["language"],
            }, ensure_ascii=False) + "\n")

    total_dur = sum(r["duration_s"] for r in written)
    print(f"[3/3] Wrote {len(written)} clips ({total_dur:.1f}s total) to {jsonl_path}")
    print(f"      Mode={args.mode} | Excluded clips containing digits={excluded_digit_clips}")
    for i, r in enumerate(written[:3]):
        print(f"      Sample {i+1} ({r['duration_s']}s): {r['text']}")


if __name__ == "__main__":
    main()