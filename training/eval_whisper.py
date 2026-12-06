"""Evaluate a small reference ASR model (faster-whisper) with the same normalizer.

Used as the "cheap reference baseline" for Slice 1, so Turkish WER/CER can be
compared between Whistle and a model of a similar footprint. Reuses the metric
helpers from `eval_cact.py`.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from eval_cact import text_metrics, write_report  # noqa: E402
from tr_norm import normalize_text  # noqa: E402

REPLACEMENT_CHAR = "\ufffd"


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--jsonl", type=Path, required=True)
    parser.add_argument("--model", default="base",
                        help="faster-whisper model size or path (e.g. tiny, base, small).")
    parser.add_argument("--language", default="tr", help="Language code, or 'auto' to auto-detect.")
    parser.add_argument("--mode", default="lower", choices=["lower", "cased"])
    parser.add_argument("--limit", type=int, default=None)
    parser.add_argument("--save-report", type=Path, default=None)
    args = parser.parse_args()

    from faster_whisper import WhisperModel

    base_dir = args.jsonl.resolve().parent
    rows = [json.loads(line) for line in args.jsonl.read_text(encoding="utf-8").splitlines() if line.strip()]
    if args.limit is not None:
        rows = rows[: args.limit]

    model = WhisperModel(args.model, device="cpu", compute_type="int8")
    lang_arg = None if args.language == "auto" else args.language

    lines: list[str] = []

    def say(msg: str = "") -> None:
        print(msg, flush=True)
        lines.append(msg)

    norm_refs, norm_hyps, per_clip, raw_hyps = [], [], [], []
    replacement_chars = 0
    detect_hits = 0
    empty_reference_count = 0

    for row in rows:
        wav_path = str(base_dir / row["audio"])
        segments, info = model.transcribe(wav_path, language=lang_arg, beam_size=1)
        hyp_raw = "".join(segment.text for segment in segments).strip()
        raw_hyps.append(hyp_raw)
        replacement_chars += hyp_raw.count(REPLACEMENT_CHAR)
        detect_hits += int(str(info.language).lower() == "tr")

        ref_raw = row["text"].strip()
        language = row.get("language") or "tr"
        hyp_norm = normalize_text(hyp_raw, mode=args.mode, language=language)
        ref_norm = normalize_text(ref_raw, mode=args.mode, language=language)
        if ref_norm:
            norm_refs.append(ref_norm)
            norm_hyps.append(hyp_norm)
            per_clip.append((ref_norm, hyp_norm, row["audio"], ref_raw, hyp_raw))
        else:
            empty_reference_count += 1

    if not norm_refs:
        raise ValueError("No clips have non-empty normalized references; cannot compute corpus WER/CER.")

    metrics = text_metrics(norm_refs, norm_hyps)
    summary = {
        "model": f"faster-whisper {args.model} (int8, cpu)",
        "language": args.language,
        "mode": args.mode,
        "clips": len(rows),
        "scored_clips": len(norm_refs),
        "empty_references": empty_reference_count,
        "normalized_wer_pct": round(metrics["wer_pct"], 2),
        "normalized_cer_pct": round(metrics["cer_pct"], 2),
        "length_ratio": round(metrics["length_ratio"], 3),
        "premature_cutoffs": metrics["premature_cutoffs"],
        "replacement_chars": replacement_chars,
        "tr_detection_pct": round(100 * detect_hits / len(rows), 1) if rows else 0.0,
    }

    say("=== Reference Model Evaluation ===")
    say(f"Model          : {summary['model']}")
    say(f"Language       : {args.language}")
    say(f"Clips          : {len(rows)}")
    say(f"Scored clips   : {len(norm_refs)} (skipped empty references: {empty_reference_count})")
    say(f"Normalized WER : {metrics['wer_pct']:.2f}%   (CER: {metrics['cer_pct']:.2f}%)  [mode={args.mode}]")
    say(f"Detected 'tr'  : {summary['tr_detection_pct']}%")
    say(f"Length ratio   : {metrics['length_ratio']:.3f} "
        f"(hyp {metrics['hyp_chars']} / ref {metrics['ref_chars']} chars)")
    say(f"Premature cuts : {metrics['premature_cutoffs']} clips")
    say(f"Replacement ch : {replacement_chars} U+FFFD in raw hypotheses")

    from jiwer import cer

    scored = sorted(per_clip, key=lambda x: (cer(x[0], x[1]), len(x[0])), reverse=True)[:20]
    summary["worst"] = [
        {"audio": audio, "cer_pct": round(cer(ref, hyp) * 100, 1), "ref": ref_raw, "hyp": hyp_raw}
        for ref, hyp, audio, ref_raw, hyp_raw in scored
    ]
    say("\n=== Top 20 Worst Clips (by normalized CER) ===")
    for ref, hyp, audio, ref_raw, hyp_raw in scored:
        say(f"[{audio}] CER={cer(ref, hyp)*100:.1f}%")
        say(f"  REF: {ref_raw}")
        say(f"  HYP: {hyp_raw}")

    if args.save_report is not None:
        write_report(args.save_report, lines, summary)


if __name__ == "__main__":
    main()
