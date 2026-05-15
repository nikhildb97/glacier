#!/usr/bin/env python3
"""
offline_replay.py — Offline policy evaluation for Glacier AI routing.

Reads routing_events + routing_feedback and computes:
  • Overall average reward, RLHF score, success / error rates
  • Reward by model, provider, use_case
  • Model routing distribution
  • Estimated regret  (max candidate final_score − chosen candidate score)
  • IPS estimate      (Inverse Propensity Score, requires propensity_score in
                       adaptive_metadata; skipped when absent)
  • Cost / latency / reward tradeoff per model

Output
  By default: human-readable summary followed by JSON, both on stdout.
  --quiet:    JSON only (useful for piping).
  --out FILE: summary on stdout, JSON written to FILE.

Usage
  python3 db/scripts/offline_replay.py
  python3 db/scripts/offline_replay.py --window-hours 48
  python3 db/scripts/offline_replay.py --out report.json
  python3 db/scripts/offline_replay.py --quiet | jq .overall

  make replay-local
  make replay-local WINDOW_HOURS=168

Requires: pip install psycopg2-binary
DATABASE_URL is read from the environment or the first .env file found at
.env / ../../.env / ../../../.env (same search order as api-go).
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from datetime import datetime, timezone
from pathlib import Path
from typing import Any

try:
    import psycopg2
    import psycopg2.extras
except ImportError:
    sys.exit(
        "psycopg2 not found.\n"
        "Install it with:  pip install psycopg2-binary"
    )


# ── .env loader ───────────────────────────────────────────────────────────────

def load_env(search: tuple[str, ...] = (".env", "../../.env", "../../../.env")) -> None:
    """Load the first .env file found; mirrors api-go's search order."""
    for p in search:
        path = Path(p)
        if not path.exists():
            continue
        for line in path.read_text().splitlines():
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k, _, v = line.partition("=")
            os.environ.setdefault(k.strip(), v.strip().strip('"').strip("'"))
        return


# ── SQL ───────────────────────────────────────────────────────────────────────

# One pass over the data; all signal sources LEFT-joined so rows without
# feedback still contribute to distribution / regret metrics.
FETCH_QUERY = """\
SELECT
    re.request_id,
    re.chosen_model                                                         AS model_id,
    re.chosen_provider                                                      AS provider,
    re.use_case,
    re.candidate_models,
    re.adaptive_metadata,

    (rf.computed_reward ->> 'total_reward')::double precision               AS observed_reward,
    rf.rlhf_score,

    -- success flag: explicit feedback wins; fall back to worker telemetry
    COALESCE(
        rf.query_success::int,
        CASE WHEN re.telemetry ->> 'final_status' = 'succeeded'            THEN 1
             WHEN re.telemetry ->> 'final_status' IN ('failed','retrying') THEN 0
        END
    )                                                                       AS success_flag,

    -- error flag: same precedence
    COALESCE(
        rf.provider_error::int,
        (re.telemetry ->> 'provider_error')::boolean::int
    )                                                                       AS error_flag,

    -- latency: end-to-end feedback preferred over worker-measured
    COALESCE(rf.latency_ms, (re.telemetry ->> 'latency_ms')::double precision)
                                                                            AS latency_ms,
    rf.actual_cost_usd,
    re.created_at

FROM  routing_events re
LEFT JOIN routing_feedback rf ON rf.request_id = re.request_id
WHERE re.created_at >= now() - (%s * interval '1 hour')
  AND re.chosen_model IS NOT NULL
ORDER BY re.created_at
"""


# ── JSONB helpers ─────────────────────────────────────────────────────────────

def _as_dict(v: Any) -> dict | None:
    """Normalise a JSONB column value that may be a dict or a JSON string."""
    if isinstance(v, dict):
        return v
    if isinstance(v, str):
        try:
            parsed = json.loads(v)
            return parsed if isinstance(parsed, dict) else None
        except Exception:
            return None
    return None


