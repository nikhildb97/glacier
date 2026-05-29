"""Unit tests for `workers/python/aggregate_routing_stats.py`.

Stdlib `unittest` only. Run from repo root:

    python3 -m unittest workers.python.test_aggregate_routing_stats -v
"""
from __future__ import annotations

import json
import os
import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

_HERE = os.path.dirname(os.path.abspath(__file__))
if _HERE not in sys.path:
    sys.path.insert(0, _HERE)

import aggregate_routing_stats as agg  # noqa: E402


def _write_jsonl(path: Path, rows):
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("w", encoding="utf-8") as f:
        for r in rows:
            f.write(json.dumps(r) + "\n")


def _model(model_id="m1", quality_tier="medium", cost_tier="medium"):
    return {
        "model_id": model_id,
        "name": f"Model {model_id}",
        "base_cost": 50.0,
        "base_latency_ms": 30_000.0,
        "base_quality": 8.0,
        "base_reliability": 0.92,
        "quality_tier": quality_tier,
        "cost_tier": cost_tier,
    }


def _prompt(prompt_id="p1", use_case="creator_short"):
    return {"prompt_id": prompt_id, "use_case": use_case}


def _run(
    run_id="r1",
    prompt_id="p1",
    model_id="m1",
    cost=40.0,
    latency_ms=20_000.0,
    outcome="success",
    intent="[creator_short] a quick day-in-the-life shot of a barista",
):
    return {
        "run_id": run_id,
        "prompt_id": prompt_id,
        "model_id": model_id,
        "cost": cost,
        "latency_ms": latency_ms,
        "outcome": outcome,
        "intent": intent,
    }


def _reward(
    run_id="r1",
    total=0.70,
    user_sat=0.80,
    prompt_adh=0.70,
    visual=0.75,
    motion=0.72,
    safety=0.95,
):
    return {
        "run_id": run_id,
        "total_reward": total,
        "user_satisfaction_score": user_sat,
        "prompt_adherence_score": prompt_adh,
        "visual_quality_score": visual,
        "motion_quality_score": motion,
        "safety_score": safety,
    }


class IntentClassifierTests(unittest.TestCase):
    def test_classify_branding(self):
        self.assertEqual(classify("brand campaign for sneaker launch", "any"), "branding")
        self.assertEqual(classify("logo reveal", "any"), "branding")

    def test_classify_explain(self):
        self.assertEqual(classify("explain photosynthesis", "any"), "explain")
        self.assertEqual(classify("tutorial on knife skills", "any"), "explain")

    def test_classify_demo(self):
        # "feature demo" hits demo via the 'demo' keyword.
        self.assertEqual(classify("demo of the new payments interface", "any"), "demo")

    def test_classify_ambient(self):
        self.assertEqual(
            classify("drone footage over mountain landscape", "any"), "ambient"
        )
        self.assertEqual(classify("foggy skyline", "any"), "ambient")

    def test_classify_action(self):
        self.assertEqual(classify("car chase down the highway", "any"), "action")
        self.assertEqual(classify("dance routine", "any"), "action")

    def test_classify_music(self):
        self.assertEqual(classify("music video with strong beat", "any"), "music")
        self.assertEqual(classify("song performance", "any"), "music")

    def test_classify_narrative(self):
        self.assertEqual(
            classify("two characters in dialogue", "any"), "narrative"
        )
        self.assertEqual(classify("plot of a heist", "any"), "narrative")

    def test_classify_showcase_default(self):
        self.assertEqual(classify("brilliant shot of a watch face", "any"), "showcase")

    def test_classify_intent_empty_falls_back_per_use_case(self):
        # Empty intent → per-use_case default.
        self.assertEqual(classify("", "product_ad"), "showcase")
        self.assertEqual(classify("   ", "cinematic_scene"), "ambient")
        self.assertEqual(classify(None, "educational_explainer"), "explain")
        self.assertEqual(classify("", "music_video"), "music")
        self.assertEqual(classify("", "brand_campaign"), "branding")
        self.assertEqual(classify("", "unknown_use_case"), "showcase")


def classify(text, uc):
    # Shim so `None` propagates to the production helper.
    return agg.classify_intent(text or "", uc)


