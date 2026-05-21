# Glacier RLHF Pipeline

A $0-budget, CPU-only reward-model pipeline that bootstraps from synthetic
preferences and learns from real user feedback flowing through Glacier's
`/v1/routing/feedback` endpoint. The router calls this service per `/route`
decision to blend a learned `predicted_reward` into its bandit score.

## Architecture in one sentence

```
prompts → sentence-transformer (all-MiniLM-L6-v2) → MLP reward head → score per model
                                                          ▲
                                                          │  online SGD step
                                                          │
                                       routing_feedback  ─┘
```

The model: `nn.Sequential(Linear(384 + use_case + model_id + features, 64), ReLU,
Linear(64, 1), Sigmoid)`. Trained with DPO-style preference loss:
`-log σ(β · (r_chosen − r_rejected))`. ~26k parameters. CPU.

## Layout

```
rlhf/
  server.py             FastAPI service on :8090. /score, /reload, /health.
  scripts/
    01_generate_synthetic_prefs.py
    02_train_reward_model.py
    03_online_update.py
    04_eval.py
  data/                 prompts.jsonl, preferences_synthetic.jsonl, eval.jsonl, embeddings cache
  models/               reward_head.pkl (gitignored)
  requirements.txt
```

## Setup

```bash
cd /Users/Glacier/Developer/glacier
python3 -m venv rlhf/.venv
source rlhf/.venv/bin/activate

# torch CPU wheel — keeps install small and avoids the CUDA download
pip install --index-url https://download.pytorch.org/whl/cpu torch
pip install -r rlhf/requirements.txt
```

The first `sentence-transformers` import downloads `all-MiniLM-L6-v2` from
Hugging Face (~22 MB) into `~/.cache/huggingface/`. One-time.

## End-to-end

```bash
# 0. Ensure Postgres has Glacier's schema and the new migration
make migrate-local

# 1. Generate ~120 prompts + ~800 synthetic preference pairs
python rlhf/scripts/01_generate_synthetic_prefs.py

# 2. Train reward head, warm-fill learned_reward_scores table
python rlhf/scripts/02_train_reward_model.py
#  → rlhf/models/reward_head.pkl
#  → learned_reward_scores rows in Postgres

# 3. Eval — holdout accuracy + use-case top-1 hit rate
python rlhf/scripts/04_eval.py

# 4. Run the service the router talks to
make rlhf-serve          # uvicorn rlhf.server:app --port 8090
# or
uvicorn rlhf.server:app --host 127.0.0.1 --port 8090

# 5. (In another terminal) online updater — polls routing_feedback,
#    SGD step on each new row, hot-reloads the server
make rlhf-online
```

## Synthetic prior rules

Documented here so the bootstrap behaviour is auditable. Script 01 writes
preference pairs derived from `model_registry.best_for` + per-use-case quality
weighting:

- `product_ad`: prefer high `quality_score` + low cost.
- `cinematic`: prefer high `quality_score` + tolerate cost.
- `social_reel`: prefer low latency + low cost.
- `animation`: prefer models with `animation` in `best_for`.
- `cheap_bulk`: prefer the cheapest model with `best_for` match.
- Anything else: weight quality 0.4, cost 0.3, reliability 0.3.

If a model is not in the use case's `best_for`, it's a candidate but
synthetic pairs always prefer the in-`best_for` model when one exists. This
encodes the "for this use case, this model is good" prior.

## Integration with router-rust

The router calls `POST http://127.0.0.1:8090/score` per `/route` request:

```json
{
  "prompt": "Cinematic product shot of a watch",
  "use_case": "product_ad",
  "features": {
    "duration_seconds": 5,
    "aspect_ratio_bucket": "vertical",
    "budget_sensitive": false
  },
  "candidates": ["fal_kling_video", "replicate_veo_lite", "fal_fast_reel"]
}
```

Response:

```json
{
  "predictions": {
    "fal_kling_video":    0.78,
    "replicate_veo_lite": 0.71,
    "fal_fast_reel":      0.66
  },
  "model_version": "1700000000-42"
}
```

Timeout: 50 ms. On timeout/error/server-down, router falls back to the
`learned_reward_scores` table populated by script 02. If that's empty too,
the router silently drops the `learned_adj` term (degrades to today's
behaviour).

## Online update loop

`03_online_update.py`:

1. Polls `routing_feedback` every 5 s for rows newer than the last cursor.
2. For each batch, joins to `routing_events` to get the prompt + chosen model.
3. Constructs preference pairs: chosen model (high-reward) vs the
   lowest-reward alternative observed for the same use case in the last hour.
4. Runs 1–5 SGD steps on the reward head with β=0.5.
5. Saves `reward_head.pkl`, POSTs `/reload` to rlhf-server, recomputes the
   `learned_reward_scores` cache.

Total compute per update: <1 s. Loop closes visibly within 5–10 s of a UI
feedback submission.

## Limitations / honest caveats

- Synthetic priors decide v1's initial behaviour; bias in script 01 → bias
  in the bootstrap.
- The reward head sees a 384-dim frozen sentence embedding, not the full
  prompt text. Subtle semantic cues outside the embedding's training
  distribution will be missed.
- The fallback table is per-(use_case, model_id) — when the server is down
  the router can't use prompt embeddings, so semantic similarity within a
  use case is lost until the server comes back.
- This is **not** an LLM fine-tune. The "model" is a 26k-parameter MLP. If
  an investor asks "what LLM did you train" the honest answer is "this is
  the right shape of model for ranking over a fixed catalogue — no LLM
  fine-tune was the right engineering call."
