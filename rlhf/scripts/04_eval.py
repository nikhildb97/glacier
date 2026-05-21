"""
Evaluate the trained reward head:
    1. Holdout preference accuracy on rlhf/data/eval.jsonl
       (the small committed set of intended-winner judgments).
    2. Use-case top-1 hit rate — for each eval prompt, the model's argmax
       over the full MODEL_IDS catalogue should match `intended_winner`.
    3. (Optional) Live demo regression — if --live is passed, sends a
       sequence of feedback events to the running api-go and checks that
       the top recommendation flips for a similar prompt within 15s.

Run after 02_train_reward_model.py.
"""
from __future__ import annotations

import argparse
import os
import sys
import time
from pathlib import Path

import httpx
import torch

sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent))

from rlhf.model import (  # noqa: E402
    MODEL_IDS,
    embed_prompts,
    encode_input,
    load,
    read_jsonl,
)

DATA_DIR = Path(__file__).resolve().parent.parent / "data"
MODELS_DIR = Path(__file__).resolve().parent.parent / "models"

API_BASE = os.environ.get("API_BASE", "http://localhost:8080")
RLHF_SERVER_URL = os.environ.get("RLHF_SERVER_URL", "http://127.0.0.1:8090")


def score_all_models(model, prompt: str, use_case: str, features: dict) -> dict[str, float]:
    emb = embed_prompts([prompt])[0]
    xs = [
        encode_input(
            emb,
            use_case,
            model_id,
            features.get("duration_seconds", 5),
            features.get("aspect_ratio_bucket"),
            features.get("budget_sensitive", False),
        )
        for model_id in MODEL_IDS
    ]
    with torch.no_grad():
        preds = model(torch.stack(xs)).tolist()
    return {mid: float(p) for mid, p in zip(MODEL_IDS, preds)}


def evaluate(model) -> None:
    eval_rows = read_jsonl(DATA_DIR / "eval.jsonl")
    print(f"evaluating on {len(eval_rows)} held-out prompts\n")

    hits = 0
    pair_correct = 0
    pair_total = 0
    rows_out: list[str] = []
    for row in eval_rows:
        preds = score_all_models(model, row["prompt"], row["use_case"], row["features"])
        top = max(preds, key=preds.get)
        intended = row["intended_winner"]
        is_hit = top == intended
        if is_hit:
            hits += 1
        # Pairwise: intended_winner vs each other model.
        for mid, score in preds.items():
            if mid == intended:
                continue
            pair_total += 1
            if preds[intended] > score:
                pair_correct += 1
        rows_out.append(
            f"  {row['eval_id']:4s}  {'HIT ' if is_hit else 'miss'}  "
            f"top={top:24s} (p={preds[top]:.3f})   "
            f"intended={intended:24s} (p={preds[intended]:.3f})"
        )

    print("\n".join(rows_out))
    print()
    print(f"use_case_top1_hit_rate: {hits}/{len(eval_rows)} = {hits/len(eval_rows):.2f}")
    print(f"pairwise_accuracy:     {pair_correct}/{pair_total} = {pair_correct/max(pair_total,1):.2f}")


def live_demo_regression() -> None:
    """Hit the running api-go: recommend → check top → 5x feedback → recommend
    again → check top changed. Sanity check that the visible loop closes."""
    base_prompt = "Cinematic product shot of a sneaker on a marble surface"
    payload_recommend = {
        "prompt": base_prompt,
        "use_case": "product_ad",
        "duration_seconds": 6,
        "aspect_ratio": "16:9",
        "input_type": "text",
    }
    print(f"\nlive demo regression against {API_BASE}")
    with httpx.Client(timeout=10.0) as c:
        first = c.post(f"{API_BASE}/v1/routing/recommend", json=payload_recommend)
        first.raise_for_status()
        body = first.json()
        first_top = body.get("chosen_model")
        request_id = body.get("request_id")
        print(f"  initial recommendation: {first_top}   request_id={request_id}")
        if not request_id:
            print("  WARN: api-go didn't return request_id — apply the recommend-handler patch first")
            return

        # Submit a thumbs-down on that model.
        for i in range(5):
            payload_fb = {
                "request_id": request_id,
                "rlhf_score": 0.05,
                "rlhf_label": "thumbs_down",
                "rlhf_comment": "wrong choice, bad output for product ads",
                "provider_error": False,
            }
            c.post(f"{API_BASE}/v1/routing/feedback", json=payload_fb)
            time.sleep(1.0)

        # Wait for online updater + reload.
        print("  waiting 12s for online updater to ingest and reload …")
        time.sleep(12)

        # Similar prompt — expect a different top.
        payload_recommend["prompt"] = "Premium product ad of a watch on a velvet stand"
        second = c.post(f"{API_BASE}/v1/routing/recommend", json=payload_recommend)
        second.raise_for_status()
        second_top = second.json().get("chosen_model")
        print(f"  follow-up recommendation: {second_top}")
        if second_top != first_top:
            print("  PASS — recommendation visibly changed after feedback.")
        else:
            print("  FAIL — same model recommended; loop didn't close in time.")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument(
        "--live",
        action="store_true",
        help="also run live regression against api-go (requires services up)",
    )
    args = parser.parse_args()

    model_path = MODELS_DIR / "reward_head.pkl"
    if not model_path.exists():
        raise SystemExit("run scripts/02_train_reward_model.py first")
    model, version = load(model_path)
    print(f"loaded reward head version={version}")
    evaluate(model)
    if args.live:
        live_demo_regression()


if __name__ == "__main__":
    main()
