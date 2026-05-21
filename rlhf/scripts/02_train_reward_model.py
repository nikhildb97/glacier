"""
Train the reward head from the synthetic preferences produced by script 01.

Outputs:
    rlhf/models/reward_head.pkl                trained weights + version
    rlhf/data/prompt_embeddings.npy            cached embeddings by prompt_id
    Postgres learned_reward_scores rows        per-(use_case, model_id) avg

Loss: DPO-style preference loss (-log sigmoid(beta · (r_chosen - r_rejected))).
Optimizer: Adam, lr=1e-3, 100 epochs over ~800 pairs, full-batch on CPU.
"""
from __future__ import annotations

import math
import sys
from pathlib import Path

import numpy as np
import torch
import torch.optim as optim

sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent))

from rlhf.db import connect  # noqa: E402
from rlhf.model import (  # noqa: E402
    MODEL_IDS,
    USE_CASES,
    RewardHead,
    dpo_loss,
    embed_prompts,
    encode_input,
    read_jsonl,
    save,
)

DATA_DIR = Path(__file__).resolve().parent.parent / "data"
MODELS_DIR = Path(__file__).resolve().parent.parent / "models"

EPOCHS = 100
LR = 1e-3
BETA = 0.5


def build_embedding_cache(prompts: list[dict]) -> dict[str, torch.Tensor]:
    """Embed all unique prompts once and cache to disk so subsequent
    training runs (or 03_online_update) don't re-embed."""
    cache_path = DATA_DIR / "prompt_embeddings.npy"
    by_id: dict[str, torch.Tensor] = {}

    if cache_path.exists():
        # NumPy npz with {prompt_id: vec}.
        loaded = np.load(cache_path, allow_pickle=True)
        for pid in loaded.files:
            by_id[pid] = torch.from_numpy(loaded[pid]).float()

    missing = [p for p in prompts if p["prompt_id"] not in by_id]
    if missing:
        print(f"embedding {len(missing)} new prompts …")
        texts = [p["text"] for p in missing]
        new_vecs = embed_prompts(texts)
        for p, v in zip(missing, new_vecs):
            by_id[p["prompt_id"]] = v
        # Save back to disk.
        DATA_DIR.mkdir(parents=True, exist_ok=True)
        np.savez(
            cache_path,
            **{pid: by_id[pid].numpy() for pid in by_id},
        )
    return by_id


def build_training_tensors(
    pairs: list[dict],
    embeddings: dict[str, torch.Tensor],
) -> tuple[torch.Tensor, torch.Tensor]:
    """Returns (chosen_inputs, rejected_inputs) — both [N, INPUT_DIM]."""
    chosen, rejected = [], []
    for pair in pairs:
        emb = embeddings[pair["prompt_id"]]
        feats = pair["features"]
        chosen.append(
            encode_input(
                emb,
                pair["use_case"],
                pair["chosen_model"],
                feats.get("duration_seconds", 5),
                feats.get("aspect_ratio_bucket"),
                feats.get("budget_sensitive", False),
            )
        )
        rejected.append(
            encode_input(
                emb,
                pair["use_case"],
                pair["rejected_model"],
                feats.get("duration_seconds", 5),
                feats.get("aspect_ratio_bucket"),
                feats.get("budget_sensitive", False),
            )
        )
    return torch.stack(chosen), torch.stack(rejected)


def train(
    model: RewardHead,
    chosen_x: torch.Tensor,
    rejected_x: torch.Tensor,
    epochs: int = EPOCHS,
    lr: float = LR,
    beta: float = BETA,
) -> None:
    optimizer = optim.Adam(model.parameters(), lr=lr)
    for epoch in range(epochs):
        model.train()
        optimizer.zero_grad()
        r_chosen = model(chosen_x)
        r_rejected = model(rejected_x)
        loss = dpo_loss(r_chosen, r_rejected, beta=beta)
        loss.backward()
        optimizer.step()
        if epoch == 0 or (epoch + 1) % 20 == 0 or epoch == epochs - 1:
            with torch.no_grad():
                acc = (r_chosen > r_rejected).float().mean().item()
            print(f"  epoch {epoch+1:3d}/{epochs}  loss={loss.item():.4f}  train_acc={acc:.3f}")


