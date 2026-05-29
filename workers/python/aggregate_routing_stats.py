"""Glacier routing-stats aggregator v2 — deterministic, no-ML, JSONL in / JSONL out.

Invoked directly by `glacier update-routing-stats` (v2 mode):

    python workers/python/aggregate_routing_stats.py \
        --runs <path> \
        --rewards <path> \
        --prompts <path> \
        --models <path> \
        --out <path>

For each `(model_id, use_case, intent, quality_tier, cost_tier)` bucket that
has at least one run, the aggregator emits a single `RoutingStats`-shaped JSON
object per line. Buckets are sparse — empty buckets are not written.

Determinism contract: no `random`, no `time` inside the formula, no I/O
order dependencies. The only wall-clock read is `last_updated`, captured once
at startup (overridable via `$GLACIER_COMPUTED_AT` like the v2 scorer) so
re-running with identical inputs produces byte-identical output.

Stdlib only (no PyYAML required for the worker itself).
"""
from __future__ import annotations

import argparse
import datetime
import json
import os
import sys
from pathlib import Path
from typing import Any, Dict, Iterable, List, Mapping, Optional, Tuple


SCHEMA_VERSION = "v1"


# ---------------------------------------------------------------------------
# Intent classifier — module-level so tests can hit it directly.
# ---------------------------------------------------------------------------
# Order matters: first match wins (case-insensitive substring on intent_text).
_INTENT_RULES: List[Tuple[str, Tuple[str, ...]]] = [
    ("branding", ("brand", "logo", "campaign", "identity")),
    ("explain", ("explain", "tutorial", "teach", "walkthrough", "educational", "diagram")),
    ("demo", ("demo", "feature", "interface", "app", "showcase feature")),
    (
        "ambient",
        ("landscape", "drone", "scenery", "atmosphere", "fog", "mountain", "skyline", "ambient"),
    ),
    ("action", ("sports", "dance", "chase", "action", "stunt", "race")),
    ("music", ("music", "song", "beat", "rhythm", "concert")),
    (
        "narrative",
        ("story", "character", "dialogue", "scene", "narrative", "plot"),
    ),
]

# Per-use_case fallback when intent_text is empty / missing.
_USE_CASE_DEFAULT_INTENT: Dict[str, str] = {
    "product_ad": "showcase",
    "cinematic_scene": "ambient",
    "educational_explainer": "explain",
    "social_media_ad": "showcase",
    "stock_footage": "ambient",
    "real_estate_video": "showcase",
    "app_demo": "demo",
    "music_video": "music",
    "creator_short": "narrative",
    "brand_campaign": "branding",
}


def classify_intent(intent_text: str, use_case: str) -> str:
    """Return one of {showcase, explain, ambient, action, demo, narrative,
    branding, music} from the free-text `intent_text` field. Falls back to a
    per-`use_case` default when `intent_text` is empty / missing, then to
    `showcase` for anything unrecognised.

    Deterministic: first-match-wins on a fixed rules table, no regex.
    """
    text = (intent_text or "").lower()
    if text.strip():
        for label, keywords in _INTENT_RULES:
            for kw in keywords:
                if kw in text:
                    return label
        return "showcase"
    # Empty intent_text → per-use_case default.
    return _USE_CASE_DEFAULT_INTENT.get(use_case, "showcase")


