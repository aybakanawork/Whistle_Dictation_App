from __future__ import annotations

import unittest

from tr_norm import normalize_text


class TurkishNormalizerTests(unittest.TestCase):
    def test_lower_golden_cases(self) -> None:
        cases = (
            ("İstanbul'da", "istanbulda"),
            ("IŞIK", "ışık"),
            ("ISPARTA", "ısparta"),
            ("3,5", "3,5"),
            ("1.000", "1.000"),
            ("10:30", "10:30"),
            ("dedi ‘merhaba’ ve", "dedi merhaba ve"),
            ("dedi 'merhaba' ve", "dedi merhaba ve"),
            ("Türkiye ' nin", "türkiye nin"),
            ("güzel-sanat/sergi", "güzel sanat sergi"),
            ("İstanbul’da", "istanbulda"),
            ("I\u0307stanbul\u00a0’da", "istanbul da"),
        )
        for source, expected in cases:
            with self.subTest(source=source):
                self.assertEqual(normalize_text(source), expected)

    def test_cased_mode_preserves_suffix_apostrophe(self) -> None:
        self.assertEqual(normalize_text("Türkiye'nin başkenti", mode="cased"), "Türkiye'nin başkenti")
        self.assertEqual(normalize_text("dedi ‘merhaba’ ve", mode="cased"), "dedi merhaba ve")

    def test_lower_mode_uses_language_specific_casing(self) -> None:
        self.assertEqual(normalize_text("IŞIK", language="tr"), "ışık")
        self.assertEqual(normalize_text("IŞIK", language="en"), "işik")

    def test_normalization_is_idempotent(self) -> None:
        cases = (
            "İstanbul'da",
            "IŞIK",
            "ISPARTA",
            "3,5 ve 10:30",
            "dedi ‘merhaba’ ve",
            "güzel-sanat/sergi",
            "Türkiye'nin başkenti.",
            "I\u0307stanbul\u00a0’da",
        )
        for mode in ("lower", "cased"):
            for source in cases:
                with self.subTest(mode=mode, source=source):
                    once = normalize_text(source, mode=mode)
                    self.assertEqual(normalize_text(once, mode=mode), once)


if __name__ == "__main__":
    unittest.main()
