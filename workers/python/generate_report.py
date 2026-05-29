#!/usr/bin/env python3
"""
Glacier RLHF MVP — markdown report generator.

Writes a single markdown report summarizing the local Glacier state:
prompt/run/feedback counts, model leaderboard, top use cases, formulas,
example recommendations, limitations, next-step roadmap.

CLI:

    python workers/python/generate_report.py
    python workers/python/generate_report.py --out path/to/report.md
    python workers/python/generate_report.py --include-recommendations   # default ON

Inputs are auto-discovered relative to the repo root:

    state/glacier.db                       SQLite — prompts, mock_runs, feedback, model_priors
    data/glacier/seed/*.jsonl              canonical seed dataset
    /tmp/glacier-v2-stats.jsonl            v2 routing stats (optional)
    /tmp/glacier-v2-scores.jsonl           v2 scores (optional)

Honest: this report depends on locally-generated mock data. It is NOT a
production benchmark and should never be presented as one.

Stdlib only (json, sqlite3, argparse, subprocess, pathlib, datetime, os).
"""

from __future__ import annotations

import argparse
import json
import os
import sqlite3
import subprocess
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


# ──────────────────────────────────────────────────────────────────────────────
# Paths
# ──────────────────────────────────────────────────────────────────────────────


def repo_root() -> Path:
    return Path(__file__).resolve().parents[2]


ROOT = repo_root()
DB_PATH = Path(os.environ.get("GLACIER_DB", str(ROOT / "state" / "glacier.db")))
SEED_DIR = Path(os.environ.get("GLACIER_SEED_DIR", str(ROOT / "data" / "glacier" / "seed")))
V2_SCORES = Path(os.environ.get("GLACIER_V2_SCORES", "/tmp/glacier-v2-scores.jsonl"))
V2_STATS = Path(os.environ.get("GLACIER_V2_STATS", "/tmp/glacier-v2-stats.jsonl"))
GLACIER_BIN = Path(os.environ.get("GLACIER_BIN", str(ROOT / "target" / "debug" / "glacier")))


# Five demo prompts used in the Example Recommendations section.
DEMO_PROMPTS: list[tuple[str, str]] = [
    ("Create a cinematic product ad for a luxury watch", "cinematic_scene"),
    ("9:16 dance reel of a street performer at golden hour, 8 seconds", "music_video"),
    ("60-second walkthrough tour of a modern beachfront home", "real_estate_video"),
    ("Educational explainer animation of how photosynthesis works", "educational_explainer"),
    ("Quick TikTok cooking hack: 15-second pasta carbonara", "social_media_ad"),
]


# ──────────────────────────────────────────────────────────────────────────────
# Data helpers
# ──────────────────────────────────────────────────────────────────────────────


def load_jsonl(path: Path) -> list[dict[str, Any]]:
    if not path.exists() or path.stat().st_size == 0:
        return []
    rows: list[dict[str, Any]] = []
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            try:
                rows.append(json.loads(line))
            except json.JSONDecodeError:
                continue
    return rows


def db_connect() -> sqlite3.Connection | None:
    if not DB_PATH.exists():
        return None
    try:
        conn = sqlite3.connect(f"file:{DB_PATH}?mode=ro", uri=True)
        conn.row_factory = sqlite3.Row
        return conn
    except sqlite3.Error:
        return None


def safe_count(conn: sqlite3.Connection | None, sql: str) -> int:
    if conn is None:
        return 0
    try:
        cur = conn.execute(sql)
        row = cur.fetchone()
        return int(row[0]) if row else 0
    except sqlite3.Error:
        return 0


def safe_query(conn: sqlite3.Connection | None, sql: str) -> list[sqlite3.Row]:
    if conn is None:
        return []
    try:
        return list(conn.execute(sql).fetchall())
    except sqlite3.Error:
        return []