def _as_list(v: Any) -> list | None:
    if isinstance(v, list):
        return v
    if isinstance(v, str):
        try:
            parsed = json.loads(v)
            return parsed if isinstance(parsed, list) else None
        except Exception:
            return None
    return None


# ── Statistics ────────────────────────────────────────────────────────────────

def _mean(values: list) -> float | None:
    vs = [v for v in values if v is not None]
    return sum(vs) / len(vs) if vs else None


def _round(v: float | None, ndigits: int) -> float | None:
    return round(v, ndigits) if v is not None else None


def _group_mean(rows: list[dict], key: str, value_key: str) -> dict[str, float | None]:
    groups: dict[str, list] = {}
    for r in rows:
        k = r[key] if r[key] is not None else "(none)"
        groups.setdefault(k, []).append(r[value_key])
    return {k: _round(_mean(vs), 4) for k, vs in sorted(groups.items())}


# ── Core metrics ──────────────────────────────────────────────────────────────

def compute_ips(rows: list[dict]) -> tuple[float | None, int]:
    """
    Inverse Propensity Score estimator.

    Evaluates the greedy exploitation policy by re-weighting observed rewards
    against the behaviour policy's arm-selection probability:

        V_IPS = (1/N) Σ  r_i / π_b(a_i | x_i)

    π_b is stored as adaptive_metadata.propensity_score (BanditSelectionMetadata).
    Returns (ips_value, n_rows_used).  Rows missing either signal are skipped.
    """
    terms: list[float] = []
    for r in rows:
        reward = r["observed_reward"]
        if reward is None:
            continue
        meta = _as_dict(r["adaptive_metadata"])
        if not meta:
            continue
        ps = meta.get("propensity_score")
        if isinstance(ps, (int, float)) and ps > 0:
            terms.append(reward / ps)
    return _round(_mean(terms), 4), len(terms)


def estimate_regret(rows: list[dict]) -> tuple[float | None, int]:
    """
    Proxy regret estimate (routing suboptimality).

    For each event with a parseable candidate list, computes:
        regret_i = max(candidate[j].final_score) − chosen_candidate.final_score

    The chosen candidate is identified via was_selected=true; falls back to
    matching model_slug against chosen_model.  Only rows where both the max
    score and the chosen score are recoverable contribute.

    Returns (mean_regret, n_rows_used).
    """
    regrets: list[float] = []
    for r in rows:
        candidates = _as_list(r["candidate_models"])
        if not candidates:
            continue

        all_scores: list[float] = []
        chosen_score: float | None = None

        for c in candidates:
            if not isinstance(c, dict):
                continue
            # RoutingEventCandidate uses final_score; CandidateScore may use score
            s = c.get("final_score") or c.get("score") or c.get("total_score")
            if not isinstance(s, (int, float)):
                continue
            s = float(s)
            all_scores.append(s)

            if c.get("was_selected") or c.get("selected"):
                chosen_score = s
            elif chosen_score is None:
                slug = c.get("model_slug") or c.get("slug") or c.get("model_id") or ""
                if slug == r["model_id"]:
                    chosen_score = s

        if all_scores and chosen_score is not None:
            regrets.append(max(all_scores) - chosen_score)

    return _round(_mean(regrets), 4), len(regrets)


def model_distribution(rows: list[dict]) -> dict:
    counts: dict[str, int] = {}
    for r in rows:
        k = r["model_id"] or "(none)"
        counts[k] = counts.get(k, 0) + 1
    total = sum(counts.values()) or 1
    return {
        m: {"count": c, "fraction": round(c / total, 4)}
        for m, c in sorted(counts.items(), key=lambda x: -x[1])
    }


