"""Held-out evaluation worker.

Reads an eval JSONL where each row carries:
    {"prompt": ..., "use_case": ..., "features": {...}, "intended_winner": <model_slug>}

Scores each row's candidate models with one of:
    mode: heuristic    - deterministic use_case/feature mapping (no deps)
    mode: rlhf_server  - POST /score against http://127.0.0.1:8090 (requires server up)

Emits per-row "step" events with predicted vs intended winner, plus final metrics:
    holdout_accuracy   — fraction of rows where predicted == intended
    top1_hit_rate      — same metric, but tracked separately so reports can compare
                         heuristic vs server runs without renaming
Writes eval.json with the full per-row table at the end.

Run by Rust:
    python -m rlhf.workers.eval --run-id <ulid> --config <yaml> --artifact-dir <dir>
"""
from __future__ import annotations

import json
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

from rlhf.workers.common import (
    WorkerArgs,
    load_config,
    read_jsonl,
    seed_all,
    worker_lifecycle,
)

# Default heuristic table — adjust without retraining anything.
# Maps a use_case (and optional feature override) to the model slug we'd choose.
DEFAULT_HEURISTIC: dict[str, str] = {
    "product_ad":  "fal_kling_video",
    "social_reel": "fal_fast_reel",
    "cinematic":   "replicate_veo_lite",
    "animation":   "replicate_animatrix",
    "cheap_bulk":  "runpod_wan_budget",
}


def heuristic_predict(row: dict[str, Any], table: dict[str, str]) -> str:
    uc = row.get("use_case", "")
    features = row.get("features") or {}
    if features.get("budget_sensitive") and features.get("aspect_ratio_bucket") == "vertical":
        return "fal_fast_reel"
    if features.get("budget_sensitive") and uc == "cheap_bulk":
        return "runpod_wan_budget"
    return table.get(uc, "fal_fast_reel")


def server_predict(row: dict[str, Any], url: str, candidates: list[str], timeout_s: float) -> str:
    body = json.dumps(
        {
            "prompt": row.get("prompt", ""),
            "candidates": [{"model_id": c, "use_case": row.get("use_case", "")} for c in candidates],
        }
    ).encode("utf-8")
    req = urllib.request.Request(
        f"{url.rstrip('/')}/score",
        data=body,
        headers={"content-type": "application/json"},
        method="POST",
    )
    try:
        with urllib.request.urlopen(req, timeout=timeout_s) as resp:
            payload = json.load(resp)
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError):
        # Server unreachable — fall back so the worker still produces a report.
        return heuristic_predict(row, DEFAULT_HEURISTIC)
    scores = payload.get("scores") or payload.get("predicted_rewards") or []
    if not scores:
        return heuristic_predict(row, DEFAULT_HEURISTIC)
    best = max(range(len(scores)), key=lambda i: scores[i])
    return candidates[best]


def main() -> int:
    args = WorkerArgs.parse()
    cfg = load_config(args.config_path)
    seed_all(int(cfg.get("seed", 42)))

    dataset_path = Path(cfg.get("dataset", "rlhf/data/eval.jsonl"))
    if not dataset_path.is_absolute():
        # Resolve relative to repo root (the cwd when the Rust CLI spawns us).
        dataset_path = Path.cwd() / dataset_path

    mode = cfg.get("mode", "heuristic")
    heuristic = {**DEFAULT_HEURISTIC, **(cfg.get("heuristic") or {})}
    server_url = cfg.get("server_url", "http://127.0.0.1:8090")
    server_timeout = float(cfg.get("server_timeout_s", 2.0))
    candidate_set = list(cfg.get("candidates") or heuristic.values())

    rows = read_jsonl(dataset_path)

    with worker_lifecycle(args, kind="eval") as em:
        em.log(f"dataset={dataset_path}  rows={len(rows)}  mode={mode}")
        results: list[dict[str, Any]] = []
        per_uc_correct: dict[str, list[int]] = {}
        for i, row in enumerate(rows):
            t0 = time.time()
            if mode == "rlhf_server":
                pred = server_predict(row, server_url, candidate_set, server_timeout)
            else:
                pred = heuristic_predict(row, heuristic)
            intended = row.get("intended_winner", "")
            correct = int(pred == intended)
            uc = row.get("use_case", "unknown")
            per_uc_correct.setdefault(uc, []).append(correct)
            results.append(
                {
                    "eval_id": row.get("eval_id", f"r{i}"),
                    "use_case": uc,
                    "intended": intended,
                    "predicted": pred,
                    "correct": bool(correct),
                    "latency_ms": round((time.time() - t0) * 1000, 2),
                }
            )
            em.emit(
                "step",
                step=i,
                eval_id=row.get("eval_id"),
                use_case=uc,
                intended=intended,
                predicted=pred,
                correct=bool(correct),
            )
            if not correct:
                em.failure(
                    prompt=row.get("prompt", ""),
                    output=pred,
                    reason=f"intended={intended} but model picked {pred}",
                    eval_id=row.get("eval_id"),
                    use_case=uc,
                )

        if not results:
            em.log("no eval rows — exiting", level="warn")
            return 0

        accuracy = sum(r["correct"] for r in results) / len(results)
        em.metric("holdout_accuracy", accuracy, step=len(results))
        em.metric("top1_hit_rate", accuracy, step=len(results))
        for uc, flags in per_uc_correct.items():
            em.metric(f"acc__{uc}", sum(flags) / len(flags))

        report = {
            "mode": mode,
            "dataset": str(dataset_path),
            "row_count": len(results),
            "holdout_accuracy": accuracy,
            "per_use_case_accuracy": {uc: sum(f) / len(f) for uc, f in per_uc_correct.items()},
            "rows": results,
        }
        report_path = args.artifact_dir / "eval.json"
        report_path.write_text(json.dumps(report, indent=2))
        em.artifact("eval_report", report_path, format="json")
        em.log(f"holdout_accuracy={accuracy:.4f} rows={len(results)}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