def warm_fill_learned_reward_scores(
    model: RewardHead,
    prompts: list[dict],
    embeddings: dict[str, torch.Tensor],
) -> int:
    """Compute per-(use_case, model_id) average predicted reward over the
    synthetic prompts and upsert into learned_reward_scores. This is the
    fallback the router consults when rlhf-server is down."""
    model.eval()
    # Group prompts by use_case.
    by_uc: dict[str, list[dict]] = {}
    for p in prompts:
        by_uc.setdefault(p["use_case"], []).append(p)

    upserts: list[tuple[str, str, float, int]] = []
    with torch.no_grad():
        for use_case, group in by_uc.items():
            for model_id in MODEL_IDS:
                xs = [
                    encode_input(
                        embeddings[p["prompt_id"]],
                        use_case,
                        model_id,
                        p["features"].get("duration_seconds", 5),
                        p["features"].get("aspect_ratio_bucket"),
                        p["features"].get("budget_sensitive", False),
                    )
                    for p in group
                ]
                pred = model(torch.stack(xs)).mean().item()
                upserts.append((use_case, model_id, float(pred), len(group)))

    with connect() as conn:
        with conn.cursor() as cur:
            cur.executemany(
                """
                INSERT INTO learned_reward_scores
                    (use_case, model_id, predicted_reward, sample_count, updated_at)
                VALUES (%s, %s, %s, %s, now())
                ON CONFLICT (use_case, model_id) DO UPDATE
                SET predicted_reward = EXCLUDED.predicted_reward,
                    sample_count    = EXCLUDED.sample_count,
                    updated_at      = now()
                """,
                upserts,
            )
        conn.commit()
    return len(upserts)


def main() -> None:
    prompts_path = DATA_DIR / "prompts.jsonl"
    prefs_path = DATA_DIR / "preferences_synthetic.jsonl"
    if not prompts_path.exists() or not prefs_path.exists():
        raise SystemExit("run scripts/01_generate_synthetic_prefs.py first")

    prompts = read_jsonl(prompts_path)
    pairs = read_jsonl(prefs_path)
    print(f"prompts: {len(prompts)}   preference pairs: {len(pairs)}")
    print(f"use_cases vocab: {USE_CASES}")
    print(f"model_ids vocab: {MODEL_IDS}")

    print("building embedding cache …")
    embeddings = build_embedding_cache(prompts)

    print("encoding training pairs …")
    chosen_x, rejected_x = build_training_tensors(pairs, embeddings)
    print(f"input shape: {chosen_x.shape}")

    print(f"training {EPOCHS} epochs, lr={LR}, beta={BETA} …")
    model = RewardHead()
    train(model, chosen_x, rejected_x)

    version = save(model, MODELS_DIR / "reward_head.pkl")
    print(f"saved reward_head.pkl version={version}")

    n = warm_fill_learned_reward_scores(model, prompts, embeddings)
    print(f"warm-filled {n} learned_reward_scores rows")

    # Quick eyeball: print top model per use case.
    model.eval()
    print("\ntop model per use_case (from warm-filled scores):")
    with connect() as conn:
        with conn.cursor() as cur:
            cur.execute(
                """
                SELECT use_case, model_id, predicted_reward
                FROM learned_reward_scores
                ORDER BY use_case, predicted_reward DESC
                """
            )
            current_uc = None
            for uc, mid, pr in cur.fetchall():
                if uc != current_uc:
                    print(f"  {uc:14s} →  {mid:24s}  {pr:.3f}")
                    current_uc = uc


if __name__ == "__main__":
    main()