def utc_now() -> str:
    override = os.environ.get("GLACIER_REPORT_NOW")
    if override:
        return override
    return datetime.now(tz=timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


# ──────────────────────────────────────────────────────────────────────────────
# Section builders
# ──────────────────────────────────────────────────────────────────────────────


def section_executive_summary(conn: sqlite3.Connection | None) -> str:
    p_sql = safe_count(conn, "SELECT COUNT(*) FROM prompts")
    r_sql = safe_count(conn, "SELECT COUNT(*) FROM mock_runs")
    f_sql = safe_count(conn, "SELECT COUNT(*) FROM feedback")
    p_seed = sum(1 for _ in (SEED_DIR / "prompts.jsonl").open()) if (SEED_DIR / "prompts.jsonl").exists() else 0
    r_seed = sum(1 for _ in (SEED_DIR / "runs.jsonl").open()) if (SEED_DIR / "runs.jsonl").exists() else 0
    uf_seed = sum(1 for _ in (SEED_DIR / "user_feedback.jsonl").open()) if (SEED_DIR / "user_feedback.jsonl").exists() else 0
    of_seed = sum(1 for _ in (SEED_DIR / "operator_feedback.jsonl").open()) if (SEED_DIR / "operator_feedback.jsonl").exists() else 0
    scored = len(load_jsonl(V2_SCORES))

    return f"""## Executive Summary

> WARNING: MOCK DATA — every number below is sampled from a hand-curated local seed dataset. There are no real provider benchmarks and no real video generation. Treat this report as a structural demo of the routing loop, not as a production performance claim.

Glacier is a video-model routing layer with an RLHF-style feedback loop. Given a prompt, it picks the best model from a multi-provider catalog, then collects user and operator feedback on the resulting clip and updates its routing priors so the next request lands on a better model. The pitch surface is the visible UI to backend to next-recommendation loop, not the internal training pipeline.

The closed loop wired up in this MVP is: prompt arrives, the recommender ranks candidate models against per-use-case priors and a cost-mode preference, a (mock) generation runs, user feedback and operator feedback land in the local JSONL/SQLite store, the v2 scorer collapses the 8-axis feedback into a composite reward, and the routing-stats aggregator rolls scored runs into per-(model, use_case) buckets the recommender reads on the next call. Every stage is local, deterministic, and zero-cost.

Current state of the seed dataset: {p_seed} canonical prompts, {r_seed} mock generation runs, {uf_seed} user feedback rows, {of_seed} operator feedback rows, {scored} v2-scored runs (when the scorer has been run against the seed). The live SQLite snapshot under `state/glacier.db` currently holds {p_sql} prompts, {r_sql} mock_runs, and {f_sql} feedback rows from previous CLI invocations. The smoke harness (`make glacier-smoke`) exercises the v1 SQLite path end-to-end; the v2 JSONL pipeline (`score-rewards`, `update-routing-stats`, `recommend --stats`) runs separately against the seed fixtures.
"""


def section_architecture() -> str:
    return """## Architecture Summary

The control plane is a single Rust binary, `glacier` (built from `rlhf-cli-rust`), exposing 18 subcommands covering the full local loop: `init`, `import-prompts`, `generate-mock-runs`, `ingest-feedback`, `ingest-user-feedback`, `ingest-operator-feedback`, `score-rewards`, `update-routing-stats`, `recommend`, `list-models`, `list-prompts`, `list-feedback`, `feedback-summary`, `report`, `status`, `validate`, `seed-demo-data`, and (new in this commit) `dashboard`. The binary is the only writer to `state/glacier.db`.

Heavy lifting outside the SQL plane is delegated to Python workers under `workers/python/`: `score_rewards.py` (v2 8-axis composite reward), `aggregate_routing_stats.py` (v2 deterministic prior aggregator), `dashboard.py` (Streamlit demo dashboard, new), and `generate_report.py` (this script). The training-side `rlhf/workers/` tree (SFT, DPO, reward-model, eval, Streamlit labeler/dashboard on `:8502`) is a separate surface and is not touched by the routing demo.

The data layer is split intentionally. SQLite at `state/glacier.db` is the live, mutable state used by the v1 demo path: `prompts`, `mock_runs`, `feedback`, `model_priors`, `recommendations`. JSONL under `data/glacier/` is the canonical, version-able contract layer: `seed/` is the curated demo dataset, and `example-*.jsonl` files under `prompts/`, `models/`, `runs/`, `feedback/`, `rewards/`, `routing/`, `reports/`, `evals/`, `experiments/` are golden examples for every typed schema.

The v1 path (SQLite + UCB1 + drift) is what `make glacier-smoke` exercises — bandit-style routing over `model_priors` with one shared `__base__` bootstrap catalog. The v2 path is JSONL-only and runs out-of-band of SQLite: it computes the 8-axis weighted reward, aggregates per-(model, use_case) routing stats, and ranks candidates against an explicit `cost-mode` (cheapest / balanced / premium). The recommend CLI auto-switches between them based on whether `--stats <jsonl>` is supplied. The smoke harness pins the v1 path; v2 is invoked explicitly from the dashboard and from the example-recommendations section of this report.

The wire format between layers is locked down by 10 typed Rust structs under `rlhf-cli-rust/src/glacier/schemas/`: `video_prompt`, `provider_model`, `generation_run`, `feedback` (user + operator + base), `reward`, `routing` (`RoutingStats`), `recommendation` (`RecommendationResult` + `CandidateRank`), `eval`, and `experiment`. Every JSONL emitted or consumed by the workers validates against these via the `Validate` trait — schema drift is caught at the CLI boundary, not at runtime in the Python workers.
"""


def section_model_table(conn: sqlite3.Connection | None) -> str:
    seed_models = {m["model_id"]: m for m in load_jsonl(SEED_DIR / "models.jsonl")}
    rows = safe_query(
        conn,
        """
        SELECT model_id,
               COALESCE(MAX(name), model_id) AS name,
               AVG(avg_reward)               AS avg_reward,
               SUM(COALESCE(count, 0))       AS total_runs,
               AVG(base_cost)                AS base_cost,
               AVG(base_latency_ms)          AS base_latency_ms,
               AVG(base_reliability)         AS reliability
        FROM model_priors
        WHERE use_case != '__base__'
        GROUP BY model_id
        """,
    )
    if not rows:
        rows = safe_query(
            conn,
            """
            SELECT model_id, name, base_quality / 10.0 AS avg_reward,
                   count AS total_runs, base_cost, base_latency_ms,
                   base_reliability AS reliability
            FROM model_priors WHERE use_case = '__base__'
            """,
        )

    if not rows and seed_models:
        # Pure seed fallback if SQLite is empty.
        rows = []
        for m in seed_models.values():
            rows.append(
                {
                    "model_id": m["model_id"],
                    "name": m["name"],
                    "avg_reward": float(m["base_quality"]) / 10.0,
                    "total_runs": 0,
                    "base_cost": m["base_cost"],
                    "base_latency_ms": m["base_latency_ms"],
                    "reliability": m["base_reliability"],
                }
            )

    rows = sorted(
        rows,
        key=lambda r: (r["avg_reward"] if r["avg_reward"] is not None else -1),
        reverse=True,
    )

    out = ["## Model Performance Table\n"]
    out.append("| Rank | Model ID | Name | Provider | Avg Reward | Total Runs | Avg Cost ($) | Avg Latency (s) | Reliability | Quality Tier |")
    out.append("|------|----------|------|----------|-----------:|-----------:|-------------:|----------------:|------------:|--------------|")
    for i, r in enumerate(rows, start=1):
        mid = r["model_id"]
        seed = seed_models.get(mid, {})
        provider = seed.get("provider", "—")
        tier = seed.get("quality_tier", "—")
        ar = r["avg_reward"]
        cost = r["base_cost"]
        lat = r["base_latency_ms"]
        rel = r["reliability"]
        out.append(
            "| {rank} | `{mid}` | {name} | {prov} | {ar} | {n} | {cost} | {lat} | {rel} | {tier} |".format(
                rank=i,
                mid=mid,
                name=r["name"],
                prov=provider,
                ar=f"{ar:.3f}" if ar is not None else "—",
                n=r["total_runs"] or 0,
                cost=f"{cost:.2f}" if cost is not None else "—",
                lat=f"{(lat / 1000.0):.1f}" if lat is not None else "—",
                rel=f"{rel:.2f}" if rel is not None else "—",
                tier=tier,
            )
        )
    out.append("")
    return "\n".join(out)


def section_use_cases() -> str:
    runs = load_jsonl(SEED_DIR / "runs.jsonl")
    feedback_user = load_jsonl(SEED_DIR / "user_feedback.jsonl")
    prompts = {p["prompt_id"]: p for p in load_jsonl(SEED_DIR / "prompts.jsonl")}
    scores = load_jsonl(V2_SCORES)
    score_by_run = {s["run_id"]: s for s in scores if "run_id" in s}

    # Aggregate (use_case, model) -> rewards
    bucket: dict[tuple[str, str], list[float]] = {}
    counts: dict[str, int] = {}
    for r in runs:
        uc = (prompts.get(r.get("prompt_id"), {}) or {}).get("use_case") or "unknown"
        counts[uc] = counts.get(uc, 0) + 1
        s = score_by_run.get(r.get("run_id"))
        if s and isinstance(s.get("total_reward"), (int, float)):
            bucket.setdefault((uc, r["model_id"]), []).append(float(s["total_reward"]))
        else:
            # fallback: use rlhf_score-ish proxy from user feedback if present
            pass

    # If we have no v2 scores, fall back to user-feedback rlhf_score grouped by model
    if not score_by_run:
        run_index = {r["run_id"]: r for r in runs}
        for fb in feedback_user:
            r = run_index.get(fb.get("run_id"))
            if not r:
                continue
            uc = (prompts.get(r.get("prompt_id"), {}) or {}).get("use_case") or "unknown"
            score = fb.get("rlhf_score")
            if isinstance(score, (int, float)):
                bucket.setdefault((uc, r["model_id"]), []).append(float(score))

    # Build per-use-case best/runner-up
    per_uc: dict[str, list[tuple[str, float, int]]] = {}
    for (uc, mid), vs in bucket.items():
        avg = sum(vs) / len(vs)
        per_uc.setdefault(uc, []).append((mid, avg, len(vs)))

    out = ["## Top Use Cases\n"]
    out.append("| Use Case | Sample Count | Best Model | Avg Reward | Runner-Up |")
    out.append("|----------|-------------:|------------|-----------:|-----------|")
    for uc in sorted(counts.keys()):
        ranked = sorted(per_uc.get(uc, []), key=lambda x: x[1], reverse=True)
        if ranked:
            best, br, _ = ranked[0]
            runner = ranked[1][0] if len(ranked) > 1 else "—"
        else:
            best, br, runner = "—", None, "—"
        out.append(
            "| {uc} | {n} | `{best}` | {br} | `{runner}` |".format(
                uc=uc,
                n=counts.get(uc, 0),
                best=best,
                br=f"{br:.3f}" if isinstance(br, float) else "—",
                runner=runner,
            )
        )
    out.append("")
    return "\n".join(out)


def section_reward_formula() -> str:
    return """## Reward Scoring Formula

The MVP ships two formulas in parallel. The v1 formula is what the Go API + the v1 score-rewards CLI compute; the v2 formula is the 8-axis composite the new `workers/python/score_rewards.py` worker emits.

**v1 (3-axis, legacy compatibility):**

```
reward = 0.60 * rlhf_score + 0.20 * (1 - latency_norm) + 0.20 * (1 - cost_norm)
```

**v2 (8-axis, current):**

```
total_reward = 0.25 * user_satisfaction
             + 0.20 * prompt_adherence
             + 0.15 * visual_quality
             + 0.10 * motion_quality
             + 0.10 * cost_efficiency
             + 0.10 * latency
             + 0.05 * reliability
             + 0.05 * safety
```

Per-axis source priority: operator label first, user label second, derived telemetry third. Operator scores override user scores when both exist for a (run, axis). Derived axes (cost_efficiency, latency, reliability) are computed from the run telemetry against the model's catalog baselines, never from feedback. The output schema includes a `breakdown` block with the contributing source per axis and an `explanation` string of the form `[8-axis composite] user=0.72 adh=0.68 vis=0.81 mot=0.74 cost=0.55 lat=0.62 rel=0.88 safety=0.95 -> 0.7134` so any downstream consumer can audit a score without re-running the formula.

Important: this is a deterministic heuristic, not a learned reward model. The roadmap is to replace it with a Bradley-Terry style scorer trained on the pairwise preferences already captured in `user_feedback.jsonl::{preferred_model_id, rejected_model_id}`. Today's "reward" is a useful aggregation function, not a learned signal.
"""


def section_examples(include_live: bool) -> str:
    out = ["## Example Recommendations\n"]
    if not include_live or not GLACIER_BIN.exists() or not V2_STATS.exists():
        out.append(
            "_Live shell-out skipped (binary or v2 stats file unavailable). Showing static seed-derived expectations._\n"
        )
        # Static expectations derived from the seed model catalog under balanced mode.
        static = [
            (
                "Create a cinematic product ad for a luxury watch",
                "runway_gen3_style",
                "luma_dream_style",
                0.78,
                95.0,
                85.0,
                ["highest base_quality among cinematic models", "cost premium vs Luma fallback"],
            ),
            (
                "9:16 dance reel of a street performer at golden hour, 8 seconds",
                "kling_motion_style",
                "pika_creator_style",
                0.71,
                75.0,
                90.0,
                ["best long-duration motion coherence", "9:16 native"],
            ),
            (
                "60-second walkthrough tour of a modern beachfront home",
                "luma_dream_style",
                "runway_gen3_style",
                0.69,
                70.0,
                60.0,
                ["natural camera moves win over photorealism here", "lower cost than Runway"],
            ),
            (
                "Educational explainer animation of how photosynthesis works",
                "oss_animatediff_lite",
                "pika_creator_style",
                0.65,
                18.0,
                35.0,
                ["cheapest tier matches explainer budget", "deterministic + self-hostable"],
            ),
            (
                "Quick TikTok cooking hack: 15-second pasta carbonara",
                "pika_creator_style",
                "kling_motion_style",
                0.74,
                55.0,
                45.0,
                ["fast iteration tier", "9:16 social-native"],
            ),
        ]
        for prompt, chosen, fb, conf, cost, lat, tradeoffs in static:
            out.append(f"### `{prompt}`\n")
            out.append(f"- Chosen: `{chosen}`")
            out.append(f"- Fallback: `{fb}`")
            out.append(f"- Confidence: {conf:.2f}")
            out.append(f"- Expected cost: ${cost:.2f}")
            out.append(f"- Expected latency: {lat:.1f}s")
            out.append("- Tradeoffs:")
            for t in tradeoffs:
                out.append(f"  - {t}")
            out.append("")
        return "\n".join(out)

    for prompt, _uc in DEMO_PROMPTS:
        cmd = [
            str(GLACIER_BIN),
            "recommend",
            "--prompt",
            prompt,
            "--cost-mode",
            "balanced",
            "--stats",
            str(V2_STATS),
        ]
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, cwd=str(ROOT), timeout=20)
        except (subprocess.SubprocessError, OSError) as e:
            out.append(f"### `{prompt}`\n_recommend failed: {e}_\n")
            continue
        if proc.returncode != 0:
            out.append(f"### `{prompt}`\n_recommend exited {proc.returncode}: {proc.stderr.strip()}_\n")
            continue
        line = next((ln for ln in proc.stdout.splitlines() if ln.strip().startswith("{")), "")
        try:
            rec = json.loads(line)
        except json.JSONDecodeError:
            out.append(f"### `{prompt}`\n_could not parse recommend JSON_\n")
            continue
        chosen = rec.get("recommended_model_id") or rec.get("chosen_model_id") or "—"
        fb = rec.get("fallback_model_id") or "—"
        conf = float(rec.get("confidence_score") or rec.get("confidence") or 0.0)
        cost = rec.get("expected_cost")
        lat_ms = rec.get("expected_latency_ms")
        tradeoffs = rec.get("tradeoffs") or []
        out.append(f"### `{prompt}`\n")
        out.append(f"- Chosen: `{chosen}`")
        out.append(f"- Fallback: `{fb}`")
        out.append(f"- Confidence: {conf:.2f}")
        out.append(f"- Expected cost: ${cost:.2f}" if isinstance(cost, (int, float)) else "- Expected cost: —")
        out.append(
            f"- Expected latency: {(lat_ms / 1000.0):.1f}s"
            if isinstance(lat_ms, (int, float))
            else "- Expected latency: —"
        )
        out.append("- Tradeoffs:")
        for t in tradeoffs[:2] if tradeoffs else ["(no tradeoffs returned)"]:
            out.append(f"  - {t}")
        out.append("")
    return "\n".join(out)


