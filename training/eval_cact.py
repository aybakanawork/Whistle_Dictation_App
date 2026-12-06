"""Evaluate a built .cact model (or base whistle) on a JSONL manifest.

Slice 1 additions: `--limit`, Unicode replacement-character accounting, a
hypothesis/reference length ratio with premature-cutoff detection, and
`--save-report` which writes a clean JSON + human-readable report pair.
"""

from __future__ import annotations

import argparse
import json
import sys
from pathlib import Path

import cactus
from jiwer import cer, wer

sys.path.insert(0, str(Path(__file__).resolve().parent))
from tr_norm import normalize_text  # noqa: E402

TR_SPECIAL_LOWER = ("ğ", "ş", "ı", "ç", "ö", "ü")
TR_SPECIAL_UPPER = ("Ğ", "Ş", "İ", "Ç", "Ö", "Ü")
DECOMPOSED_MARKS = {
    "U+0307": "\u0307",
    "U+0327": "\u0327",
    "U+0306": "\u0306",
}
REPLACEMENT_CHAR = "\ufffd"
PREMATURE_MIN_REF_CHARS = 30
PREMATURE_RATIO = 0.5


def text_metrics(norm_refs: list[str], norm_hyps: list[str]) -> dict:
    """Corpus WER/CER plus length-ratio and premature-cutoff diagnostics."""
    ref_chars = sum(len(r) for r in norm_refs)
    hyp_chars = sum(len(h) for h in norm_hyps)
    premature = sum(
        1
        for ref, hyp in zip(norm_refs, norm_hyps)
        if len(ref) >= PREMATURE_MIN_REF_CHARS and len(hyp) < PREMATURE_RATIO * len(ref)
    )
    return {
        "clips": len(norm_refs),
        "wer_pct": wer(norm_refs, norm_hyps) * 100.0,
        "cer_pct": cer(norm_refs, norm_hyps) * 100.0,
        "ref_chars": ref_chars,
        "hyp_chars": hyp_chars,
        "length_ratio": (hyp_chars / ref_chars) if ref_chars else 0.0,
        "premature_cutoffs": premature,
    }


