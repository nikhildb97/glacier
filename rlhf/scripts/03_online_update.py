"""
Long-lived poller that watches routing_feedback for new rows, derives
preference pairs from real user feedback, runs a few SGD steps on the reward
head, and hot-reloads the rlhf-server.

Loop cadence: POLL_INTERVAL_SECONDS (default 5). Ctrl-C exits cleanly.

The loop:
    1. Read latest_seen_id from the local cursor file.
    2. SELECT new routing_feedback rows newer than that, joined to
       routing_events to recover prompt + chosen_model.
    3. For each new (use_case, prompt, chosen_model) row, find the WORST
       (lowest-reward) alternative seen for that use case in the last hour
       to use as `rejected_model`.
    4. Run 1–5 SGD steps on those new pairs.
    5. Save reward_head.pkl, POST /reload to rlhf-server, recompute
       learned_reward_scores fallback cache.
    6. Write cursor.
"""
from __future__ import annotations

import os
import signal
import sys
import time
from pathlib import Path

import httpx
import psycopg2.extras
import torch
import torch.optim as optim

sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent))

from rlhf.db import connect  # noqa: E402
from rlhf.model import (  # noqa: E402
    MODEL_IDS,
    RewardHead,
    dpo_loss,
    embed_prompts,
    encode_input,
    load,
    save,
)

DATA_DIR = Path(__file__).resolve().parent.parent / "data"
MODELS_DIR = Path(__file__).resolve().parent.parent / "models"
CURSOR_PATH = DATA_DIR / "online_cursor.txt"
RLHF_SERVER_URL = os.environ.get("RLHF_SERVER_URL", "http://127.0.0.1:8090")
POLL_INTERVAL_SECONDS = float(os.environ.get("RLHF_ONLINE_POLL_S", "5"))
SGD_STEPS_PER_BATCH = int(os.environ.get("RLHF_ONLINE_SGD_STEPS", "3"))
LR = 5e-4
BETA = 0.5

_running = True


def _sigterm(_sig, _frame):
    global _running
    _running = False
    print("shutting down online updater …")


signal.signal(signal.SIGINT, _sigterm)
signal.signal(signal.SIGTERM, _sigterm)


def read_cursor() -> str:
    if CURSOR_PATH.exists():
        return CURSOR_PATH.read_text().strip()
    return "1970-01-01T00:00:00+00:00"


def write_cursor(ts: str) -> None:
    CURSOR_PATH.parent.mkdir(parents=True, exist_ok=True)
    CURSOR_PATH.write_text(ts)


def fetch_new_feedback(since_iso: str) -> list[dict]:
    """Return rows of (feedback_id, created_at, use_case, prompt, chosen_model,
    reward) for routing_feedback rows newer than `since_iso`."""
    with connect() as conn:
        with conn.cursor(cursor_factory=psycopg2.extras.RealDictCursor) as cur:
            cur.execute(
                """
                SELECT
                    rf.id::text          AS feedback_id,
                    rf.created_at        AS created_at,
                    re.use_case          AS use_case,
                    re.prompt            AS prompt,
                    re.chosen_model      AS chosen_model,
                    (rf.computed_reward->>'total_reward')::float AS total_reward,
                    re.adaptive_metadata AS adaptive_metadata
                FROM routing_feedback rf
                JOIN routing_events  re ON re.request_id = rf.request_id
                WHERE rf.created_at > %s::timestamptz
                  AND re.chosen_model IS NOT NULL
                  AND re.prompt IS NOT NULL
                ORDER BY rf.created_at ASC
                LIMIT 200
                """,
                (since_iso,),
            )
            return list(cur.fetchall())


def fetch_recent_alternatives(use_case: str) -> dict[str, float]:
    """Return {model_slug: avg_reward} for all models other than `chosen` that
    have feedback in the last hour for the same use case."""
    out: dict[str, float] = {}
    with connect() as conn:
        with conn.cursor() as cur:
            cur.execute(
                """
                SELECT re.chosen_model,
                       AVG((rf.computed_reward->>'total_reward')::float) AS avg_r
                FROM routing_feedback rf
                JOIN routing_events  re ON re.request_id = rf.request_id
                WHERE re.use_case = %s
                  AND rf.created_at > now() - interval '1 hour'
                  AND re.chosen_model IS NOT NULL
                GROUP BY re.chosen_model
                """,
                (use_case,),
            )
            for slug, avg_r in cur.fetchall():
                if slug in MODEL_IDS:
                    out[slug] = float(avg_r or 0.0)
    return out


def _features_from_state(adaptive_metadata: dict | None) -> dict:
    """Extract the three features we care about from routing_events.adaptive_metadata.
    Falls back to defaults when the metadata isn't shaped as expected."""
    if not adaptive_metadata:
        return {"duration_seconds": 5, "aspect_ratio_bucket": None, "budget_sensitive": False}
    state = adaptive_metadata.get("state_features") or {}
    return {
        "duration_seconds": int(state.get("duration_seconds", 5)),
        "aspect_ratio_bucket": state.get("aspect_ratio_category"),
        "budget_sensitive": bool(state.get("cost_sensitive", False)),
    }


