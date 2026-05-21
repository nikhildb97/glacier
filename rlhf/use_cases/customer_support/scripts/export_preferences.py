"""
Derive DPO preference pairs, SFT examples, and edited_ideal rows from the
human labels produced by label.py.

Reads:
    data/raw_prompts.jsonl (or starter_prompts.jsonl)
    data/model_responses.jsonl
    data/preference_labels.jsonl

Writes (overwriting):
    data/preference_pairs.jsonl   — for trl.DPOTrainer
    data/sft_examples.jsonl       — for trl.SFTTrainer / mlx_lm.lora
    data/edited_ideals.jsonl      — provenance for SFT examples sourced from human edits

Run:
    python rlhf/use_cases/customer_support/scripts/export_preferences.py

The export is fully derived from labels — safe to re-run as many times as
you want. If you want to label more, just re-run label.py then re-run this.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent
DATA_DIR = USE_CASE_DIR / "data"

# Must match generate_candidates.py:DEFAULT_SYSTEM. Update both if you change either.
SYSTEM_PROMPT = (
    "You are a customer support agent for Aurora, a B2B project management "
    "SaaS. Be accurate, concise, and helpful. Never invent features or "
    "policies. When the user's request requires human judgment, escalate "
    "instead of guessing. If you don't know, say so plainly."
)


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def write_jsonl(path: Path, rows: list[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")


def export_dpo(labels: list[dict], prompts_by_id: dict, responses_by_id: dict) -> list[dict]:
    pairs: list[dict] = []
    n = 1
    for label in labels:
        if label["winner"] not in ("a", "b"):
            continue  # tie / both_bad → no usable DPO signal
        prompt = prompts_by_id.get(label["prompt_id"])
        if not prompt:
            continue
        a = responses_by_id.get(label["response_a_id"])
        b = responses_by_id.get(label["response_b_id"])
        if not a or not b:
            continue
        chosen, rejected = (a, b) if label["winner"] == "a" else (b, a)
        pairs.append(
            {
                "pair_id": f"pp{n:04d}",
                "prompt_id": prompt["prompt_id"],
                "prompt": prompt["user_prompt"],
                "chosen": chosen["content"],
                "rejected": rejected["content"],
                "chosen_source": chosen["response_id"],
                "rejected_source": rejected["response_id"],
                "rater_id": label.get("labeler_id"),
                "margin": 1.0,  # all human labels equally confident for v1
                "created_at": label["created_at"],
            }
        )
        n += 1
    return pairs


def export_edited_ideals(labels: list[dict]) -> list[dict]:
    out: list[dict] = []
    n = 1
    for label in labels:
        ideal = (label.get("ideal_answer") or "").strip()
        if not ideal:
            continue
        # If the labeler picked a winner, that response is what they edited; otherwise null.
        source_response_id = None
        if label["winner"] == "a":
            source_response_id = label["response_a_id"]
        elif label["winner"] == "b":
            source_response_id = label["response_b_id"]
        out.append(
            {
                "edit_id": f"e{n:04d}",
                "prompt_id": label["prompt_id"],
                "source_response_id": source_response_id,
                "editor_id": label.get("labeler_id"),
                "ideal_response": ideal,
                "notes": label.get("reason"),
                "created_at": label["created_at"],
            }
        )
        n += 1
    return out


def export_sft(edits: list[dict], prompts_by_id: dict) -> list[dict]:
    out: list[dict] = []
    n = 1
    for edit in edits:
        prompt = prompts_by_id.get(edit["prompt_id"])
        if not prompt:
            continue
        out.append(
            {
                "sft_id": f"sft{n:04d}",
                "prompt_id": prompt["prompt_id"],
                "source": edit["edit_id"],
                "messages": [
                    {"role": "system", "content": SYSTEM_PROMPT},
                    {"role": "user", "content": prompt["user_prompt"]},
                    {"role": "assistant", "content": edit["ideal_response"]},
                ],
                "created_at": edit["created_at"],
            }
        )
        n += 1
    return out


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--data-dir", type=Path, default=DATA_DIR)
    args = p.parse_args()

    prompts_path = args.data_dir / "raw_prompts.jsonl"
    if not prompts_path.exists():
        prompts_path = USE_CASE_DIR / "starter_prompts.jsonl"  # fallback
    responses_path = args.data_dir / "model_responses.jsonl"
    labels_path = args.data_dir / "preference_labels.jsonl"

    prompts = read_jsonl(prompts_path)
    responses = read_jsonl(responses_path)
    labels = read_jsonl(labels_path)

    if not labels:
        sys.exit(f"no labels at {labels_path}; run label.py first")

    prompts_by_id = {p["prompt_id"]: p for p in prompts}
    responses_by_id = {r["response_id"]: r for r in responses}

    pairs = export_dpo(labels, prompts_by_id, responses_by_id)
    edits = export_edited_ideals(labels)
    sfts = export_sft(edits, prompts_by_id)

    write_jsonl(args.data_dir / "preference_pairs.jsonl", pairs)
    write_jsonl(args.data_dir / "edited_ideals.jsonl", edits)
    write_jsonl(args.data_dir / "sft_examples.jsonl", sfts)

    # Stats
    winners = {w: 0 for w in ("a", "b", "tie", "both_bad")}
    for l in labels:
        winners[l["winner"]] = winners.get(l["winner"], 0) + 1
    print(f"labels: {len(labels)}   distribution: {winners}")
    print(f"  preference_pairs.jsonl: {len(pairs)} rows   (DPO usable)")
    print(f"  sft_examples.jsonl:     {len(sfts)} rows    (from {len(edits)} edited_ideal rows)")
    print(f"  edited_ideals.jsonl:    {len(edits)} rows")
    skipped = winners["tie"] + winners["both_bad"]
    if skipped:
        print(
            f"  note: {skipped} label(s) skipped from DPO "
            f"(tie + both_bad). For 'both_bad', filling ideal_answer recovers them as SFT."
        )


if __name__ == "__main__":
    main()
