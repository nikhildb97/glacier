"""Unit tests for ``workers.python.eval_models`` — the eval stub."""

from __future__ import annotations

import io
import json
import os
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from typing import Any, Dict, List

from workers.python import eval_models


def _eval_row(
    eval_id: str = "01J000000000000000000EVAL01",
    use_case: str = "creator_short",
    intended_winner: str = "runway_gen3_style",
    prompt: str = "a creator vlog at golden hour",
) -> Dict[str, Any]:
    return {
        "schema_version": "v1",
        "eval_id": eval_id,
        "prompt": prompt,
        "use_case": use_case,
        "features": {"aspect_ratio": "9:16", "duration_seconds": 6},
        "intended_winner": intended_winner,
        "acceptable_alternatives": [],
        "difficulty": "medium",
        "source": "human_curated",
        "created_at": "2026-05-29T00:00:00.000Z",
    }


def _stats_row(
    model_id: str = "runway_gen3_style",
    use_case: str = "creator_short",
    avg_reward: float = 0.82,
    sample_count: int = 10,
    success_rate: float = 0.95,
) -> Dict[str, Any]:
    return {
        "schema_version": "v1",
        "model_id": model_id,
        "use_case": use_case,
        "avg_reward": avg_reward,
        "count": sample_count,
        "variance": 0.01,
        "recent_window_mean": avg_reward,
        "baseline_window_mean": avg_reward,
        "drift_score": 0.0,
        "base_cost": 95.0,
        "base_latency_ms": 85000.0,
        "base_quality": 8.8,
        "base_reliability": 0.93,
        "name": model_id,
        "updated_at": "2026-05-29T00:00:00.000Z",
        "success_rate": success_rate,
        "sample_count": sample_count,
    }