class AggregationTests(unittest.TestCase):
    def test_single_bucket_three_scored_runs(self):
        runs = [_run(run_id=f"r{i}") for i in range(3)]
        rewards = [_reward(run_id=f"r{i}", total=0.5 + 0.1 * i) for i in range(3)]
        prompts = [_prompt()]
        models = [_model()]
        rows = agg.aggregate(runs, rewards, prompts, models, "2026-05-29T00:00:00.000Z")
        self.assertEqual(len(rows), 1)
        row = rows[0]
        self.assertEqual(row["count"], 3)
        self.assertEqual(row["sample_count"], 3)
        self.assertAlmostEqual(row["avg_reward"], 0.6, places=4)
        # intent_text contains no rule keywords → catch-all "showcase".
        self.assertEqual(row["intent"], "showcase")
        self.assertEqual(row["quality_tier"], "medium")
        self.assertEqual(row["cost_tier"], "medium")

    def test_success_rate_handles_mixed_outcomes(self):
        runs = [
            _run(run_id="r1", outcome="success"),
            _run(run_id="r2", outcome="failure"),
            _run(run_id="r3", outcome="success"),
            _run(run_id="r4", outcome="success"),
        ]
        rewards = [_reward(run_id=f"r{i}") for i in (1, 2, 3, 4)]
        rows = agg.aggregate(runs, rewards, [_prompt()], [_model()], "ts")
        self.assertEqual(len(rows), 1)
        self.assertAlmostEqual(rows[0]["success_rate"], 0.75, places=4)
        self.assertEqual(rows[0]["sample_count"], 4)

    def test_avg_axis_skips_none_values(self):
        runs = [_run(run_id=f"r{i}") for i in range(3)]
        rewards = [
            _reward(run_id="r0", user_sat=0.80),
            # r1: missing user_sat
            {"run_id": "r1", "total_reward": 0.6, "visual_quality_score": 0.5},
            _reward(run_id="r2", user_sat=0.40),
        ]
        rows = agg.aggregate(runs, rewards, [_prompt()], [_model()], "ts")
        row = rows[0]
        # user_satisfaction_avg comes from the two present values 0.80 and 0.40.
        self.assertAlmostEqual(row["user_satisfaction_avg"], 0.60, places=4)
        # visual_quality_avg: only r0's 0.75 and r1's 0.5 present.
        self.assertIsNotNone(row["visual_quality_avg"])

    def test_quality_and_cost_tier_denormalized(self):
        rows = agg.aggregate(
            [_run()],
            [_reward()],
            [_prompt()],
            [_model(quality_tier="premium", cost_tier="high")],
            "ts",
        )
        self.assertEqual(rows[0]["quality_tier"], "premium")
        self.assertEqual(rows[0]["cost_tier"], "high")

    def test_buckets_split_by_use_case_and_intent(self):
        prompts = [
            _prompt("p1", use_case="cinematic_scene"),
            _prompt("p2", use_case="cinematic_scene"),
        ]
        runs = [
            _run(run_id="r1", prompt_id="p1", intent="[cinematic_scene] drone over fjord"),
            _run(run_id="r2", prompt_id="p2", intent="[cinematic_scene] explain how to compose a shot"),
        ]
        rewards = [_reward(run_id="r1"), _reward(run_id="r2")]
        rows = agg.aggregate(runs, rewards, prompts, [_model()], "ts")
        # Two intents → two buckets.
        intents = sorted(r["intent"] for r in rows)
        self.assertEqual(intents, ["ambient", "explain"])

    def test_deterministic_across_runs(self):
        runs = [_run(run_id=f"r{i}") for i in range(4)]
        rewards = [_reward(run_id=f"r{i}", total=0.5 + 0.05 * i) for i in range(4)]
        a = agg.aggregate(runs, rewards, [_prompt()], [_model()], "ts")
        b = agg.aggregate(runs, rewards, [_prompt()], [_model()], "ts")
        self.assertEqual(
            json.dumps(a, sort_keys=True),
            json.dumps(b, sort_keys=True),
            "two back-to-back aggregations must produce byte-identical JSON",
        )

    def test_empty_inputs_error_clean(self):
        # Construct a real subprocess call with an empty runs.jsonl — the
        # worker must exit non-zero with a clear stderr message.
        with TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            _write_jsonl(tmp / "runs.jsonl", [])
            _write_jsonl(tmp / "rewards.jsonl", [_reward()])
            _write_jsonl(tmp / "prompts.jsonl", [_prompt()])
            _write_jsonl(tmp / "models.jsonl", [_model()])
            out = tmp / "out.jsonl"
            script = Path(_HERE) / "aggregate_routing_stats.py"
            res = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--runs",
                    str(tmp / "runs.jsonl"),
                    "--rewards",
                    str(tmp / "rewards.jsonl"),
                    "--prompts",
                    str(tmp / "prompts.jsonl"),
                    "--models",
                    str(tmp / "models.jsonl"),
                    "--out",
                    str(out),
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(res.returncode, 0, "should fail on empty runs")
            self.assertIn("empty", (res.stderr or "").lower() + (res.stdout or "").lower())

    def test_end_to_end_writes_output_file(self):
        # Smoke: the worker writes a valid JSONL output file with one row per bucket.
        with TemporaryDirectory() as tmp:
            tmp = Path(tmp)
            _write_jsonl(tmp / "runs.jsonl", [_run(), _run(run_id="r2")])
            _write_jsonl(tmp / "rewards.jsonl", [_reward(), _reward(run_id="r2")])
            _write_jsonl(tmp / "prompts.jsonl", [_prompt()])
            _write_jsonl(tmp / "models.jsonl", [_model()])
            out = tmp / "out.jsonl"
            script = Path(_HERE) / "aggregate_routing_stats.py"
            env = dict(os.environ)
            env["GLACIER_COMPUTED_AT"] = "2026-05-29T00:00:00.000Z"
            res = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--runs",
                    str(tmp / "runs.jsonl"),
                    "--rewards",
                    str(tmp / "rewards.jsonl"),
                    "--prompts",
                    str(tmp / "prompts.jsonl"),
                    "--models",
                    str(tmp / "models.jsonl"),
                    "--out",
                    str(out),
                ],
                capture_output=True,
                text=True,
                env=env,
            )
            self.assertEqual(res.returncode, 0, f"stderr: {res.stderr}")
            self.assertTrue(out.exists())
            lines = out.read_text().strip().splitlines()
            self.assertGreaterEqual(len(lines), 1)
            row = json.loads(lines[0])
            self.assertEqual(row["last_updated"], "2026-05-29T00:00:00.000Z")
            self.assertIn("intent", row)


if __name__ == "__main__":
    unittest.main()
