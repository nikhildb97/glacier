"""
Shared reward-model code used by the FastAPI server, training script, and
online updater. Keeping it in one module guarantees the wire format and
feature encoding stay consistent across the three entry points.

The "model" is a small MLP on top of a frozen sentence-transformer embedding.
Inputs concatenate: [prompt_embedding ‖ use_case_onehot ‖ model_onehot ‖
duration_normalised ‖ aspect_bucket_onehot ‖ budget_sensitive]. Output is a
scalar predicted reward in [0, 1].

This is intentionally small and CPU-only. See rlhf/README.md for why.
"""
from __future__ import annotations

import json
import pickle
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Iterable

import torch
import torch.nn as nn

# ── Vocabularies ──────────────────────────────────────────────────────────────
# Order matters — the one-hot indices are stable across saves so a checkpoint
# from script 02 is valid for the server and the online updater without any
# extra metadata.

USE_CASES: list[str] = [
    "product_ad",
    "cinematic",
    "social_reel",
    "animation",
    "talking_head",
    "cheap_bulk",
    "other",
]

# Mirrors db/seeds/001_seed.sql. Add new model slugs here AND retrain.
MODEL_IDS: list[str] = [
    "fal_kling_video",
    "replicate_veo_lite",
    "runpod_wan_budget",
    "fal_fast_reel",
    "replicate_animatrix",
]

ASPECT_BUCKETS: list[str] = [
    "vertical",
    "square",
    "ultrawide",
    "widescreen",
    "standard",
]

EMBEDDING_DIM = 384  # all-MiniLM-L6-v2
HIDDEN_DIM = 64

INPUT_DIM = (
    EMBEDDING_DIM
    + len(USE_CASES)
    + len(MODEL_IDS)
    + 1  # duration_normalised
    + len(ASPECT_BUCKETS)
    + 1  # budget_sensitive
)

# ── Sentence-transformer (lazy singleton) ─────────────────────────────────────

_EMBEDDER = None


def get_embedder():
    """Return the singleton sentence-transformer instance. Lazy so importing
    this module is cheap; the ~22 MB model only loads on first use."""
    global _EMBEDDER
    if _EMBEDDER is None:
        from sentence_transformers import SentenceTransformer  # heavy import

        _EMBEDDER = SentenceTransformer("sentence-transformers/all-MiniLM-L6-v2")
    return _EMBEDDER


def embed_prompts(prompts: list[str]) -> torch.Tensor:
    """Embed a list of prompts; returns a [N, EMBEDDING_DIM] tensor."""
    embedder = get_embedder()
    vecs = embedder.encode(prompts, convert_to_numpy=True, normalize_embeddings=True)
    return torch.from_numpy(vecs).float()


# ── Feature encoding ──────────────────────────────────────────────────────────


def _onehot(idx: int, length: int) -> torch.Tensor:
    v = torch.zeros(length)
    if 0 <= idx < length:
        v[idx] = 1.0
    return v


def use_case_index(use_case: str | None) -> int:
    if not use_case:
        return USE_CASES.index("other")
    uc = use_case.lower().strip()
    # Coarse mapping for aliases produced by features.rs.
    if "product_ad" in uc or uc in ("fashion", "food"):
        return USE_CASES.index("product_ad")
    if "cinematic" in uc or "broll" in uc or "b-roll" in uc:
        return USE_CASES.index("cinematic")
    if "social_reel" in uc or uc == "reel" or "social reel" in uc:
        return USE_CASES.index("social_reel")
    if "animation" in uc or uc == "gaming" or uc == "stylized":
        return USE_CASES.index("animation")
    if "talking_head" in uc or "avatar" in uc or "talking head" in uc:
        return USE_CASES.index("talking_head")
    if "cheap_bulk" in uc or "stock_footage" in uc:
        return USE_CASES.index("cheap_bulk")
    return USE_CASES.index("other")


def model_index(model_id: str) -> int:
    try:
        return MODEL_IDS.index(model_id)
    except ValueError:
        return -1  # unknown → zero one-hot


