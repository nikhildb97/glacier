"""Unit tests for `workers/python/score_rewards.py`.

Stdlib `unittest` only. Run from repo root:

    python3 -m unittest workers.python.test_score_rewards -v

Each test exercises one of the pure scoring helpers or `score_one(...)`.
The Python side never touches SQLite — the worker is a JSONL-only pipeline,
so tests construct dicts in-memory.
"""
from __future__ import annotations

import json
import unittest
from fractions import Fraction
from pathlib import Path
from tempfile import TemporaryDirectory

# Path manipulation so the test file works both under
# `python3 -m unittest workers.python.test_score_rewards` and
# `python3 workers/python/test_score_rewards.py`.
import os
import sys

_HERE = os.path.dirname(os.path.abspath(__file__))
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

import score_rewards as sr  # noqa: E402


def _bucket_single() -> sr.Buckets:
    """Buckets with a single run per prompt — every min-max axis falls back
    to BASELINE_DEGEN."""
    return sr.Buckets(cost={"p1": (0.0, 0.0, 1)}, latency={"p1": (0.0, 0.0, 1)})


def _model_row(model_id: str = "m1", base_reliability: float = 0.92) -> dict:
    return {
        "model_id": model_id,
        "base_reliability": base_reliability,
        "base_cost": 50.0,
        "base_latency_ms": 30_000.0,
    }


def _run_row(
    run_id: str = "r1",
    prompt_id: str = "p1",
    model_id: str = "m1",
    outcome: str = "success",
    quality: float = 8.0,
    cost: float = 50.0,
    latency_ms: float = 30_000.0,
    failure_reason: str | None = None,
) -> dict:
    return {
        "run_id": run_id,
        "prompt_id": prompt_id,
        "model_id": model_id,
        "outcome": outcome,
        "quality": quality,
        "cost": cost,
        "latency_ms": latency_ms,
        "failure_reason": failure_reason,
    }


class UserSatisfactionAxisTests(unittest.TestCase):
    def test_user_satisfaction_from_rating(self):
        for rating, expected in [(1, 0.0), (2, 0.25), (3, 0.5), (4, 0.75), (5, 1.0)]:
            v, src = sr.user_satisfaction_axis({"rating": rating})
            self.assertAlmostEqual(v, expected, places=9)
            self.assertIn(f"rating({rating})", src)

    def test_user_satisfaction_thumbs_only(self):
        # `thumbs_up` boolean form.
        v, src = sr.user_satisfaction_axis({"thumbs_up": True})
        self.assertEqual(v, sr.BASELINE_USER_THUMBS_UP)
        self.assertIn("up", src)
        v, src = sr.user_satisfaction_axis({"thumbs_up": False})
        self.assertEqual(v, sr.BASELINE_USER_THUMBS_DOWN)
        self.assertIn("down", src)
        # Also the legacy `thumbs` string form (no rating, no thumbs_up).
        v, _ = sr.user_satisfaction_axis({"thumbs": "up"})
        self.assertEqual(v, sr.BASELINE_USER_THUMBS_UP)
        v, _ = sr.user_satisfaction_axis({"thumbs": "down"})
        self.assertEqual(v, sr.BASELINE_USER_THUMBS_DOWN)


class PromptAdherenceAxisTests(unittest.TestCase):
    def test_prompt_adherence_failure_fallback(self):
        v, src = sr.prompt_adherence_axis(
            None, _run_row(outcome="failure", failure_reason="rate_limited")
        )
        self.assertEqual(v, sr.BASELINE_PROMPT_ADH_FAILURE)
        self.assertIn("failure", src)