def cost_latency_reward_tradeoff(rows: list[dict]) -> dict:
    buckets: dict[str, dict] = {}
    for r in rows:
        m = r["model_id"] or "(none)"
        b = buckets.setdefault(m, {"costs": [], "latencies": [], "rewards": [], "n": 0})
        b["n"] += 1
        if r["actual_cost_usd"] is not None:
            b["costs"].append(float(r["actual_cost_usd"]))
        if r["latency_ms"] is not None:
            b["latencies"].append(float(r["latency_ms"]))
        if r["observed_reward"] is not None:
            b["rewards"].append(float(r["observed_reward"]))
    return {
        m: {
            "avg_reward":     _round(_mean(b["rewards"]),   4),
            "avg_cost_usd":   _round(_mean(b["costs"]),     4),
            "avg_latency_ms": _round(_mean(b["latencies"]), 1),
            "sample_count":   b["n"],
        }
        for m, b in sorted(buckets.items())
    }


# ── Report builder ────────────────────────────────────────────────────────────

def build_report(rows: list[dict], window_hours: int) -> dict:
    rows_with_fb = sum(1 for r in rows if r["observed_reward"] is not None)
    ips_value, ips_n = compute_ips(rows)
    regret_value, regret_n = estimate_regret(rows)

    success_vals = [r["success_flag"] for r in rows if r["success_flag"] is not None]
    error_vals   = [r["error_flag"]   for r in rows if r["error_flag"]   is not None]

    return {
        "meta": {
            "generated_at":         datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
            "window_hours":         window_hours,
            "total_rows":           len(rows),
            "rows_with_feedback":   rows_with_fb,
            "ips_rows":             ips_n,
            "regret_rows":          regret_n,
        },
        "overall": {
            "avg_reward":       _round(_mean([r["observed_reward"] for r in rows]), 4),
            "avg_rlhf_score":   _round(_mean([r["rlhf_score"]      for r in rows]), 4),
            "success_rate":     _round(_mean(success_vals), 4) if success_vals else None,
            "error_rate":       _round(_mean(error_vals),   4) if error_vals   else None,
            "avg_cost_usd":     _round(_mean([r["actual_cost_usd"] for r in rows]), 4),
            "avg_latency_ms":   _round(_mean([r["latency_ms"]      for r in rows]), 1),
            "ips_estimate":     ips_value,
            "estimated_regret": regret_value,
        },
        "reward_by_model":    _group_mean(rows, "model_id", "observed_reward"),
        "reward_by_provider": _group_mean(rows, "provider", "observed_reward"),
        "reward_by_use_case": _group_mean(rows, "use_case", "observed_reward"),
        "model_distribution": model_distribution(rows),
        "cost_latency_reward_tradeoff": cost_latency_reward_tradeoff(rows),
    }


# ── Console summary ───────────────────────────────────────────────────────────

_COL = 64


def _fmt(v: float | None, d: int = 4, suffix: str = "") -> str:
    return f"{v:.{d}f}{suffix}" if v is not None else "n/a"


