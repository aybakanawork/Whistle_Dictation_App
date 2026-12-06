from __future__ import annotations

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import eval_cact


class CactEvaluationTests(unittest.TestCase):
    def test_auto_language_omission_and_report_metrics(self) -> None:
        rows = [
            {"audio": "one.wav", "text": "merhaba", "raw_reference": "Merhaba"},
            {"audio": "empty.wav", "text": "!!!", "raw_reference": ""},
            {"audio": "three.wav", "text": "ışık", "raw_reference": "IŞIK"},
        ]
        results = iter(
            [
                {"text": "merhaba", "language": "<|tr|>", "ttft_ms": 100, "decode_tps": 10},
                {"text": "boş", "language": "tr", "ttft_ms": 200, "decode_tps": 11},
                {"text": "I\u0307şık", "language": "tr", "ttft_ms": 300, "decode_tps": 12},
            ]
        )
        calls = []

        def transcribe(audio: str, **kwargs: object) -> dict[str, object]:
            calls.append(kwargs)
            return next(results)

        with tempfile.TemporaryDirectory() as temp_dir:
            manifest = Path(temp_dir) / "eval.jsonl"
            manifest.write_text(
                "\n".join(json.dumps(row, ensure_ascii=False) for row in rows),
                encoding="utf-8",
            )
            output = io.StringIO()
            with (
                patch.object(sys, "argv", [
                    "eval_cact.py", "--jsonl", str(manifest), "--weights", "built.cact",
                    "--language", "auto", "--finetune-wer", "20", "--memorization-check",
                ]),
                patch.object(eval_cact.cactus, "transcribe", side_effect=transcribe),
                contextlib.redirect_stdout(output),
            ):
                eval_cact.main()

        self.assertTrue(all("language" not in call for call in calls))
        report = output.getvalue()
        self.assertIn("Scored clips   : 2 (skipped empty references: 1)", report)
        self.assertIn("Mean TTFT (excluding first clip): 250.0 ms", report)
        self.assertIn("Detected 'tr'  : 3/3", report)
        self.assertIn("'U+0307': 1", report)
        self.assertIn("Raw-reference WER:", report)
        self.assertIn("Built minus greedy", report)
        self.assertIn("Slice 0 memorization gate (<5% built-model WER): FAIL", report)

    def test_rejects_manifest_with_no_nonempty_references(self) -> None:
        with tempfile.TemporaryDirectory() as temp_dir:
            manifest = Path(temp_dir) / "empty.jsonl"
            manifest.write_text(json.dumps({"audio": "clip.wav", "text": ""}), encoding="utf-8")
            with (
                patch.object(sys, "argv", ["eval_cact.py", "--jsonl", str(manifest)]),
                patch.object(eval_cact.cactus, "transcribe", return_value={"text": ""}),
                self.assertRaisesRegex(ValueError, "No clips have non-empty normalized references"),
            ):
                eval_cact.main()


if __name__ == "__main__":
    unittest.main()
