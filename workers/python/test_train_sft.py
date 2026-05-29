"""Unit tests for ``workers.python.train_sft`` — the SFT trainer stub."""

from __future__ import annotations

import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from typing import Any, Dict, List

# Import path: tests run from the repo root via `python3 -m unittest
# workers.python.test_train_sft`. The module is `workers.python.train_sft`.
from workers.python import train_sft


def _row(
    use_case: str = "creator_short",
    chosen_model: str = "runway_gen3_style",
    prompt: str = "a quick creator vlog",
) -> Dict[str, Any]:
    return {
        "schema_version": "v1",
        "sft_id": "01J000000000000000000SFT001",
        "prompt": prompt,
        "ideal_response": {
            "chosen_model": chosen_model,
            "expected_cost": 95.0,
            "expected_latency_ms": 85000.0,
            "rationale": (
                f"Route to {chosen_model} for {use_case}; operator approved."
            ),
        },
        "use_case": use_case,
        "reasoning_summary": "Approved; axis scores above 0.8.",
        "source_run_id": "01HZX2Y3K4M5N6P7Q8R9S0T1V2",
        "source_feedback_id": "01HZX2Y3K4M5N6P7Q8R9S0T1F1",
        "created_at": "2026-05-29T00:00:00.000Z",
    }


def _write_jsonl(path: str, rows: List[Dict[str, Any]]) -> None:
    with open(path, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r))
            f.write("\n")


class TrainSftStubTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = self._tmp.name

    # ---- core behaviors ---------------------------------------------------

    def test_runs_clean_on_valid_dataset(self) -> None:
        path = os.path.join(self.dir, "sft.jsonl")
        _write_jsonl(
            path,
            [
                _row("creator_short", "pika_creator_style"),
                _row("product_ad", "vega_cinema_premium"),
            ],
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = train_sft.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 0, msg=buf.getvalue())
        out = buf.getvalue()
        self.assertIn("[stub] train-sft (DRY-RUN)", out)
        self.assertIn("Qwen2.5-0.5B-Instruct", out)
        self.assertIn("note: this is a stub", out)

    def test_errors_on_missing_file(self) -> None:
        missing = os.path.join(self.dir, "does-not-exist.jsonl")
        err = io.StringIO()
        with redirect_stderr(err):
            rc = train_sft.main(["--dataset", missing, "--dry-run"])
        self.assertEqual(rc, 1)
        self.assertIn("not found", err.getvalue().lower())

    def test_errors_on_empty_dataset(self) -> None:
        path = os.path.join(self.dir, "empty.jsonl")
        with open(path, "w", encoding="utf-8") as f:
            f.write("\n\n   \n")
        err = io.StringIO()
        with redirect_stderr(err):
            rc = train_sft.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 1)
        self.assertIn("empty", err.getvalue().lower())

    def test_counts_distinct_use_cases(self) -> None:
        path = os.path.join(self.dir, "multi.jsonl")
        _write_jsonl(
            path,
            [
                _row(use_case="creator_short"),
                _row(use_case="cinematic_scene"),
                _row(use_case="cinematic_scene"),  # dup
                _row(use_case="product_ad"),
            ],
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = train_sft.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 0)
        out = buf.getvalue()
        # Three distinct use_cases must appear in the printed config block.
        self.assertIn("creator_short", out)
        self.assertIn("cinematic_scene", out)
        self.assertIn("product_ad", out)
        # Counters report 4 total / 4 valid.
        self.assertIn("(4 rows, 4 valid)", out)

    # ---- safety rails ----------------------------------------------------

    def test_no_heavy_ml_imports_at_module_load(self) -> None:
        # If any of these are present in sys.modules after import the stub
        # contract is broken (it should not pull torch/transformers/etc).
        blocked = {"torch", "transformers", "trl", "peft", "datasets"}
        # We can't fully assert on the global sys.modules (other tests may
        # legitimately pull them), but the module under test must not have
        # caused them to load through itself. Probe its __dict__.
        for name in blocked:
            self.assertFalse(
                hasattr(train_sft, name),
                f"train_sft.py must not bind {name!r} at module scope",
            )

    def test_invalid_row_counted_separately(self) -> None:
        path = os.path.join(self.dir, "mixed.jsonl")
        _write_jsonl(
            path,
            [
                _row(),
                {"prompt": "missing required keys"},  # invalid
            ],
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = train_sft.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 0)
        out = buf.getvalue()
        self.assertIn("(2 rows, 1 valid)", out)


if __name__ == "__main__":
    sys.exit(unittest.main())
