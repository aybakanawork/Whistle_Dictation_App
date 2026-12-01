"""Evaluate a built .cact model (or base whistle) on a JSONL manifest."""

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


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--jsonl", type=Path, required=True)
    parser.add_argument("--weights", type=str, default=None,
                        help="Path to .cact file. Omit to test zero-shot base Whistle.")
    parser.add_argument("--language", type=str, default="tr",
                        help="Language code passed to cactus.transcribe, or 'auto' for LID.")
    parser.add_argument("--mode", default="lower", choices=["lower", "cased"])
    parser.add_argument("--worst-k", type=int, default=20)
    parser.add_argument("--finetune-wer", type=float, default=None,
                        help="Greedy WER percent printed by finetune on this same manifest.")
    parser.add_argument("--memorization-check", action="store_true",
                        help="Treat this manifest as the Slice 0 training slice; pass means built-model WER < 5%.")
    args = parser.parse_args()

    base_dir = args.jsonl.resolve().parent
    rows = [json.loads(line) for line in args.jsonl.read_text(encoding="utf-8").splitlines() if line.strip()]
    lang_arg = None if args.language == "auto" else args.language

    norm_refs, norm_hyps = [], []
    raw_reference_pairs = []
    raw_hyps = []
    ttfts, tpss, detected_langs = [], [], []
    per_clip = []
    empty_reference_count = 0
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
        for name, mark in DECOMPOSED_MARKS.items():
            decomposed_counts[name] += hyp_raw.count(mark)

        hyp_norm = normalize_text(hyp_raw, mode=args.mode)
        ref_norm = normalize_text(ref_raw, mode=args.mode)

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

    norm_w = wer(norm_refs, norm_hyps) * 100.0
    norm_c = cer(norm_refs, norm_hyps) * 100.0
    if raw_reference_pairs:
        raw_refs, raw_hyps = zip(*raw_reference_pairs)
        raw_w = wer(list(raw_refs), list(raw_hyps)) * 100.0
        raw_c = cer(list(raw_refs), list(raw_hyps)) * 100.0

    print("=== Evaluation Summary ===")
    print(f"Weights        : {args.weights or '<base whistle.cact>'}")
    print(f"Language arg   : {args.language}")
    print(f"Clips          : {len(rows)}")
    print(f"Scored clips   : {len(norm_refs)} (skipped empty references: {empty_reference_count})")
    print(f"Normalized WER : {norm_w:.2f}%   (CER: {norm_c:.2f}%)  [mode={args.mode}]")
    if raw_reference_pairs:
        print(f"Raw-reference WER: {raw_w:.2f}%   (CER: {raw_c:.2f}%)")
    if args.finetune_wer is not None:
        delta = norm_w - args.finetune_wer
        print(f"Finetune greedy WER: {args.finetune_wer:.2f}%")
        print(f"Built minus greedy : {delta:+.2f} percentage points")
    if args.memorization_check:
        result = "PASS" if norm_w < 5.0 else "FAIL"
        print(f"Slice 0 memorization gate (<5% built-model WER): {result}")
    if ttfts:
        print(f"Mean TTFT (excluding first clip): {sum(ttfts)/len(ttfts):.1f} ms")
    if tpss:
        print(f"Mean Decode    : {sum(tpss)/len(tpss):.1f} tok/s")
    if detected_langs:
        tr_hits = sum(1 for language in detected_langs if str(language).strip().lower() in {"tr", "<|tr|>"})
        print(f"Detected 'tr'  : {tr_hits}/{len(detected_langs)} ({100*tr_hits/len(detected_langs):.1f}%)")

    # Check Turkish character survival in model outputs
    all_hyp_text = " ".join(raw_hyps)
    chars_to_check = TR_SPECIAL_LOWER + (TR_SPECIAL_UPPER if args.mode == "cased" else ())
    counts = {ch: all_hyp_text.count(ch) for ch in chars_to_check}
    print(f"TR char counts in raw hypotheses: {counts}")
    print(f"Decomposed marks in raw hypotheses: {decomposed_counts}")

    print(f"\n=== Top {min(args.worst_k, len(per_clip))} Worst Clips (by normalized WER) ===")
    for w, c, audio, ref, hyp, lid in sorted(per_clip, key=lambda x: (x[0], x[1]), reverse=True)[: args.worst_k]:
        print(f"[{audio}] WER={w*100:.1f}% CER={c*100:.1f}% lid={lid}")
        print(f"  REF: {ref}")
        print(f"  HYP: {hyp}")


if __name__ == "__main__":
    main()