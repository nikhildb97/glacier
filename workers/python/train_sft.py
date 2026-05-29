"""glacier train-sft (STUB) — describes what real SFT training WOULD do.

This is a deliberate stub. It validates an SFT JSONL produced by
``glacier export-sft``, prints a config block, and exits 0. It does **not**
import PyTorch / Transformers / TRL / PEFT / datasets, and it does **not**
fine-tune anything. The ``--dry-run`` flag is accepted but the script always
behaves as if it were set; future opt-out support lands when a real trainer
ships alongside GPU/MPS + the PyTorch stack.

Stdlib + (lazy) PyYAML only.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
from typing import Any, Dict, List, Set


REQUIRED_KEYS: List[str] = [
    "prompt",
    "ideal_response",
    "use_case",
    "reasoning_summary",
]


def parse_args(argv: List[str]) -> argparse.Namespace:
    p = argparse.ArgumentParser(
        prog="train_sft.py",
        description=(
            "Glacier SFT trainer stub (dry-run only). Validates an SFT JSONL "
            "and prints the config a real trainer would consume."
        ),
    )
    p.add_argument(
        "--dataset",
        required=True,
        help="Path to an SFT JSONL written by `glacier export-sft`.",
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
                    f"{path} line {idx}: expected JSON object, got {type(row).__name__}"
                )
            rows.append(row)
    if not rows:
        raise ValueError(f"dataset is empty: {path}")
    return rows


def row_is_valid(row: Dict[str, Any]) -> bool:
    for k in REQUIRED_KEYS:
        if k not in row:
            return False
    # ideal_response should at least be a dict with a chosen_model key for the
    # "real-training" config to make sense; we only check presence + type so
    # this stub stays permissive.
    ideal = row.get("ideal_response")
    if not isinstance(ideal, dict):
        return False
    if "chosen_model" not in ideal:
        return False
    return True


def compute_stats(rows: List[Dict[str, Any]]) -> Dict[str, Any]:
    valid_rows = [r for r in rows if row_is_valid(r)]
    use_cases: Set[str] = set()
    chosen_models: Set[str] = set()
    rationale_lens: List[int] = []
    summary_lens: List[int] = []
    for r in valid_rows:
        uc = r.get("use_case")
        if isinstance(uc, str) and uc.strip():
            use_cases.add(uc)
        ideal = r.get("ideal_response") or {}
        chosen = ideal.get("chosen_model")
        if isinstance(chosen, str) and chosen.strip():
            chosen_models.add(chosen)
        rationale = ideal.get("rationale", "")
        if isinstance(rationale, str):
            rationale_lens.append(len(rationale))
        summary = r.get("reasoning_summary", "")
        if isinstance(summary, str):
            summary_lens.append(len(summary))
    mean_rationale = (
        sum(rationale_lens) / len(rationale_lens) if rationale_lens else 0.0
    )
    mean_summary = sum(summary_lens) / len(summary_lens) if summary_lens else 0.0
    return {
        "total": len(rows),
        "valid": len(valid_rows),
        "use_cases": sorted(use_cases),
        "chosen_models": sorted(chosen_models),
        "mean_rationale_len": mean_rationale,
        "mean_summary_len": mean_summary,
    }


def estimate_minutes(n_rows: int) -> int:
    # Very rough: ~0.05 min per row on a single CPU core for a 0.5B model
    # with LoRA r=16, 3 epochs, batch size 4. Clamped to [1, 600] min.
    raw = max(1, int(round(n_rows * 0.05 * 3)))
    return min(raw, 600)


def print_config_block(dataset_path: str, stats: Dict[str, Any]) -> None:
    use_cases_str = ", ".join(stats["use_cases"][:10]) or "(none)"
    chosen_str = ", ".join(stats["chosen_models"]) or "(none)"
    est = estimate_minutes(stats["valid"])
    lines = [
        "[stub] train-sft (DRY-RUN)",
        f"  dataset:                  {dataset_path}  ({stats['total']} rows, "
        f"{stats['valid']} valid)",
        f"  distinct use_cases:       {use_cases_str}",
        f"  distinct chosen models:   {chosen_str}",
        "  suggested base model:     Qwen2.5-0.5B-Instruct",
        "  suggested LoRA r/alpha:   16 / 32",
        "  suggested epochs:         3",
        "  suggested batch size:     4",
        "  suggested learning rate:  2e-4",
        f"  estimated training time on 1xCPU: ~{est} minutes (rough)",
    ]
    for line in lines:
        print(line)
    print(
        "note: this is a stub; no fine-tuning will run until --dry-run=false is "
        "supported, which requires GPU/MPS, the PyTorch stack, and a dataset of "
        ">= 1,000 SFT examples for stable training."
    )


def main(argv: List[str]) -> int:
    args = parse_args(argv)
    dataset = args.dataset

    # Guard rail: explicitly refuse to import heavy ML libs. This stays here
    # so a future hand-edit that adds `import torch` at module top fails loud.
    blocked = {"torch", "transformers", "trl", "peft", "datasets"}
    leaked = blocked & set(sys.modules.keys())
    if leaked:
        sys.stderr.write(
            f"[stub] refusing to run: heavy ML modules already imported: {sorted(leaked)}\n"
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
