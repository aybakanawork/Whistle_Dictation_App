"""Canonical Turkish text normalization spec for Whistle training and evaluation."""

from __future__ import annotations

import re
import unicodedata

# Typographic apostrophes / prime marks -> ASCII apostrophe
_APOSTROPHE_RE = re.compile(r"[’‘ʼ`′]")
# Hyphens/slashes separating words -> space
_SEP_TO_SPACE_RE = re.compile(r"[-–—/]+")
# Punctuation stripped in "lower" mode (apostrophe is handled before this!)
_PUNCT_LOWER_RE = re.compile(r"(?<!\d)[.,:;]+|[.,:;]+(?!\d)|[!?\"\(\)\[\]\{\}…«»“”•*_~|\\]+")
_MULTI_SPACE_RE = re.compile(r"\s+")

# Cased mode keeps standard sentence punctuation, normalizes exotic symbols
_EXOTIC_CASED_RE = re.compile(r"[«»“”•*_~|\\]+")


def turkish_lower(text: str) -> str:
    """Turkish-safe lowercase (must run AFTER NFC)."""
    text = unicodedata.normalize("NFC", text)
    text = text.replace("İ", "i").replace("I", "ı").lower()
    return unicodedata.normalize("NFC", text)


def normalize_text(text: str, mode: str = "lower", language: str = "tr") -> str:
    """
    Canonical ASR normalizer with Turkish casing when language is Turkish.

    Rules (written once, applied identically to data prep and eval):
      1. Unicode NFC + clean zero-width / non-breaking whitespace.
      2. Normalize apostrophe variants to ASCII `'`. An apostrophe is a suffix
         marker only when directly between word characters; otherwise it is a quote.
      3. Number rule: keep digits as written (e.g. `2024`, `%50`); do not expand
         or drop numbers silently. Suffixes attached by apostrophe (`1923'te`)
         follow the apostrophe rule below.
      4. Mode `lower` (Option A):
         - Remove suffix apostrophes (`Türkiye'nin` -> `türkiyenin`, `1923'te`
           -> `1923te`); turn quote marks into spaces.
         - Replace word separators (`-`, `/`) with spaces, strip punctuation.
         - Apply Turkish-aware lowercase for Turkish (`İ->i`, `I->ı`);
           use Unicode lowercase for other languages.
      5. Mode `cased` (Option B):
         - Keep attached ASCII apostrophes (`Türkiye'nin`, `1923'te`), turn quote
           marks into spaces, and retain standard Turkish sentence punctuation.
    """
    if not text:
        return ""

    # 1. Unicode NFC + invisible whitespace cleanup
    text = unicodedata.normalize("NFC", text)
    text = text.replace("\u00a0", " ").replace("\u200b", "").replace("\ufeff", "")
    text = _APOSTROPHE_RE.sub("'", text)

    if mode == "lower":
        # Only apostrophes directly between word characters mark suffixes.
        text = re.sub(r"(?<=\w)'(?=\w)", "", text)
        text = text.replace("'", " ")
        text = _SEP_TO_SPACE_RE.sub(" ", text)
        text = _PUNCT_LOWER_RE.sub(" ", text)
        language_code = language.lower().strip()
        if language_code.startswith("tr") or language_code == "<|tr|>":
            text = turkish_lower(text)
        else:
            text = unicodedata.normalize("NFC", text.lower())
    elif mode == "cased":
        text = re.sub(r"(?<!\w)'|'(?!\w)", " ", text)
        text = _EXOTIC_CASED_RE.sub(" ", text)
        text = re.sub(r"[–—]+", "-", text)
    else:
        raise ValueError(f"Unknown normalization mode: {mode!r} (expected 'lower' or 'cased')")

    text = _MULTI_SPACE_RE.sub(" ", text).strip()
    return unicodedata.normalize("NFC", text)