def print_summary(report: dict, out=sys.stdout) -> None:
    m  = report["meta"]
    ov = report["overall"]

    hr  = lambda: print("─" * _COL, file=out)          # noqa: E731
    row = lambda lbl, val: print(f"  {lbl:<30} {val}", file=out)  # noqa: E731

    hr()
    print("  Glacier offline replay", file=out)
    print(f"  {m['generated_at']}   window: {m['window_hours']}h", file=out)
    print(
        f"  rows total: {m['total_rows']}   "
        f"with feedback: {m['rows_with_feedback']}   "
        f"IPS rows: {m['ips_rows']}",
        file=out,
    )
    hr()

    print("\n  Overall", file=out)
    row("avg reward",       _fmt(ov["avg_reward"]))
    row("avg RLHF score",   _fmt(ov["avg_rlhf_score"]))
    row("success rate",     _fmt(ov["success_rate"]))
    row("error rate",       _fmt(ov["error_rate"]))
    row("avg cost (USD)",   _fmt(ov["avg_cost_usd"]))
    row("avg latency (ms)", _fmt(ov["avg_latency_ms"], 1))
    row("IPS estimate",
        f"{_fmt(ov['ips_estimate'])}  "
        f"(n={m['ips_rows']}, exploitation-policy evaluation)")
    row("estimated regret",
        f"{_fmt(ov['estimated_regret'])}  "
        f"(n={m['regret_rows']}, max-candidate proxy)")

    print("\n  Reward by model", file=out)
    for model, v in sorted(report["reward_by_model"].items(), key=lambda x: -(x[1] or 0)):
        row(f"  {model}", _fmt(v))

    print("\n  Reward by provider", file=out)
    for prov, v in sorted(report["reward_by_provider"].items(), key=lambda x: -(x[1] or 0)):
        row(f"  {prov}", _fmt(v))

    print("\n  Reward by use_case", file=out)
    for uc, v in sorted(report["reward_by_use_case"].items(), key=lambda x: -(x[1] or 0)):
        row(f"  {uc}", _fmt(v))

    print("\n  Model distribution", file=out)
    for model, d in report["model_distribution"].items():
        bar = "█" * max(1, round(d["fraction"] * 20))
        print(f"    {model:<35} {d['count']:>5}  {d['fraction']:>5.1%}  {bar}", file=out)

    print("\n  Cost / latency / reward tradeoff", file=out)
    hdr = f"    {'Model':<35} {'Reward':>7}  {'Cost USD':>8}  {'Lat ms':>8}  {'N':>5}"
    print(hdr, file=out)
    print(f"    {'─' * 67}", file=out)
    for model, d in sorted(
        report["cost_latency_reward_tradeoff"].items(),
        key=lambda x: -(x[1]["avg_reward"] or 0),
    ):
        print(
            f"    {model:<35} {_fmt(d['avg_reward']):>7}  "
            f"{_fmt(d['avg_cost_usd']):>8}  "
            f"{_fmt(d['avg_latency_ms'], 1):>8}  "
            f"{d['sample_count']:>5}",
            file=out,
        )

    print("", file=out)
    hr()


# ── Entry point ───────────────────────────────────────────────────────────────

def main() -> None:
    ap = argparse.ArgumentParser(
        description="Glacier offline replay — policy evaluation from routing data",
    )
    ap.add_argument(
        "--window-hours", type=int, default=24, metavar="N",
        help="Lookback window in hours (default: 24)",
    )
    ap.add_argument(
        "--out", metavar="FILE",
        help="Write JSON to FILE; summary still printed to stdout",
    )
    ap.add_argument(
        "--quiet", action="store_true",
        help="Print JSON only; suppress the console summary",
    )
    args = ap.parse_args()

    load_env()

    db_url = os.environ.get("DATABASE_URL")
    if not db_url:
        sys.exit(
            "DATABASE_URL is not set.\n"
            "Export it, or run  make migrate-local  which sets the default."
        )

    try:
        conn = psycopg2.connect(db_url)
    except psycopg2.OperationalError as e:
        sys.exit(f"Database connection failed: {e}")

    try:
        with conn:
            with conn.cursor(cursor_factory=psycopg2.extras.RealDictCursor) as cur:
                cur.execute(FETCH_QUERY, (args.window_hours,))
                rows = [dict(r) for r in cur.fetchall()]
    finally:
        conn.close()

    if not rows:
        note = (
            f"No routing_events in the last {args.window_hours}h. "
            "Try --window-hours with a larger value, or generate some traffic first."
        )
        if not args.quiet:
            print(note)
        report: dict = {
            "meta": {
                "generated_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                "window_hours": args.window_hours,
                "total_rows": 0,
                "rows_with_feedback": 0,
                "ips_rows": 0,
                "regret_rows": 0,
                "note": note,
            },
            "overall": {},
            "reward_by_model": {},
            "reward_by_provider": {},
            "reward_by_use_case": {},
            "model_distribution": {},
            "cost_latency_reward_tradeoff": {},
        }
    else:
        report = build_report(rows, args.window_hours)

    json_str = json.dumps(report, indent=2, default=str)

    if args.out:
        Path(args.out).write_text(json_str + "\n")
        if not args.quiet:
            print_summary(report)
            print(f"JSON written to {args.out}")
    elif args.quiet:
        print(json_str)
    else:
        print_summary(report)
        print(json_str)


if __name__ == "__main__":
    main()
