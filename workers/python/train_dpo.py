"""glacier train-dpo (STUB) — describes what real DPO training WOULD do.

This is a deliberate stub. It validates a DPO JSONL produced by
``glacier export-dpo``, prints a config block, and exits 0. It does **not**
import PyTorch / Transformers / TRL / PEFT / datasets, and it does **not**
fine-tune anything. The ``--dry-run`` flag is accepted but the script always
behaves as if it were set; future opt-out support lands when a real DPO
trainer ships alongside (1) the SFT-tuned base from ``train_sft``, (2) the
PyTorch + TRL stack, and (3) >= 500 preference pairs.

Stdlib + (lazy) PyYAML only. No heavy ML libraries are imported at module
load time; a safety rail in ``main()`` refuses to run if any leak in.

## Failure modes the config block surfaces

* **Noisy labels** — reflected via "distinct rejected models" and "top chosen
  models". A near-empty rejected set or a runaway-dominant chosen model is
  the first signal that the preferences carry annotator bias rather than
  per-prompt fit.
* **Weak rejected answers** — DPO can collapse to "anything-but-X" if the
  rejected distribution is degenerate. We surface distinct rejected models so
  a reviewer can spot it before launching.
* **Over-optimization** — the printed `note` carries the ">= 500 preference
  pairs for stable signal" guard. Training on smaller sets reliably overfits.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from collections import Counter
from typing import Any, Dict, List


REQUIRED_KEYS: List[str] = [
    "prompt",
    "chosen_route_explanation",
    "rejected_route_explanation",
    "label_reason",
    "chosen_model_id",
    "rejected_model_id",
]


def parse_args(argv: List[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        prog="train_dpo.py",
        description=(
            "Glacier DPO trainer stub (dry-run only). Validates a DPO JSONL "
            "and prints the config a real trainer would consume."
        ),
    )
    p.add_argument(
        "--dataset",
        required=True,
        help="Path to a DPO JSONL written by `glacier export-dpo`.",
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


def read_dataset(path: str) -> List[Dict[str, Any]]:
    if not os.path.exists(path):
        raise FileNotFoundError(f"dataset not found: {path}")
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
                    f"{path} line {idx}: expected JSON object, got "
                    f"{type(row).__name__}"
                )
            rows.append(row)
    if not rows:
        raise ValueError(f"dataset is empty: {path}")
    return rows


def row_is_valid(row: Dict[str, Any]) -> bool:
    for k in REQUIRED_KEYS:
        if k not in row:
            return False
        # Required string fields must be non-empty.
        val = row.get(k)
        if not isinstance(val, str) or not val.strip():
            return False
    # chosen and rejected must differ for a meaningful preference signal.
    if row.get("chosen_model_id") == row.get("rejected_model_id"):
        return False
    return True


def compute_stats(rows: List[Dict[str, Any]]) -> Dict[str, Any]:
    valid_rows = [r for r in rows if row_is_valid(r)]
    chosen_counter: Counter = Counter()
    rejected_counter: Counter = Counter()
    explanation_lens: List[int] = []
    for r in valid_rows:
        chosen = r.get("chosen_model_id")
        rejected = r.get("rejected_model_id")
        if isinstance(chosen, str):
            chosen_counter[chosen] += 1
        if isinstance(rejected, str):
            rejected_counter[rejected] += 1
        for k in ("chosen_route_explanation", "rejected_route_explanation"):
            v = r.get(k, "")
            if isinstance(v, str):
                explanation_lens.append(len(v))
    mean_explanation = (
        sum(explanation_lens) / len(explanation_lens) if explanation_lens else 0.0
    )
    top_chosen = [name for name, _ in chosen_counter.most_common(5)]
    return {
        "total": len(rows),
        "valid": len(valid_rows),
        "distinct_chosen": sorted(chosen_counter.keys()),
        "distinct_rejected": sorted(rejected_counter.keys()),
        "top_chosen": top_chosen,
        "mean_explanation_len": mean_explanation,
    }


def estimate_minutes(n_rows: int) -> int:
    # Very rough: ~0.01 min per row on a single CPU core for a 0.5B SFT-tuned
    # base with LoRA r=16, 1 DPO epoch, batch size 2. Clamped to [1, 600] min.
    raw = max(1, int(round(n_rows / 100.0)))
    return min(raw, 600)


def print_config_block(dataset_path: str, stats: Dict[str, Any]) -> None:
    top_chosen_str = ", ".join(stats["top_chosen"]) or "(none)"
    distinct_rej_str = ", ".join(stats["distinct_rejected"]) or "(none)"
    est = estimate_minutes(stats["valid"])
    lines = [
        "[stub] train-dpo (DRY-RUN)",
        f"  dataset:                  {dataset_path}  ({stats['total']} rows, "
        f"{stats['valid']} valid)",
        f"  top chosen models:        {top_chosen_str}",
        f"  distinct rejected models: {distinct_rej_str}",
        "  suggested base model:     Qwen2.5-0.5B-SFT  "
        "(after-SFT adapter from train_sft; not the raw base)",
        "  suggested beta:           0.1",
        "  suggested epochs:         1",
        "  suggested batch size:     2",
        "  suggested learning rate:  5e-6",
        f"  estimated training time on 1xCPU: ~{est} minutes (rough)",
    ]
    for line in lines:
        print(line)
    print(
        "note: this is a stub; no DPO training will run until --dry-run=false is "
        "supported, which requires PyTorch, the TRL DPOTrainer, an SFT-tuned "
        "base, and >= 500 preference pairs for stable signal."
    )


def main(argv: List[str]) -> int:
    parse_args(argv)
    args = parse_args(argv)
    dataset = args.dataset

    # Guard rail: explicitly refuse to run if heavy ML libs have been pulled
    # in before main(). Catches a future hand-edit that adds `import torch`
    # at module top.
    blocked = {"torch", "transformers", "trl", "peft", "datasets"}
    leaked = blocked & set(sys.modules.keys())
    if leaked:
        sys.stderr.write(
            f"[stub] refusing to run: heavy ML modules already imported: "
            f"{sorted(leaked)}\n"
        )
        return 2

    try:
        rows = read_dataset(dataset)
    except FileNotFoundError as e:
        sys.stderr.write(f"[stub] {e}\n")
        return 1
    except ValueError as e:
        sys.stderr.write(f"[stub] {e}\n")
        return 1

    stats = compute_stats(rows)
    print_config_block(dataset, stats)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