# ---------------------------------------------------------------------------
# IO helpers — stdlib only.
# ---------------------------------------------------------------------------
def _load_jsonl(path: Path) -> List[Dict[str, Any]]:
    if not path.exists():
        raise SystemExit(f"input file missing: {path}")
    rows: List[Dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as f:
        for n, line in enumerate(f, start=1):
            if not line.strip():
                continue
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError as e:
                raise SystemExit(f"{path}:{n}: invalid JSON: {e}")
    if not rows:
        raise SystemExit(f"input file is empty: {path}")
    return rows


def _iso_now_or_env() -> str:
    """Deterministic-friendly `last_updated`. Matches the v2 scorer's
    `$GLACIER_COMPUTED_AT` override pattern."""
    env = os.environ.get("GLACIER_COMPUTED_AT")
    if env:
        return env
    return datetime.datetime.now(datetime.timezone.utc).isoformat(
        timespec="milliseconds"
    ).replace("+00:00", "Z")


# ---------------------------------------------------------------------------
# Aggregation core. Pure functions so tests can drive them with dicts.
# ---------------------------------------------------------------------------
def _safe_mean(values: Iterable[float]) -> Optional[float]:
    vs = [float(v) for v in values if v is not None]
    if not vs:
        return None
    return sum(vs) / len(vs)


def _pop_variance(values: Iterable[float]) -> Optional[float]:
    vs = [float(v) for v in values if v is not None]
    if len(vs) < 2:
        return None
    m = sum(vs) / len(vs)
    return sum((v - m) ** 2 for v in vs) / len(vs)


def _round_opt(v: Optional[float], n: int = 4) -> Optional[float]:
    if v is None:
        return None
    return round(float(v), n)


def aggregate(
    runs: List[Mapping[str, Any]],
    rewards: List[Mapping[str, Any]],
    prompts: List[Mapping[str, Any]],
    models: List[Mapping[str, Any]],
    last_updated: str,
) -> List[Dict[str, Any]]:
    """Bucket runs by `(model_id, use_case, intent, quality_tier, cost_tier)`
    and emit one `RoutingStats`-shaped dict per non-empty bucket."""
    rewards_by_run: Dict[str, Mapping[str, Any]] = {}
    for r in rewards:
        rid = r.get("run_id")
        if isinstance(rid, str):
            rewards_by_run[rid] = r

    prompts_by_id: Dict[str, Mapping[str, Any]] = {
        p["prompt_id"]: p for p in prompts if isinstance(p.get("prompt_id"), str)
    }
    models_by_id: Dict[str, Mapping[str, Any]] = {
        m["model_id"]: m for m in models if isinstance(m.get("model_id"), str)
    }

    # Bucket key -> list of (run_dict, reward_dict_or_None, prompt_dict_or_None).
    buckets: Dict[
        Tuple[str, str, str, str, str],
        List[Tuple[Mapping[str, Any], Optional[Mapping[str, Any]], Mapping[str, Any]]],
    ] = {}
    for run in runs:
        run_id = run.get("run_id")
        model_id = run.get("model_id")
        prompt_id = run.get("prompt_id")
        if not isinstance(run_id, str) or not isinstance(model_id, str):
            continue
        if not isinstance(prompt_id, str):
            continue
        prompt = prompts_by_id.get(prompt_id)
        if prompt is None:
            continue
        use_case = str(prompt.get("use_case", "")) or "general"
        intent_text = str(run.get("intent", "") or "")
        intent = classify_intent(intent_text, use_case)
        model = models_by_id.get(model_id)
        quality_tier = str(model.get("quality_tier", "")) if model else ""
        cost_tier = str(model.get("cost_tier", "")) if model else ""
        if not quality_tier:
            quality_tier = "medium"
        if not cost_tier:
            cost_tier = "medium"
        key = (model_id, use_case, intent, quality_tier, cost_tier)
        buckets.setdefault(key, []).append((run, rewards_by_run.get(run_id), prompt))

    out: List[Dict[str, Any]] = []
    for key in sorted(buckets.keys()):
        model_id, use_case, intent, quality_tier, cost_tier = key
        entries = buckets[key]
        model = models_by_id.get(model_id, {})

        sample_count = len(entries)
        # Scored = those with a reward row carrying a reward score.
        scored_rewards: List[float] = []
        user_sats: List[float] = []
        prompt_adhs: List[float] = []
        visuals: List[float] = []
        motions: List[float] = []
        safetys: List[float] = []
        costs: List[float] = []
        latencies: List[float] = []
        successes = 0

        for run, reward, _prompt in entries:
            if str(run.get("outcome", "")).lower() == "success":
                successes += 1
            c = run.get("cost")
            if isinstance(c, (int, float)):
                costs.append(float(c))
            l = run.get("latency_ms")
            if isinstance(l, (int, float)):
                latencies.append(float(l))
            if reward is None:
                continue
            r_total = reward.get("total_reward")
            if r_total is None:
                r_total = reward.get("reward")
            if isinstance(r_total, (int, float)):
                scored_rewards.append(float(r_total))
            for src_key, dst in (
                ("user_satisfaction_score", user_sats),
                ("prompt_adherence_score", prompt_adhs),
                ("visual_quality_score", visuals),
                ("motion_quality_score", motions),
                ("safety_score", safetys),
            ):
                v = reward.get(src_key)
                if isinstance(v, (int, float)):
                    dst.append(float(v))

        count = len(scored_rewards)
        avg_reward = _round_opt(_safe_mean(scored_rewards))
        variance = _round_opt(_pop_variance(scored_rewards))
        success_rate = _round_opt(successes / sample_count if sample_count else None)

        row: Dict[str, Any] = {
            "schema_version": SCHEMA_VERSION,
            "model_id": model_id,
            "use_case": use_case,
            "avg_reward": avg_reward,
            "count": count,
            "variance": variance,
            "recent_window_mean": None,
            "baseline_window_mean": None,
            "drift_score": None,
            "base_cost": float(model.get("base_cost", 0.0) or 0.0),
            "base_latency_ms": float(model.get("base_latency_ms", 0.0) or 0.0),
            "base_quality": float(model.get("base_quality", 0.0) or 0.0),
            "base_reliability": float(model.get("base_reliability", 0.0) or 0.0),
            "name": str(model.get("name", model_id)),
            "updated_at": last_updated,
            # v2 fields
            "intent": intent,
            "quality_tier": quality_tier,
            "cost_tier": cost_tier,
            "avg_cost": _round_opt(_safe_mean(costs), 4),
            "avg_latency_ms": _round_opt(_safe_mean(latencies), 4),
            "success_rate": success_rate,
            "sample_count": sample_count,
            "user_satisfaction_avg": _round_opt(_safe_mean(user_sats)),
            "prompt_adherence_avg": _round_opt(_safe_mean(prompt_adhs)),
            "visual_quality_avg": _round_opt(_safe_mean(visuals)),
            "motion_quality_avg": _round_opt(_safe_mean(motions)),
            "safety_avg": _round_opt(_safe_mean(safetys)),
            "last_updated": last_updated,
        }
        # Drop None for count<2 variance (mirrors the schema's cross-field rule).
        if count < 2:
            row["variance"] = None
        # When count == 0, avg_reward must be None per schema invariant.
        if count == 0:
            row["avg_reward"] = None
        out.append(row)

    return out


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------
def _parse_args(argv: Optional[List[str]] = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(prog="aggregate_routing_stats.py")
    p.add_argument("--runs", required=True, type=Path)
    p.add_argument("--rewards", required=True, type=Path)
    p.add_argument("--prompts", required=True, type=Path)
    p.add_argument("--models", required=True, type=Path)
    p.add_argument("--out", required=True, type=Path)
    return p.parse_args(argv)


def main(argv: Optional[List[str]] = None) -> int:
    args = _parse_args(argv)
    runs = _load_jsonl(args.runs)
    rewards = _load_jsonl(args.rewards)
    prompts = _load_jsonl(args.prompts)
    models = _load_jsonl(args.models)

    last_updated = _iso_now_or_env()
    rows = aggregate(runs, rewards, prompts, models, last_updated)
    if not rows:
        print("ERROR: aggregated zero rows; inputs likely mismatched", file=sys.stderr)
        return 4

    args.out.parent.mkdir(parents=True, exist_ok=True)
    with args.out.open("w", encoding="utf-8") as f:
        for row in rows:
            f.write(json.dumps(row) + "\n")

    # Summary stats.
    models_seen = sorted({r["model_id"] for r in rows})
    use_cases_seen = sorted({r["use_case"] for r in rows})
    intents_seen = sorted({r["intent"] for r in rows if r.get("intent")})
    # top-by-reward
    by_model_reward: Dict[str, Tuple[float, int]] = {}
    for r in rows:
        ar = r.get("avg_reward")
        cnt = r.get("count", 0) or 0
        if ar is None:
            continue
        sums, samples = by_model_reward.get(r["model_id"], (0.0, 0))
        # Weight by scored count so larger buckets dominate.
        by_model_reward[r["model_id"]] = (sums + ar * cnt, samples + cnt)
    top = ""
    if by_model_reward:
        rankings = sorted(
            (
                (m, (s / n) if n else 0.0, n)
                for m, (s, n) in by_model_reward.items()
                if n > 0
            ),
            key=lambda x: (-x[1], x[0]),
        )
        if rankings:
            m, avg, n = rankings[0]
            top = f"top-by-reward: {m}: {avg:.4f} ({n} samples)"

    print(
        "aggregated {n} rows over {b} buckets; "
        "covered {k} models x {u} use_cases x {i} intents; {t}".format(
            n=len(rows),
            b=len(rows),
            k=len(models_seen),
            u=len(use_cases_seen),
            i=len(intents_seen),
            t=top,
        )
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