def _write_jsonl(path: str, rows: List[Dict[str, Any]]) -> None:
    with open(path, "w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r))
            f.write("\n")


class EvalModelsStubTests(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self._tmp.cleanup)
        self.dir = self._tmp.name

    # ---- core behaviors --------------------------------------------------

    def test_runs_clean_on_valid_dataset_and_stats(self) -> None:
        ds = os.path.join(self.dir, "eval.jsonl")
        st = os.path.join(self.dir, "stats.jsonl")
        _write_jsonl(
            ds,
            [
                _eval_row(intended_winner="runway_gen3_style"),
                _eval_row(
                    eval_id="01J000000000000000000EVAL02",
                    use_case="cinematic_scene",
                    intended_winner="vega_cinema_premium",
                ),
            ],
        )
        _write_jsonl(
            st,
            [
                _stats_row(
                    model_id="runway_gen3_style",
                    use_case="creator_short",
                    avg_reward=0.82,
                ),
                _stats_row(
                    model_id="vega_cinema_premium",
                    use_case="cinematic_scene",
                    avg_reward=0.91,
                ),
            ],
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = eval_models.main(
                ["--dataset", ds, "--stats", st, "--dry-run"]
            )
        self.assertEqual(rc, 0, msg=buf.getvalue())
        out = buf.getvalue()
        self.assertIn("[stub] eval (DRY-RUN)", out)
        self.assertIn("coverage:", out)
        self.assertIn("mean expected reward:", out)
        self.assertIn("top-1 alignment:", out)
        self.assertIn("note: this is a stub", out)
        self.assertIn("glacier recommend", out)

    def test_errors_on_missing_dataset(self) -> None:
        missing = os.path.join(self.dir, "does-not-exist.jsonl")
        st = os.path.join(self.dir, "stats.jsonl")
        _write_jsonl(st, [_stats_row()])
        err = io.StringIO()
        out = io.StringIO()
        with redirect_stderr(err), redirect_stdout(out):
            rc = eval_models.main(
                ["--dataset", missing, "--stats", st, "--dry-run"]
            )
        self.assertEqual(rc, 1)
        self.assertIn("not found", err.getvalue().lower())

    def test_errors_on_missing_stats(self) -> None:
        ds = os.path.join(self.dir, "eval.jsonl")
        _write_jsonl(ds, [_eval_row()])
        missing = os.path.join(self.dir, "no-stats.jsonl")
        err = io.StringIO()
        out = io.StringIO()
        with redirect_stderr(err), redirect_stdout(out):
            rc = eval_models.main(
                ["--dataset", ds, "--stats", missing, "--dry-run"]
            )
        self.assertEqual(rc, 1)
        self.assertIn("not found", err.getvalue().lower())

    def test_coverage_computed_correctly(self) -> None:
        ds = os.path.join(self.dir, "eval.jsonl")
        st = os.path.join(self.dir, "stats.jsonl")
        # 3 eval rows, 2 of which have matching (model, use_case) buckets.
        _write_jsonl(
            ds,
            [
                _eval_row(intended_winner="runway_gen3_style"),
                _eval_row(
                    eval_id="01J000000000000000000EVAL02",
                    intended_winner="vega_cinema_premium",
                    use_case="cinematic_scene",
                ),
                _eval_row(
                    eval_id="01J000000000000000000EVAL03",
                    intended_winner="unknown_cold_model",
                    use_case="brand_campaign",
                ),
            ],
        )
        _write_jsonl(
            st,
            [
                _stats_row(
                    model_id="runway_gen3_style",
                    use_case="creator_short",
                    avg_reward=0.80,
                ),
                _stats_row(
                    model_id="vega_cinema_premium",
                    use_case="cinematic_scene",
                    avg_reward=0.90,
                ),
            ],
        )
        eval_rows = eval_models.read_jsonl(ds)
        stats_rows = eval_models.read_jsonl(st)
        metrics = eval_models.compute_metrics(eval_rows, stats_rows)
        self.assertEqual(metrics["eval_total"], 3)
        self.assertEqual(metrics["eval_valid"], 3)
        self.assertEqual(metrics["covered"], 2)
        self.assertEqual(metrics["no_signal"], 1)
        # 2/3 covered -> ~66.66%
        self.assertAlmostEqual(metrics["coverage_pct"], 200.0 / 3.0, places=2)
        # Mean reward across covered: (0.80 + 0.90) / 2 = 0.85
        self.assertAlmostEqual(metrics["mean_reward"], 0.85, places=4)

    def test_top1_alignment_logic(self) -> None:
        ds = os.path.join(self.dir, "eval.jsonl")
        st = os.path.join(self.dir, "stats.jsonl")
        # Two eval cases, same use_case. Both intend `winner_a` but the stats
        # bucket favours `winner_b` -> alignment 0%.
        _write_jsonl(
            ds,
            [
                _eval_row(intended_winner="winner_a", use_case="ucX"),
                _eval_row(
                    eval_id="02",
                    intended_winner="winner_a",
                    use_case="ucX",
                ),
            ],
        )
        _write_jsonl(
            st,
            [
                _stats_row(model_id="winner_a", use_case="ucX", avg_reward=0.60),
                _stats_row(model_id="winner_b", use_case="ucX", avg_reward=0.90),
            ],
        )
        metrics = eval_models.compute_metrics(
            eval_models.read_jsonl(ds), eval_models.read_jsonl(st)
        )
        self.assertEqual(metrics["covered"], 2)
        self.assertEqual(metrics["alignment_hits"], 0)
        self.assertAlmostEqual(metrics["alignment_pct"], 0.0, places=4)

        # Flip so winner_a is best -> alignment 100%.
        _write_jsonl(
            st,
            [
                _stats_row(model_id="winner_a", use_case="ucX", avg_reward=0.95),
                _stats_row(model_id="winner_b", use_case="ucX", avg_reward=0.70),
            ],
        )
        metrics2 = eval_models.compute_metrics(
            eval_models.read_jsonl(ds), eval_models.read_jsonl(st)
        )
        self.assertEqual(metrics2["covered"], 2)
        self.assertEqual(metrics2["alignment_hits"], 2)
        self.assertAlmostEqual(metrics2["alignment_pct"], 100.0, places=4)

    # ---- safety rails ---------------------------------------------------

    def test_no_heavy_ml_imports_at_module_load(self) -> None:
        blocked = {"torch", "transformers", "trl", "peft", "datasets"}
        for name in blocked:
            self.assertFalse(
                hasattr(eval_models, name),
                f"eval_models.py must not bind {name!r} at module scope",
            )

    def test_zero_coverage_warns_but_exits_clean(self) -> None:
        ds = os.path.join(self.dir, "eval.jsonl")
        st = os.path.join(self.dir, "stats.jsonl")
        _write_jsonl(ds, [_eval_row(intended_winner="orphan_model")])
        _write_jsonl(
            st, [_stats_row(model_id="other_model", use_case="other_uc")]
        )
        err = io.StringIO()
        out = io.StringIO()
        with redirect_stderr(err), redirect_stdout(out):
            rc = eval_models.main(
                ["--dataset", ds, "--stats", st, "--dry-run"]
            )
        self.assertEqual(rc, 0)
        self.assertIn("cold-start", err.getvalue().lower())


if __name__ == "__main__":
    sys.exit(unittest.main())