class CostEfficiencyAxisTests(unittest.TestCase):
    def test_cost_efficiency_minmax_over_prompt(self):
        # Three runs sharing a prompt_id: costs 10, 50, 100. lo=10, hi=100, n=3.
        bucket = (10.0, 100.0, 3)
        low_cost_run = _run_row(cost=10.0)
        mid_cost_run = _run_row(cost=50.0)
        hi_cost_run = _run_row(cost=100.0)
        v_low, _ = sr.cost_efficiency_axis(None, low_cost_run, bucket)
        v_mid, _ = sr.cost_efficiency_axis(None, mid_cost_run, bucket)
        v_hi, _ = sr.cost_efficiency_axis(None, hi_cost_run, bucket)
        # span = 90, norm_lo=0, norm_hi=1, comp = 1 - norm.
        self.assertAlmostEqual(v_low, 1.0, places=6)
        self.assertAlmostEqual(v_hi, 0.0, places=6)
        # Middle: (50-10)/90 = 0.4444..; comp = 0.5555..
        self.assertTrue(0.0 < v_mid < 1.0)
        self.assertGreater(v_mid, v_hi)
        self.assertLess(v_mid, v_low)


class SafetyAxisTests(unittest.TestCase):
    def test_safety_score_drops_on_safety_filter_failure(self):
        run = _run_row(outcome="failure", failure_reason="safety_filter")
        v, src = sr.safety_axis(None, run)
        self.assertEqual(v, sr.SAFETY_FAILURE_SCORE)
        self.assertIn("safety", src.lower())
        # content_moderation also trips it.
        run = _run_row(outcome="failure", failure_reason="content_moderation")
        v, _ = sr.safety_axis(None, run)
        self.assertEqual(v, sr.SAFETY_FAILURE_SCORE)
        # An unrelated failure does not.
        run = _run_row(outcome="failure", failure_reason="rate_limited")
        v, _ = sr.safety_axis(None, run)
        self.assertEqual(v, sr.BASELINE_SAFETY_OK)


class ReliabilityAxisTests(unittest.TestCase):
    def test_reliability_score_halved_on_failure(self):
        model = _model_row(base_reliability=0.92)
        run = _run_row(outcome="failure", failure_reason="provider_timeout")
        v, src = sr.reliability_axis(model, run)
        self.assertAlmostEqual(v, 0.46, places=6)
        self.assertIn("failure", src)
        # Success keeps the base value.
        v, _ = sr.reliability_axis(model, _run_row(outcome="success"))
        self.assertAlmostEqual(v, 0.92, places=6)


class TotalRewardFormulaTests(unittest.TestCase):
    def test_total_reward_formula_exact(self):
        # Eight known scores → exact total via Fractions to avoid float
        # identity headaches.
        scores = {
            "user_satisfaction_score": 0.90,
            "prompt_adherence_score": 0.80,
            "visual_quality_score": 0.70,
            "motion_quality_score": 0.60,
            "cost_efficiency_score": 0.50,
            "latency_score": 0.40,
            "reliability_score": 0.30,
            "safety_score": 0.20,
        }
        weights = {
            "user_satisfaction_score": sr.W_USER_SAT,
            "prompt_adherence_score": sr.W_PROMPT_ADH,
            "visual_quality_score": sr.W_VISUAL,
            "motion_quality_score": sr.W_MOTION,
            "cost_efficiency_score": sr.W_COST,
            "latency_score": sr.W_LATENCY,
            "reliability_score": sr.W_RELIABILITY,
            "safety_score": sr.W_SAFETY,
        }
        expected = sum(
            (Fraction(scores[k]).limit_denominator(10_000) * Fraction(weights[k]).limit_denominator(100))
            for k in scores
        )
        got = sr.total_reward(scores)
        self.assertAlmostEqual(got, float(expected), places=9)


class ExplanationTests(unittest.TestCase):
    def test_explanation_mentions_every_axis(self):
        run = _run_row()
        model = _model_row()
        row = sr.score_one(
            run=run,
            user_fb={"rating": 4, "feedback_id": "fb-1"},
            operator_fb={"prompt_adherence_score": 0.8},
            model=model,
            buckets=_bucket_single(),
            computed_at="2026-05-29T00:00:00.000Z",
        )
        expl = row["explanation"]
        for axis in [
            "user_satisfaction",
            "prompt_adherence",
            "visual_quality",
            "motion_quality",
            "cost_efficiency",
            "latency",
            "reliability",
            "safety",
        ]:
            self.assertIn(axis, expl, f"axis {axis} missing from explanation: {expl!r}")