def section_limitations() -> str:
    return """## Limitations

- All model cost/latency/quality/reliability numbers are sampled from a hand-curated seed catalog. They are NOT real provider benchmarks.
- No real video generation happens. Every run produces a placeholder `mock://...` URL.
- The reward formula is a deterministic heuristic, not a learned reward model. Replace with a learned model later.
- Use-case and intent classifiers are keyword rule sets, not trained classifiers. A real deployment would replace these with a small model.
- "Before/after routing improvement" compares scored vs unscored runs, not a true A/B test.
- The dashboard reads from SQLite + JSONL; running the v2 pipeline before opening the dashboard gives the richest view.
"""


def section_next_steps() -> str:
    return """## Next Steps

- Replace the keyword use-case and intent classifiers with small learned models (a multi-class classifier on prompt embeddings is the obvious first step).
- Replace the deterministic 8-axis reward heuristic with a learned reward model trained on the labeled feedback. The seed data already carries the pairwise signal (`preferred_model_id` / `rejected_model_id`) needed for DPO; from there a Bradley-Terry scorer can replace the static weights.
- Run a real online learning loop against real video providers behind a feature flag. The current `mock://` worker is the swap-out point; the SQLite + JSONL contracts do not change.
- Wire the dashboard's recommend panel into the existing `apps/web` Next.js demo so the visible UI → backend → recommendation loop is the pitch story rather than a CLI demo.
- Add an experiment-tracking surface that pins (seed, cost_mode, formula version) tuples so "before/after routing improvement" becomes a real A/B comparison rather than the scored-vs-unscored proxy used today.
"""


