from __future__ import annotations

import unittest

from check_fertility import fallback_chars_from_pieces


class FertilityTests(unittest.TestCase):
    def test_decodes_consecutive_byte_pieces_in_context(self) -> None:
        pieces = ["ordinary", "<0xC4>", "<0xB1>", "<0xC5>", "<0x9F>", "piece"]
        self.assertEqual(fallback_chars_from_pieces(pieces), {"ı": 1, "ş": 1})


if __name__ == "__main__":
    unittest.main()
