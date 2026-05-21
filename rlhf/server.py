"""
FastAPI service that the router-rust process calls on every /route decision.

Endpoints:
    POST /score    score a list of candidate models for a given prompt
    POST /reload   reload reward_head.pkl from disk (called by 03_online_update)
    GET  /health   liveness + which version is loaded

Run with:
    uvicorn rlhf.server:app --host 127.0.0.1 --port 8090
"""
from __future__ import annotations

import hashlib
import logging
import os
from pathlib import Path
from threading import RLock

import torch
from fastapi import FastAPI, HTTPException
from pydantic import BaseModel, Field

from rlhf.model import (
    EMBEDDING_DIM,
    RewardHead,
    embed_prompts,
    encode_input,
    load,
)

logger = logging.getLogger("rlhf.server")
logging.basicConfig(level=os.environ.get("LOG_LEVEL", "INFO").upper())

MODEL_PATH = Path(__file__).resolve().parent / "models" / "reward_head.pkl"

app = FastAPI(title="glacier-rlhf-server", version="1.0")

# ── In-process state ──────────────────────────────────────────────────────────
# Guarded by _lock because /reload can race with /score. We hold the lock for
# the (cheap) pointer swap only; inference runs against a local reference so
# /score throughput isn't gated by /reload.

_lock = RLock()
_model: RewardHead | None = None
_version: str = "unloaded"

# Tiny LRU-ish prompt-embedding cache. ~5 ms saved per repeat prompt — matters
# because the demo flow re-sends similar prompts back-to-back.
_EMBED_CACHE_MAX = 512
_embed_cache: dict[str, torch.Tensor] = {}


def _try_load_model() -> None:
    """Load the model at startup; tolerate absence so the service comes up
    even before the first training run."""
    global _model, _version
    if not MODEL_PATH.exists():
        logger.warning("reward_head.pkl missing at %s; /score will 503 until /reload", MODEL_PATH)
        return
    try:
        m, v = load(MODEL_PATH)
        with _lock:
            _model = m
            _version = v
        logger.info("loaded reward head version=%s", v)
    except Exception as e:
        logger.exception("failed to load reward head: %s", e)


def _cached_embed(prompt: str) -> torch.Tensor:
    key = hashlib.sha256(prompt.encode("utf-8")).hexdigest()
    cached = _embed_cache.get(key)
    if cached is not None:
        return cached
    vec = embed_prompts([prompt])[0]
    if len(_embed_cache) >= _EMBED_CACHE_MAX:
        # Drop one arbitrary entry — good enough for an MVP.
        _embed_cache.pop(next(iter(_embed_cache)))
    _embed_cache[key] = vec
    return vec


@app.on_event("startup")
def _startup() -> None:
    # Warm the embedder so the first /score call doesn't pay the cold-start.
    logger.info("warming sentence-transformer …")
    embed_prompts(["warm-up"])
    _try_load_model()
    logger.info("rlhf-server ready")


# ── Schemas ───────────────────────────────────────────────────────────────────


class Features(BaseModel):
    duration_seconds: int = 5
    aspect_ratio_bucket: str | None = None
    budget_sensitive: bool = False


class ScoreRequest(BaseModel):
    prompt: str = Field(..., min_length=1)
    use_case: str | None = None
    features: Features = Field(default_factory=Features)
    candidates: list[str] = Field(..., min_length=1)


class ScoreResponse(BaseModel):
    predictions: dict[str, float]
    model_version: str


# ── Routes ────────────────────────────────────────────────────────────────────


@app.get("/health")
def health() -> dict:
    with _lock:
        loaded = _model is not None
        v = _version
    return {
        "status": "ok" if loaded else "no_model",
        "model_loaded": loaded,
        "model_version": v,
        "embedding_dim": EMBEDDING_DIM,
        "embed_cache_size": len(_embed_cache),
    }


@app.post("/reload")
def reload_model() -> dict:
    _try_load_model()
    with _lock:
        if _model is None:
            raise HTTPException(status_code=503, detail="model not loaded")
        return {"status": "ok", "model_version": _version}


@app.post("/score", response_model=ScoreResponse)
def score(req: ScoreRequest) -> ScoreResponse:
    with _lock:
        model = _model
        version = _version
    if model is None:
        raise HTTPException(status_code=503, detail="model not loaded")

    embedding = _cached_embed(req.prompt)

    inputs = torch.stack(
        [
            encode_input(
                embedding,
                req.use_case,
                model_id,
                req.features.duration_seconds,
                req.features.aspect_ratio_bucket,
                req.features.budget_sensitive,
            )
            for model_id in req.candidates
        ]
    )
    with torch.no_grad():
        preds = model(inputs).tolist()

    return ScoreResponse(
        predictions={mid: float(p) for mid, p in zip(req.candidates, preds)},
        model_version=version,
    )
