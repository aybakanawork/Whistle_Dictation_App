"""Check Whistle base SentencePiece fertility and UTF-8 byte fallbacks on Turkish text."""

from __future__ import annotations

import argparse
import json
import re
from collections import Counter
from pathlib import Path

import sentencepiece as spm

BYTE_TOKEN_RE = re.compile(r"^<0x([0-9A-Fa-f]{2})>$")


def load_tokens_txt(path: Path) -> list[str]:
    return [line.strip() for line in path.read_text(encoding="utf-8").splitlines() if line.strip()]


def fallback_chars_from_pieces(pieces: list[str]) -> Counter[str]:
    fallback_chars: Counter[str] = Counter()
    byte_run = bytearray()

    def flush() -> None:
        if byte_run:
            fallback_chars.update(bytes(byte_run).decode("utf-8", "ignore"))
            byte_run.clear()

    for piece in pieces:
        match = BYTE_TOKEN_RE.fullmatch(piece)
        if match:
            byte_run.append(int(match.group(1), 16))
        else:
            flush()
    flush()
    return fallback_chars


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--jsonl", type=Path, default=Path("data/slice0/slice0.jsonl"))
    parser.add_argument("--tokens", type=Path, default=Path("tokens.txt"))
    parser.add_argument("--spm-model", type=Path, required=True,
                        help="Path to the SentencePiece model used by the Whistle model being trained.")
    args = parser.parse_args()

    sp = spm.SentencePieceProcessor(model_file=str(args.spm_model))

    rows = [json.loads(line) for line in args.jsonl.read_text(encoding="utf-8").splitlines() if line.strip()]
    added_tokens = set(load_tokens_txt(args.tokens))
    transcript_chars = set("".join(row["text"] for row in rows))

    total_words = 0
    total_chars = 0
    total_base_tokens = 0
    total_byte_tokens = 0
    total_unk_tokens = 0
    max_tokens = 0
    fallback_chars: Counter[str] = Counter()
    word_pieces_count: list[tuple[str, int, list[str]]] = []
    unk_piece = sp.id_to_piece(sp.unk_id()) if sp.unk_id() >= 0 else None

    for row in rows:
        text = row["text"]
        words = text.split()
        pieces = sp.encode(text, out_type=str)

        total_words += len(words)
        total_chars += len(text.replace(" ", ""))
        total_base_tokens += len(pieces)
        max_tokens = max(max_tokens, len(pieces))

        for piece in pieces:
            if BYTE_TOKEN_RE.fullmatch(piece):
                total_byte_tokens += 1
            if piece == unk_piece:
                total_unk_tokens += 1
        fallback_chars.update(fallback_chars_from_pieces(pieces))

        for w in words:
            wp = sp.encode(w, out_type=str)
            word_pieces_count.append((w, len(wp), wp))

    # Added character tokens replace their UTF-8 byte sequence with one token.
    covered_bytes_saved = sum(
        (len(ch.encode("utf-8")) - 1) * count
        for ch, count in fallback_chars.items()
        if ch in added_tokens
    )
    est_post_tokens = total_base_tokens - covered_bytes_saved

    print("=== Whistle Base Tokenizer Fertility Report ===")
    print(f"Base SPM vocab size         : {sp.get_piece_size()}")
    print(f"Transcripts analyzed        : {len(rows)}")
    print(f"Total words / non-space chr : {total_words} / {total_chars}")
    print(f"Base tokens (before tokens.txt) : {total_base_tokens}")
    print(f"Base fertility (tok / word) : {total_base_tokens / max(total_words, 1):.2f}")
    print(f"Base fertility (tok / char) : {total_base_tokens / max(total_chars, 1):.2f}")
    print(f"Byte-fallback tokens (<0x..>): {total_byte_tokens} ({100 * total_byte_tokens / max(total_base_tokens, 1):.1f}%)")
    print(f"Unknown tokens (<unk>)      : {total_unk_tokens}")
    print(f"Max tokens in a single clip : {max_tokens} (Whistle limit: 320)")

    print("\nCharacters triggering UTF-8 byte fallback:")
    if not fallback_chars:
        print("  None!")
    else:
        for ch, cnt in fallback_chars.most_common():
            status = "COVERED by tokens.txt" if ch in added_tokens else "MISSING from tokens.txt!"
            print(f"  {ch!r} (U+{ord(ch):04X}) : {cnt} occurrences -> {status}")
    if total_unk_tokens:
        print("  WARNING: <unk> pieces detected; their source characters cannot be recovered.")

    unused_tokens = sorted(token for token in added_tokens if token not in transcript_chars)
    if unused_tokens:
        print("\ntokens.txt entries not found in transcripts:")
        print("  " + ", ".join(repr(token) for token in unused_tokens))

    print(f"\nEstimated tokens after tokens.txt (byte fallback only): {est_post_tokens} "
          f"({est_post_tokens / max(total_words, 1):.2f} tok/word)")

    print("\nMost fragmented Turkish words (top 10):")
    seen = set()
    for w, n, wp in sorted(word_pieces_count, key=lambda x: x[1], reverse=True):
        if w in seen:
            continue
        seen.add(w)
        print(f"  {w:24s} -> {n} tokens {wp}")
        if len(seen) >= 10:
            break


if __name__ == "__main__":
    main()