def build_pairs_from_feedback(rows: list[dict]) -> list[dict]:
    pairs: list[dict] = []
    for row in rows:
        uc = row["use_case"]
        chosen = row["chosen_model"]
        if chosen not in MODEL_IDS:
            continue
        alts = fetch_recent_alternatives(uc)
        alts.pop(chosen, None)
        if not alts:
            # No recent alternatives — fall back to "rejected = lowest-cost
            # other model that isn't in best_for" as a weak negative.
            others = [m for m in MODEL_IDS if m != chosen]
            if not others:
                continue
            rejected = others[0]
        else:
            # Treat the chosen as winner only if its reward beat the alternative's.
            chosen_reward = row.get("total_reward") or 0.5
            worst_alt, worst_alt_r = min(alts.items(), key=lambda kv: kv[1])
            if chosen_reward <= worst_alt_r:
                # User said the chosen was bad — flip the pair.
                rejected = chosen
                chosen = worst_alt
            else:
                rejected = worst_alt
        pairs.append(
            {
                "prompt": row["prompt"],
                "use_case": uc,
                "features": _features_from_state(row.get("adaptive_metadata")),
                "chosen_model": chosen,
                "rejected_model": rejected,
            }
        )
    return pairs


def sgd_step(model: RewardHead, pairs: list[dict]) -> tuple[float, float]:
    if not pairs:
        return 0.0, 0.0
    embeddings = embed_prompts([p["prompt"] for p in pairs])
    chosen, rejected = [], []
    for emb, pair in zip(embeddings, pairs):
        feats = pair["features"]
        chosen.append(
            encode_input(
                emb,
                pair["use_case"],
                pair["chosen_model"],
                feats["duration_seconds"],
                feats["aspect_ratio_bucket"],
                feats["budget_sensitive"],
            )
        )
        rejected.append(
            encode_input(
                emb,
                pair["use_case"],
                pair["rejected_model"],
                feats["duration_seconds"],
                feats["aspect_ratio_bucket"],
                feats["budget_sensitive"],
            )
        )
    chosen_x = torch.stack(chosen)
    rejected_x = torch.stack(rejected)
    optimizer = optim.Adam(model.parameters(), lr=LR)
    last_loss = 0.0
    for _ in range(SGD_STEPS_PER_BATCH):
        model.train()
        optimizer.zero_grad()
        r_chosen = model(chosen_x)
        r_rejected = model(rejected_x)
        loss = dpo_loss(r_chosen, r_rejected, beta=BETA)
        loss.backward()
        optimizer.step()
        last_loss = float(loss.item())
    model.eval()
    with torch.no_grad():
        acc = float((model(chosen_x) > model(rejected_x)).float().mean().item())
    return last_loss, acc


def refresh_fallback_cache(model: RewardHead, fresh_pairs: list[dict]) -> None:
    """Recompute learned_reward_scores for use cases touched by this batch."""
    if not fresh_pairs:
        return
    use_cases = sorted({p["use_case"] for p in fresh_pairs})
    rows: list[tuple[str, str, float, int]] = []
    model.eval()
    with torch.no_grad():
        for uc in use_cases:
            ps = [p for p in fresh_pairs if p["use_case"] == uc]
            embs = embed_prompts([p["prompt"] for p in ps])
            for model_id in MODEL_IDS:
                xs = [
                    encode_input(
                        emb,
                        uc,
                        model_id,
                        p["features"]["duration_seconds"],
                        p["features"]["aspect_ratio_bucket"],
                        p["features"]["budget_sensitive"],
                    )
                    for emb, p in zip(embs, ps)
                ]
                pred = float(model(torch.stack(xs)).mean().item())
                rows.append((uc, model_id, pred, len(ps)))
    with connect() as conn:
        with conn.cursor() as cur:
            cur.executemany(
                """
                INSERT INTO learned_reward_scores
                    (use_case, model_id, predicted_reward, sample_count, updated_at)
                VALUES (%s, %s, %s, %s, now())
                ON CONFLICT (use_case, model_id) DO UPDATE
                SET predicted_reward = EXCLUDED.predicted_reward,
                    sample_count    = learned_reward_scores.sample_count + EXCLUDED.sample_count,
                    updated_at      = now()
                """,
                rows,
            )
        conn.commit()


def reload_server() -> None:
    try:
        r = httpx.post(f"{RLHF_SERVER_URL}/reload", timeout=2.0)
        if r.status_code != 200:
            print(f"  /reload returned {r.status_code}: {r.text}")
        else:
            print(f"  /reload ok → version={r.json().get('model_version')}")
    except Exception as e:
        print(f"  /reload failed: {e} (server probably down — will retry next tick)")


def tick(model: RewardHead) -> None:
    cursor = read_cursor()
    rows = fetch_new_feedback(cursor)
    if not rows:
        return
    pairs = build_pairs_from_feedback(rows)
    loss, acc = sgd_step(model, pairs)
    print(
        f"online: {len(rows)} new feedback rows → {len(pairs)} pairs"
        f"  loss={loss:.4f}  acc={acc:.3f}"
    )
    save(model, MODELS_DIR / "reward_head.pkl")
    refresh_fallback_cache(model, pairs)
    reload_server()
    write_cursor(rows[-1]["created_at"].isoformat())


def main() -> None:
    model_path = MODELS_DIR / "reward_head.pkl"
    if not model_path.exists():
        raise SystemExit("run scripts/02_train_reward_model.py first")
    model, version = load(model_path)
    print(f"loaded reward head version={version}")
    print(f"polling {RLHF_SERVER_URL} every {POLL_INTERVAL_SECONDS}s (Ctrl-C to stop)")
    while _running:
        try:
            tick(model)
        except Exception as e:
            print(f"  tick error: {e}")
        time.sleep(POLL_INTERVAL_SECONDS)
    save(model, MODELS_DIR / "reward_head.pkl")
    print("saved final model. bye.")


if __name__ == "__main__":
    main()