def write_report(path: Path, lines: list[str], summary: dict) -> None:
    """Write `<stem>.txt` (the printed lines) and `<stem>.json` (the metrics)."""
    path.parent.mkdir(parents=True, exist_ok=True)
    txt_path = path if path.suffix == ".txt" else path.with_suffix(".txt")
    json_path = txt_path.with_suffix(".json")
    txt_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
    json_path.write_text(json.dumps(summary, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
    print(f"\nReport written to {txt_path} and {json_path}")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--jsonl", type=Path, required=True)
    parser.add_argument("--weights", type=str, default=None,
                        help="Path to .cact file. Omit to test zero-shot base Whistle.")
    parser.add_argument("--language", type=str, default="tr",
                        help="Language code passed to cactus.transcribe, or 'auto' for LID.")
    parser.add_argument("--mode", default="lower", choices=["lower", "cased"])
    parser.add_argument("--limit", type=int, default=None, help="Evaluate only the first N clips.")
    parser.add_argument("--worst-k", type=int, default=20)
    parser.add_argument("--finetune-wer", type=float, default=None,
                        help="Greedy WER percent printed by finetune on this same manifest.")
    parser.add_argument("--memorization-check", action="store_true",
                        help="Treat this manifest as the Slice 0 training slice; pass means built-model WER < 5%%.")
    parser.add_argument("--save-report", type=Path, default=None,
                        help="Write `<path>.txt` + `<path>.json` reports (e.g. reports/slice1_eval_tr).")
    args = parser.parse_args()

    base_dir = args.jsonl.resolve().parent
    rows = [json.loads(line) for line in args.jsonl.read_text(encoding="utf-8").splitlines() if line.strip()]
    if args.limit is not None:
        rows = rows[: args.limit]
    lang_arg = None if args.language == "auto" else args.language

    lines: list[str] = []

    def say(msg: str = "") -> None:
        print(msg, flush=True)
        lines.append(msg)

    norm_refs, norm_hyps = [], []
    raw_reference_pairs = []
    raw_hyps = []
    ttfts, tpss, detected_langs = [], [], []
    per_clip = []
    empty_reference_count = 0
    replacement_chars = 0
    decomposed_counts = {name: 0 for name in DECOMPOSED_MARKS}

    for clip_index, row in enumerate(rows):
        wav_path = str(base_dir / row["audio"])
        kwargs = {}
        if lang_arg is not None:
            kwargs["language"] = lang_arg
        if args.weights is not None:
            kwargs["weights"] = args.weights

        res = cactus.transcribe(wav_path, **kwargs)
        hyp_raw = (res.get("text") or "").strip()
        raw_hyps.append(hyp_raw)
        ref_raw = row["text"].strip()
        raw_reference = row.get("raw_reference")
        normalization_language = row.get("language") or (lang_arg if lang_arg is not None else "tr")
        for name, mark in DECOMPOSED_MARKS.items():
            decomposed_counts[name] += hyp_raw.count(mark)
        replacement_chars += hyp_raw.count(REPLACEMENT_CHAR)

        hyp_norm = normalize_text(hyp_raw, mode=args.mode, language=normalization_language)
        ref_norm = normalize_text(ref_raw, mode=args.mode, language=normalization_language)

        if ref_norm:
            norm_refs.append(ref_norm)
            norm_hyps.append(hyp_norm)
            clip_wer = wer(ref_norm, hyp_norm)
            clip_cer = cer(ref_norm, hyp_norm)
            per_clip.append((clip_wer, clip_cer, row["audio"], ref_raw, hyp_raw, res.get("language")))
        else:
            empty_reference_count += 1
        if isinstance(raw_reference, str) and raw_reference.strip():
            raw_reference_pairs.append((raw_reference.strip(), hyp_raw))

        if clip_index > 0 and res.get("ttft_ms") is not None:
            ttfts.append(float(res["ttft_ms"]))
        if res.get("decode_tps") is not None:
            tpss.append(float(res["decode_tps"]))
        if res.get("language") is not None:
            detected_langs.append(res["language"])

    if not norm_refs:
        raise ValueError("No clips have non-empty normalized references; cannot compute corpus WER/CER.")

    metrics = text_metrics(norm_refs, norm_hyps)
    summary: dict = {
        "weights": args.weights or "<base whistle.cact>",
        "language": args.language,
        "mode": args.mode,
        "clips": len(rows),
        "scored_clips": len(norm_refs),
        "empty_references": empty_reference_count,
        "normalized_wer_pct": round(metrics["wer_pct"], 2),
        "normalized_cer_pct": round(metrics["cer_pct"], 2),
        "ref_chars": metrics["ref_chars"],
        "hyp_chars": metrics["hyp_chars"],
        "length_ratio": round(metrics["length_ratio"], 3),
        "premature_cutoffs": metrics["premature_cutoffs"],
        "replacement_chars": replacement_chars,
    }

    say("=== Evaluation Summary ===")
    say(f"Weights        : {summary['weights']}")
    say(f"Language arg   : {args.language}")
    say(f"Clips          : {len(rows)}")
    say(f"Scored clips   : {len(norm_refs)} (skipped empty references: {empty_reference_count})")
    say(f"Normalized WER : {metrics['wer_pct']:.2f}%   (CER: {metrics['cer_pct']:.2f}%)  [mode={args.mode}]")

    if raw_reference_pairs:
        raw_refs, raw_raw_hyps = zip(*raw_reference_pairs)
        raw_w = wer(list(raw_refs), list(raw_raw_hyps)) * 100.0
        raw_c = cer(list(raw_refs), list(raw_raw_hyps)) * 100.0
        summary["raw_reference_wer_pct"] = round(raw_w, 2)
        summary["raw_reference_cer_pct"] = round(raw_c, 2)
        say(f"Raw-reference WER: {raw_w:.2f}%   (CER: {raw_c:.2f}%)")

    if args.finetune_wer is not None:
        delta = metrics["wer_pct"] - args.finetune_wer
        summary["finetune_greedy_wer_pct"] = round(args.finetune_wer, 2)
        summary["built_minus_greedy_pp"] = round(delta, 2)
        say(f"Finetune greedy WER: {args.finetune_wer:.2f}%")
        say(f"Built minus greedy : {delta:+.2f} percentage points")
    if args.memorization_check:
        result = "PASS" if metrics["wer_pct"] < 5.0 else "FAIL"
        summary["memorization_gate"] = result
        say(f"Slice 0 memorization gate (<5% built-model WER): {result}")

    if ttfts:
        summary["mean_ttft_ms"] = round(sum(ttfts) / len(ttfts), 1)
        say(f"Mean TTFT (excluding first clip): {summary['mean_ttft_ms']} ms")
    if tpss:
        summary["mean_decode_tps"] = round(sum(tpss) / len(tpss), 1)
        say(f"Mean Decode    : {summary['mean_decode_tps']} tok/s")
    if detected_langs:
        tr_hits = sum(1 for language in detected_langs if str(language).strip().lower() in {"tr", "<|tr|>"})
        summary["tr_detection_pct"] = round(100 * tr_hits / len(detected_langs), 1)
        say(f"Detected 'tr'  : {tr_hits}/{len(detected_langs)} ({summary['tr_detection_pct']}%)")

    say(f"Length ratio   : {metrics['length_ratio']:.3f} "
        f"(hyp {metrics['hyp_chars']} / ref {metrics['ref_chars']} chars)")
    say(f"Premature cuts : {metrics['premature_cutoffs']} clips "
        f"(hyp < {PREMATURE_RATIO:g}x ref with ref >= {PREMATURE_MIN_REF_CHARS} chars)")
    say(f"Replacement ch : {replacement_chars} U+FFFD in raw hypotheses")

    if args.weights is not None:
        weights_path = Path(args.weights)
        if weights_path.is_file():
            summary["model_size_mb"] = round(weights_path.stat().st_size / (1024 * 1024), 2)
            say(f"Model size     : {summary['model_size_mb']} MB ({weights_path})")

    # Check Turkish character survival in model outputs
    all_hyp_text = " ".join(raw_hyps)
    chars_to_check = TR_SPECIAL_LOWER + (TR_SPECIAL_UPPER if args.mode == "cased" else ())
    counts = {ch: all_hyp_text.count(ch) for ch in chars_to_check}
    summary["tr_char_counts"] = counts
    summary["decomposed_marks"] = decomposed_counts
    say(f"TR char counts in raw hypotheses: {counts}")
    say(f"Decomposed marks in raw hypotheses: {decomposed_counts}")

    worst = sorted(per_clip, key=lambda x: (x[0], x[1]), reverse=True)[: args.worst_k]
    summary["worst"] = [
        {"audio": audio, "wer_pct": round(w * 100, 1), "cer_pct": round(c * 100, 1),
         "lid": lid, "ref": ref, "hyp": hyp}
        for w, c, audio, ref, hyp, lid in worst
    ]
    say(f"\n=== Top {len(worst)} Worst Clips (by normalized WER) ===")
    for w, c, audio, ref, hyp, lid in worst:
        say(f"[{audio}] WER={w*100:.1f}% CER={c*100:.1f}% lid={lid}")
        say(f"  REF: {ref}")
        say(f"  HYP: {hyp}")

    if args.save_report is not None:
        write_report(args.save_report, lines, summary)


if __name__ == "__main__":
    main()