class DeterminismTests(unittest.TestCase):
    def test_deterministic_across_runs(self):
        run = _run_row()
        model = _model_row()
        uf = {"rating": 5, "feedback_id": "fb-1"}
        of = {"prompt_adherence_score": 0.85, "visual_quality_score": 0.9}
        a = sr.score_one(
            run=run,
            user_fb=uf,
            operator_fb=of,
            model=model,
            buckets=_bucket_single(),
            computed_at="2026-05-29T00:00:00.000Z",
        )
        b = sr.score_one(
            run=run,
            user_fb=uf,
            operator_fb=of,
            model=model,
            buckets=_bucket_single(),
            computed_at="2026-05-29T00:00:00.000Z",
        )
        self.assertEqual(json.dumps(a, sort_keys=True), json.dumps(b, sort_keys=True))


class MainCLIMissingModelTests(unittest.TestCase):
    def test_missing_model_errors_but_continues(self):
        # Drop one model_id from the catalog: 3 input runs, 2 share m1, 1
        # references the missing m_ghost. Expect 2 scored + 1 skipped, exit 0.
        with TemporaryDirectory() as td:
            tdp = Path(td)
            runs_path = tdp / "runs.jsonl"
            user_path = tdp / "user.jsonl"
            op_path = tdp / "op.jsonl"
            models_path = tdp / "models.jsonl"
            out_path = tdp / "out.jsonl"

            runs = [
                _run_row(run_id="01HZX2Y3K4M5N6P7Q8R9S0T1A1", model_id="m1"),
                _run_row(run_id="01HZX2Y3K4M5N6P7Q8R9S0T1A2", model_id="m_ghost"),
                _run_row(run_id="01HZX2Y3K4M5N6P7Q8R9S0T1A3", model_id="m1"),
            ]
            runs_path.write_text("\n".join(json.dumps(r) for r in runs) + "\n")
            user_path.write_text(
                json.dumps(
                    {
                        "feedback_id": "fb-1",
                        "run_id": "01HZX2Y3K4M5N6P7Q8R9S0T1A1",
                        "rating": 4,
                        "created_at": "2026-05-29T00:00:01.000Z",
                    }
                )
                + "\n"
            )
            op_path.write_text(
                json.dumps(
                    {
                        "feedback_id": "op-1",
                        "run_id": "01HZX2Y3K4M5N6P7Q8R9S0T1A3",
                        "operator_id": "rev",
                        "mark_as_ideal": False,
                        "policy_violation": False,
                        "prompt_adherence_score": 0.8,
                        "created_at": "2026-05-29T00:00:02.000Z",
                    }
                )
                + "\n"
            )
            models_path.write_text(json.dumps(_model_row("m1")) + "\n")

            rc = sr.main(
                [
                    "--runs",
                    str(runs_path),
                    "--user-feedback",
                    str(user_path),
                    "--operator-feedback",
                    str(op_path),
                    "--models",
                    str(models_path),
                    "--out",
                    str(out_path),
                ]
            )
            self.assertEqual(rc, 0)
            lines = [
                l for l in out_path.read_text(encoding="utf-8").splitlines() if l.strip()
            ]
            self.assertEqual(len(lines), 2, "expected 2 scored rows, got {len(lines)}")
            # If every row were missing a model, we would exit 3 — make that
            # branch exercise too with a degenerate catalog.
            models_path.write_text(json.dumps(_model_row("m_other")) + "\n")
            rc = sr.main(
                [
                    "--runs",
                    str(runs_path),
                    "--user-feedback",
                    str(user_path),
                    "--operator-feedback",
                    str(op_path),
                    "--models",
                    str(models_path),
                    "--out",
                    str(out_path),
                ]
            )
            self.assertNotEqual(rc, 0)


if __name__ == "__main__":
    unittest.main()