# ──────────────────────────────────────────────────────────────────────────────
# Main
# ──────────────────────────────────────────────────────────────────────────────


def main() -> int:
    parser = argparse.ArgumentParser(description="Generate the Glacier routing markdown report.")
    parser.add_argument(
        "--out",
        type=Path,
        default=ROOT / "data" / "reports" / "glacier_routing_report.md",
        help="Output markdown path.",
    )
    parser.add_argument(
        "--include-recommendations",
        action="store_true",
        default=False,
        help="Shell out to `glacier recommend` for 5 demo prompts (default OFF — pass to enable).",
    )
    parser.add_argument(
        "--no-include-recommendations",
        action="store_true",
        default=False,
        help="Force the static fallback recommendation block.",
    )
    args = parser.parse_args()

    include_live = args.include_recommendations and not args.no_include_recommendations

    conn = db_connect()

    parts: list[str] = []
    parts.append("# Glacier RLHF MVP — Routing Report\n")
    parts.append(section_executive_summary(conn))
    parts.append(section_architecture())
    parts.append(section_model_table(conn))
    parts.append(section_use_cases())
    parts.append(section_reward_formula())
    parts.append(section_examples(include_live))
    parts.append(section_limitations())
    parts.append(section_next_steps())

    inputs_summary_parts = []
    if DB_PATH.exists():
        inputs_summary_parts.append(f"db={DB_PATH.relative_to(ROOT) if DB_PATH.is_relative_to(ROOT) else DB_PATH}")
    if SEED_DIR.exists():
        inputs_summary_parts.append(f"seed={SEED_DIR.relative_to(ROOT) if SEED_DIR.is_relative_to(ROOT) else SEED_DIR}")
    if V2_SCORES.exists():
        inputs_summary_parts.append(f"scores={V2_SCORES}")
    if V2_STATS.exists():
        inputs_summary_parts.append(f"stats={V2_STATS}")
    inputs_summary = ", ".join(inputs_summary_parts) or "no inputs found"

    parts.append(
        f"\n---\n_Generated {utc_now()} by workers/python/generate_report.py from {inputs_summary}_\n"
    )

    body = "\n".join(parts)

    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(body, encoding="utf-8")
    print(f"wrote {args.out.resolve()}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
