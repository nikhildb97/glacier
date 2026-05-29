"""Glacier reward scorer.

Invoked by the `glacier score-rewards` Rust launcher:

    python -m rlhf.workers.glacier.score \
        --run-id <ulid> --config <yaml> --artifact-dir <dir>

Contract (per /Users/Glacier/Developer/glacier/CLAUDE.md):

- This worker opens `state/glacier.db` in **read-only** mode to join
  feedback x mock_runs x prompts. It MUST NOT INSERT/UPDATE any SQLite row.
- It emits one `reward` event per scored row to `<artifact_dir>/events.jsonl`
  via the shared `EventEmitter` from `rlhf.workers.common`.
- The Rust launcher reads the events file after exit and is the sole writer
  to the `mock_runs.reward` column.

Reward formula (port from
`apps/api-go/cmd/api/routing_feedback.go::ComputeRoutingReward`, lines ~290-330):

    reward = 0.60 * rlhf_comp + 0.20 * latency_comp + 0.20 * cost_comp

Per-use_case min-max normalization is used for the latency / cost components:

    norm   = (x - min) / max(max - min, 1.0), clamped to [0, 1]
    comp   = 1.0 - norm                       # lower is better -> higher comp
    if the use_case has only one scored row, comp = 0.70
       (matches Go's "unknown -> 0.70" default for degenerate normalization)

`rlhf_comp` source preference:

    1. feedback.rlhf_score (already in [0, 1] from Step 5)
    2. derive from rating:  (rating - 1) / 4.0   # 1 -> 0.0, 5 -> 1.0
    3. neither -> emit a `log`, skip the row (no `reward` event)

Determinism: pure function of (rlhf_score, rating, latency_ms, cost, use_case).
No timestamps, no randomness. Re-running produces bit-identical outputs.

Only stdlib + sqlite3 + PyYAML are imported. No numpy / torch.
"""
from __future__ import annotations

import sqlite3
import sys
from pathlib import Path
from typing import Optional

from rlhf.workers.common import EventEmitter, WorkerArgs, load_config


# Reward composite weights — must match Go constants
# (rewardWeightFeedback, rewardWeightLatency, rewardWeightCost).
_W_RLHF = 0.60
_W_LAT = 0.20
_W_COST = 0.20

# Default component value when normalization is degenerate (single row in
# a use_case). Matches the Go "unknown -> 0.70" fallback for missing fields.
_DEGEN_COMP = 0.70


def _open_ro(db_path: Path) -> sqlite3.Connection:
    uri = f"file:{db_path}?mode=ro"
    return sqlite3.connect(uri, uri=True)


def _clamp(v: float, lo: float, hi: float) -> float:
    if v < lo:
        return lo
    if v > hi:
        return hi
    return v


def _rlhf_comp(rlhf_score: Optional[float], rating: Optional[int]) -> Optional[float]:
    """Return rlhf component in [0, 1] or None if the row should be skipped."""
    if rlhf_score is not None:
        return float(rlhf_score)
    if rating is not None:
        return (float(rating) - 1.0) / 4.0
    return None


def _norm_comp(value: float, lo: float, hi: float) -> float:
    """Per-use_case min-max normalization, inverted so lower -> higher comp."""
    span = hi - lo
    if span < 1.0:
        span = 1.0
    norm = _clamp((value - lo) / span, 0.0, 1.0)
    return 1.0 - norm


def main() -> int:
    args = WorkerArgs.parse()
    cfg = load_config(args.config_path)
    db_path = cfg.get("db_path")
    if not db_path:
        print("[score] config missing db_path", file=sys.stderr)
        return 2

    events_path = args.artifact_dir / "events.jsonl"
    em = EventEmitter(events_path)
    try:
        em.emit(
            "start",
            run_id=args.run_id,
            worker="glacier_score",
            config=str(args.config_path),
        )
        em.log(f"db_path={db_path}")

        conn = _open_ro(Path(db_path))
        try:
            cur = conn.execute(
                "SELECT f.run_id, f.rlhf_score, f.rating, "
                "       mr.cost, mr.latency_ms, p.use_case "
                "FROM feedback f "
                "JOIN mock_runs mr ON f.run_id = mr.run_id "
                "JOIN prompts p ON mr.prompt_id = p.id"
            )
            rows = cur.fetchall()
        finally:
            conn.close()

        # First pass: bucket rows by use_case so we can compute per-bucket
        # min-max for latency and cost across scoreable rows only.
        # "Scoreable" = has either rlhf_score or rating; otherwise the row
        # is dropped from normalization too (so a non-scored outlier never
        # widens the span for the scored peers).
        scoreable: list[dict] = []
        skipped_no_signal = 0
        for run_id, rlhf_score, rating, cost, latency_ms, use_case in rows:
            comp = _rlhf_comp(rlhf_score, rating)
            if comp is None:
                em.log(
                    f"skip run_id={run_id}: no rlhf_score and no rating",
                    level="warn",
                )
                skipped_no_signal += 1
                continue
            scoreable.append(
                {
                    "run_id": run_id,
                    "rlhf_comp": comp,
                    "cost": float(cost),
                    "latency_ms": float(latency_ms),
                    "use_case": use_case or "__unknown__",
                }
            )

        buckets: dict[str, list[dict]] = {}
        for row in scoreable:
            buckets.setdefault(row["use_case"], []).append(row)

        bucket_stats: dict[str, dict] = {}
        for uc, items in buckets.items():
            lat_vals = [r["latency_ms"] for r in items]
            cost_vals = [r["cost"] for r in items]
            bucket_stats[uc] = {
                "n": len(items),
                "lat_min": min(lat_vals),
                "lat_max": max(lat_vals),
                "cost_min": min(cost_vals),
                "cost_max": max(cost_vals),
            }

        scored = 0
        for row in scoreable:
            stats = bucket_stats[row["use_case"]]
            if stats["n"] <= 1:
                latency_comp = _DEGEN_COMP
                cost_comp = _DEGEN_COMP
            else:
                latency_comp = _norm_comp(
                    row["latency_ms"], stats["lat_min"], stats["lat_max"]
                )
                cost_comp = _norm_comp(
                    row["cost"], stats["cost_min"], stats["cost_max"]
                )

            reward = _clamp(
                _W_RLHF * row["rlhf_comp"]
                + _W_LAT * latency_comp
                + _W_COST * cost_comp,
                0.0,
                1.0,
            )
            em.emit(
                "reward",
                run_id=row["run_id"],
                reward=float(reward),
                rlhf_comp=float(row["rlhf_comp"]),
                latency_comp=float(latency_comp),
                cost_comp=float(cost_comp),
                use_case=row["use_case"],
            )
            scored += 1

        em.metric("rewards_scored", value=float(scored))
        em.emit("end", status="ok", scored=scored, skipped=skipped_no_signal)
    except BaseException as exc:  # noqa: BLE001 — record then re-raise
        em.emit("end", status="failed", error=repr(exc))
        em.close()
        raise
    em.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