def aspect_index(bucket: str | None) -> int:
    if not bucket:
        return ASPECT_BUCKETS.index("standard")
    try:
        return ASPECT_BUCKETS.index(bucket)
    except ValueError:
        return ASPECT_BUCKETS.index("standard")


def encode_structured(
    use_case: str | None,
    model_id: str,
    duration_seconds: int,
    aspect_ratio_bucket: str | None,
    budget_sensitive: bool,
) -> torch.Tensor:
    """Concatenate categorical and numeric features into a single vector.
    Does NOT include the prompt embedding — see encode_input()."""
    duration_norm = max(0.0, min(1.0, float(duration_seconds) / 30.0))
    return torch.cat(
        [
            _onehot(use_case_index(use_case), len(USE_CASES)),
            _onehot(model_index(model_id), len(MODEL_IDS)),
            torch.tensor([duration_norm]),
            _onehot(aspect_index(aspect_ratio_bucket), len(ASPECT_BUCKETS)),
            torch.tensor([1.0 if budget_sensitive else 0.0]),
        ]
    )


def encode_input(
    prompt_embedding: torch.Tensor,
    use_case: str | None,
    model_id: str,
    duration_seconds: int,
    aspect_ratio_bucket: str | None,
    budget_sensitive: bool,
) -> torch.Tensor:
    """Build the full input vector for the reward head."""
    structured = encode_structured(
        use_case, model_id, duration_seconds, aspect_ratio_bucket, budget_sensitive
    )
    return torch.cat([prompt_embedding, structured])


# ── Reward head ───────────────────────────────────────────────────────────────


class RewardHead(nn.Module):
    """Small MLP: [INPUT_DIM] → 64 → ReLU → 1 → Sigmoid.
    ~26k parameters. CPU. ~1 ms per forward."""

    def __init__(self, input_dim: int = INPUT_DIM, hidden_dim: int = HIDDEN_DIM):
        super().__init__()
        self.net = nn.Sequential(
            nn.Linear(input_dim, hidden_dim),
            nn.ReLU(),
            nn.Linear(hidden_dim, 1),
            nn.Sigmoid(),
        )

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        return self.net(x).squeeze(-1)


# ── DPO-style preference loss ─────────────────────────────────────────────────


def dpo_loss(
    r_chosen: torch.Tensor, r_rejected: torch.Tensor, beta: float = 0.5
) -> torch.Tensor:
    """`-log sigmoid(beta · (r_chosen - r_rejected))` — Bradley-Terry over
    pre-sigmoid logits in spirit, applied to the reward scalars directly
    since our head already squashes to [0, 1]. Higher beta → sharper
    preference, slower learning at the boundaries."""
    return -torch.nn.functional.logsigmoid(beta * (r_chosen - r_rejected)).mean()


# ── Persistence ───────────────────────────────────────────────────────────────


@dataclass
class Checkpoint:
    """Everything needed to reload a trained head. Stored as a pickle so
    server.py can reload without invoking torch.save's restricted unpickler."""

    state_dict: dict
    input_dim: int
    hidden_dim: int
    version: str  # monotonic, used in /score responses for cache busting


def save(model: RewardHead, path: Path, version: str | None = None) -> str:
    """Save the model. Returns the version string written."""
    v = version or f"{int(time.time())}"
    ckpt = Checkpoint(
        state_dict={k: v.detach().cpu() for k, v in model.state_dict().items()},
        input_dim=INPUT_DIM,
        hidden_dim=HIDDEN_DIM,
        version=v,
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "wb") as f:
        pickle.dump(ckpt, f)
    return v


def load(path: Path) -> tuple[RewardHead, str]:
    """Load a saved head. Raises FileNotFoundError if path is missing."""
    with open(path, "rb") as f:
        ckpt: Checkpoint = pickle.load(f)
    model = RewardHead(input_dim=ckpt.input_dim, hidden_dim=ckpt.hidden_dim)
    model.load_state_dict(ckpt.state_dict)
    model.eval()
    return model, ckpt.version


# ── JSONL helpers ─────────────────────────────────────────────────────────────


def read_jsonl(path: Path) -> list[dict]:
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def write_jsonl(path: Path, rows: Iterable[dict]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w") as f:
        for row in rows:
            f.write(json.dumps(row) + "\n")
