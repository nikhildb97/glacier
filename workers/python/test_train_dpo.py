"""Unit tests for ``workers.python.train_dpo`` — the DPO trainer stub."""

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
# workers.python.test_train_dpo`. The module is `workers.python.train_dpo`.
from workers.python import train_dpo


def _row(
    chosen: str = "vega_cinema_premium",
    rejected: str = "runway_gen3_style",
    use_case: str = "cinematic_scene",
    prompt: str = "a cinematic sunset over a fjord",
) -> Dict[str, Any]:
    return {
        "schema_version": "v1",
        "dpo_id": "01J000000000000000000DPO001",
        "prompt": prompt,
        "chosen_model_id": chosen,
        "rejected_model_id": rejected,
        "chosen_route_explanation": (
            f"Route to {chosen} for use_case={use_case}: user preferred this."
        ),
        "rejected_route_explanation": (
            f"Route to {rejected} for use_case={use_case}: user rejected this."
        ),
        "label_reason": (
            f"User preferred {chosen} over {rejected}. Comment: \"loved it\". "
            "Quality tags: [sharp]. Failure tags on rejected: [none]."
        ),
        "use_case": use_case,
        "source_user_feedback_id": "01HZX2Y3K4M5N6P7Q8R9S0T1F1",
        "created_at": "2026-05-29T00:00:00.000Z",
    }


def _write_jsonl(path: str, rows: List[Dict[str, Any]]) -> None:
    with open(path, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r))
            f.write("\n")


class TrainDpoStubTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = self._tmp.name

    # ---- core behaviors ---------------------------------------------------

    def test_runs_clean_on_valid_dataset(self) -> None:
        path = os.path.join(self.dir, "dpo.jsonl")
        _write_jsonl(
            path,
            [
                _row(),
                _row(
                    chosen="luma_dream_style",
                    rejected="runway_gen3_style",
                    use_case="creator_short",
                ),
            ],
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = train_dpo.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 0, msg=buf.getvalue())
        out = buf.getvalue()
        self.assertIn("[stub] train-dpo (DRY-RUN)", out)
        # The "after-SFT adapter" expectation must be visible — DPO comes
        # after SFT, never instead of it.
        self.assertIn("Qwen2.5-0.5B-SFT", out)
        self.assertIn("after-SFT adapter", out)
        # Hyperparam suggestions.
        self.assertIn("suggested beta:           0.1", out)
        self.assertIn("suggested epochs:         1", out)
        self.assertIn("suggested batch size:     2", out)
        self.assertIn("suggested learning rate:  5e-6", out)
        # The note flags the ">= 500 preference pairs" over-optimization guard.
        self.assertIn("500 preference pairs", out)
        self.assertIn("note: this is a stub", out)

    def test_errors_on_missing_file(self) -> None:
        missing = os.path.join(self.dir, "does-not-exist.jsonl")
        err = io.StringIO()
        with redirect_stderr(err):
            rc = train_dpo.main(["--dataset", missing, "--dry-run"])
        self.assertEqual(rc, 1)
        self.assertIn("not found", err.getvalue().lower())

    def test_errors_on_empty_dataset(self) -> None:
        path = os.path.join(self.dir, "empty.jsonl")
        with open(path, "w", encoding="utf-8") as f:
            f.write("\n\n   \n")
        err = io.StringIO()
        with redirect_stderr(err):
            rc = train_dpo.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 1)
        self.assertIn("empty", err.getvalue().lower())

    def test_counts_distinct_chosen_and_rejected(self) -> None:
        path = os.path.join(self.dir, "multi.jsonl")
        _write_jsonl(
            path,
            [
                _row(chosen="vega_cinema_premium", rejected="runway_gen3_style"),
                _row(chosen="vega_cinema_premium", rejected="luma_dream_style"),
                _row(chosen="luma_dream_style", rejected="kling_motion_style"),
            ],
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = train_dpo.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 0)
        out = buf.getvalue()
        # All three chosen / rejected names must surface in the stub block.
        self.assertIn("vega_cinema_premium", out)
        self.assertIn("luma_dream_style", out)
        self.assertIn("runway_gen3_style", out)
        self.assertIn("kling_motion_style", out)
        # Counters report 3 total / 3 valid.
        self.assertIn("(3 rows, 3 valid)", out)

    def test_invalid_row_counted_separately(self) -> None:
        path = os.path.join(self.dir, "mixed.jsonl")
        # Row 2 is missing required keys; row 3 has chosen == rejected.
        bad_same = _row()
        bad_same["rejected_model_id"] = bad_same["chosen_model_id"]
        _write_jsonl(
            path,
            [
                _row(),
                {"prompt": "missing required keys"},
                bad_same,
            ],
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = train_dpo.main(["--dataset", path, "--dry-run"])
        self.assertEqual(rc, 0)
        out = buf.getvalue()
        self.assertIn("(3 rows, 1 valid)", out)

    # ---- safety rails ----------------------------------------------------

    def test_no_heavy_ml_imports_at_module_load(self) -> None:
        blocked = {"torch", "transformers", "trl", "peft", "datasets"}
        for name in blocked:
            self.assertFalse(
                hasattr(train_dpo, name),
                f"train_dpo.py must not bind {name!r} at module scope",
            )


if __name__ == "__main__":
    sys.exit(unittest.main())
