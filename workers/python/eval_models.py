"""glacier eval (STUB) — describes what real eval WOULD do.

This is a deliberate stub. It validates an EvalCase JSONL produced by
``glacier export-evals``, joins it against a RoutingStats JSONL produced by
``glacier update-routing-stats``, computes a coarse coverage / alignment
summary, and exits 0. It does **not** import PyTorch / Transformers / TRL /
PEFT / datasets, and it does **not** call any live recommender. The
``--dry-run`` flag is accepted but the script always behaves as if it were
set; the real-eval opt-out will land when ``glacier recommend`` can be
invoked per case in-process.

Stdlib + (lazy) PyYAML only.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from typing import Any, Dict, List, Optional, Tuple


REQUIRED_EVAL_KEYS: List[str] = [
    "eval_id",
    "prompt",
    "use_case",
    "intended_winner",
]


def parse_args(argv: List[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        prog="eval_models.py",
        description=(
            "Glacier eval stub (dry-run only). Joins an EvalCase JSONL "
            "against a RoutingStats JSONL and prints coverage + alignment."
        ),
    )
    p.add_argument(
        "--dataset",
        required=True,
        help="Path to an EvalCase JSONL written by `glacier export-evals`.",
    )
    p.add_argument(
        "--stats",
        required=True,
        help="Path to a RoutingStats JSONL written by `glacier update-routing-stats`.",
    )
    p.add_argument(
        "--dry-run",
        action="store_true",
        default=True,
        help=(
            "Accepted for forward-compat; the script always behaves as "
            "dry-run today."
        ),
    )
    return p.parse_args(argv)


def read_jsonl(path: str) -> List[Dict[str, Any]]:
    if not os.path.exists(path):
        raise FileNotFoundError(f"file not found: {path}")
    rows: List[Dict[str, Any]] = []
    with open(path, "r", encoding="utf-8") as f:
        for idx, line in enumerate(f, start=1):
            stripped = line.strip()
            if not stripped:
                continue
            try:
                row = json.loads(stripped)
            except json.JSONDecodeError as e:
                raise ValueError(
                    f"{path} line {idx}: invalid JSON: {e}"
                ) from e
            if not isinstance(row, dict):
                raise ValueError(
                    f"{path} line {idx}: expected JSON object, got {type(row).__name__}"
                )
            rows.append(row)
    return rows


def eval_row_is_valid(row: Dict[str, Any]) -> bool:
    for k in REQUIRED_EVAL_KEYS:
        if k not in row:
            return False
        if isinstance(row[k], str) and not row[k].strip():
            return False
    return True


def build_stats_index(
    stats_rows: List[Dict[str, Any]],
) -> Dict[Tuple[str, str], Dict[str, Any]]:
    """Build a (model_id, use_case) -> stats row index."""
    idx: Dict[Tuple[str, str], Dict[str, Any]] = {}
    for r in stats_rows:
        model_id = r.get("model_id")
        use_case = r.get("use_case")
        if not isinstance(model_id, str) or not isinstance(use_case, str):
            continue
        idx[(model_id, use_case)] = r
    return idx


def best_in_bucket(
    use_case: str,
    stats_rows: List[Dict[str, Any]],
) -> Optional[str]:
    """Return the model_id with the highest avg_reward in the given use_case
    bucket, or None when the bucket is empty / has no scored rows."""
    best_model: Optional[str] = None
    best_reward = float("-inf")
    for r in stats_rows:
        if r.get("use_case") != use_case:
            continue
        reward = r.get("avg_reward")
        if not isinstance(reward, (int, float)):
            continue
        if reward > best_reward:
            best_reward = float(reward)
            best_model = r.get("model_id")
    return best_model


def compute_metrics(
    eval_rows: List[Dict[str, Any]],
    stats_rows: List[Dict[str, Any]],
) -> Dict[str, Any]:
    valid_evals = [r for r in eval_rows if eval_row_is_valid(r)]
    stats_idx = build_stats_index(stats_rows)

    covered = 0
    no_signal = 0
    sum_reward = 0.0
    aligned = 0
    aligned_eligible = 0

    for r in valid_evals:
        winner = r.get("intended_winner")
        uc = r.get("use_case")
        if not isinstance(winner, str) or not isinstance(uc, str):
            no_signal += 1
            continue
        stat = stats_idx.get((winner, uc))
        if stat is None:
            no_signal += 1
            continue
        avg_reward = stat.get("avg_reward")
        if isinstance(avg_reward, (int, float)):
            sum_reward += float(avg_reward)
        covered += 1
        # top-1 alignment: best-reward model in this use_case bucket equals
        # the intended winner.
        best = best_in_bucket(uc, stats_rows)
        if best is not None:
            aligned_eligible += 1
            if best == winner:
                aligned += 1

    coverage_pct = (100.0 * covered / len(valid_evals)) if valid_evals else 0.0
    mean_reward = (sum_reward / covered) if covered else 0.0
    alignment_pct = (
        100.0 * aligned / aligned_eligible if aligned_eligible else 0.0
    )

    # Distinct stats buckets.
    distinct_buckets = len(stats_idx)

    return {
        "eval_total": len(eval_rows),
        "eval_valid": len(valid_evals),
        "stats_buckets": distinct_buckets,
        "covered": covered,
        "no_signal": no_signal,
        "coverage_pct": coverage_pct,
        "mean_reward": mean_reward,
        "alignment_pct": alignment_pct,
        "alignment_eligible": aligned_eligible,
        "alignment_hits": aligned,
    }


def print_config_block(
    dataset_path: str,
    stats_path: str,
    metrics: Dict[str, Any],
) -> None:
    lines = [
        "[stub] eval (DRY-RUN)",
        f"  dataset:                  {dataset_path}  "
        f"({metrics['eval_total']} rows, {metrics['eval_valid']} valid)",
        f"  stats:                    {stats_path}  "
        f"({metrics['stats_buckets']} buckets)",
        f"  coverage:                 {metrics['coverage_pct']:.1f}%",
        f"  mean expected reward:     {metrics['mean_reward']:.4f}",
        f"  top-1 alignment:          {metrics['alignment_pct']:.1f}% "
        "(intended_winner == best in bucket)",
        "  suggested eval cadence:   weekly, automated on PR merge",
        "  suggested expansion:      add cost_constraints/quality_constraints "
        "scoring once thresholds are tuned",
    ]
    for line in lines:
        print(line)
    print(
        "note: this is a stub; no model inference runs. Real eval will call "
        "the live `glacier recommend` for each case and compare against "
        "`intended_winner` + `acceptable_alternatives`, then score against "
        "`cost_constraints` and `quality_constraints`."
    )


def main(argv: List[str]) -> int:
    args = parse_args(argv)
    dataset = args.dataset
    stats_path = args.stats

    blocked = {"torch", "transformers", "trl", "peft", "datasets"}
    leaked = blocked & set(sys.modules.keys())
    if leaked:
        sys.stderr.write(
            f"[stub] refusing to run: heavy ML modules already imported: "
            f"{sorted(leaked)}\n"
        )
        return 2

    try:
        eval_rows = read_jsonl(dataset)
    except FileNotFoundError as e:
        sys.stderr.write(f"[stub] dataset {e}\n")
        return 1
    except ValueError as e:
        sys.stderr.write(f"[stub] {e}\n")
        return 1

    try:
        stats_rows = read_jsonl(stats_path)
    except FileNotFoundError as e:
        sys.stderr.write(f"[stub] stats {e}\n")
        return 1
    except ValueError as e:
        sys.stderr.write(f"[stub] {e}\n")
        return 1

    metrics = compute_metrics(eval_rows, stats_rows)

    if metrics["coverage_pct"] == 0.0:
        sys.stderr.write(
            "[stub] warning: 0 of the eval cases' (intended_winner, use_case) "
            "buckets have routing stats; the run is a cold-start no-op.\n"
        )

    print_config_block(dataset, stats_path, metrics)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
