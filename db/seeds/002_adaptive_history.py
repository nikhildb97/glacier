#!/usr/bin/env python3
"""
002_adaptive_history.py — Synthetic adaptive routing history for local demos.

*** SAFE FOR LOCAL DEVELOPMENT ONLY.  DO NOT RUN AGAINST PRODUCTION. ***

Inserts N routing_events rows (default 80) covering 6 video use cases and
5 models, then routing_feedback for ~70% of them.  Re-running is safe:
existing synthetic rows (request_id LIKE 'synth-%') are deleted first.

Data includes:
  • Candidate score breakdowns per request
  • Chosen model, provider, route type
  • Worker telemetry (latency, cost, final_status, provider_error)
  • Adaptive / bandit metadata with propensity_score
  • RLHF comment, label, score
  • Computed reward (mirrors Go reward formula exactly)
  • Parsed RLHF features

Usage:
  python3 db/seeds/002_adaptive_history.py
  python3 db/seeds/002_adaptive_history.py --rows 200
  python3 db/seeds/002_adaptive_history.py --dry-run     # print row counts only

  make seed-history
  make seed-history N=200

Requires: pip install psycopg2-binary
DATABASE_URL is read from the environment or .env / ../../.env / ../../../.env.
"""

from __future__ import annotations

import argparse
import json
import math
import os
import random
import sys
import uuid
from datetime import datetime, timezone, timedelta
from pathlib import Path
from typing import Any

try:
    import psycopg2
    import psycopg2.extras
except ImportError:
    sys.exit("psycopg2 not found. Install with:  pip install psycopg2-binary")

DEMO_USER_ID = "11111111-1111-1111-1111-111111111111"
MOCK_BASE_URL = "https://example.com/mock"

# ── Model registry (mirrors 001_seed.sql) ─────────────────────────────────────

MODELS: dict[str, dict] = {
    "fal_kling_video": {
        "provider": "fal",
        "quality": 8.7,
        "reliability": 0.94,
        "avg_cost_cents": 72,
        "avg_latency_s": 90,
        "best_for": {"product_ad", "cinematic", "social_reel"},
    },
    "replicate_veo_lite": {
        "provider": "replicate",
        "quality": 9.1,
        "reliability": 0.90,
        "avg_cost_cents": 98,
        "avg_latency_s": 125,
        "best_for": {"cinematic", "motion_heavy", "social_reel"},
    },
    "runpod_wan_budget": {
        "provider": "runpod",
        "quality": 7.4,
        "reliability": 0.86,
        "avg_cost_cents": 41,
        "avg_latency_s": 165,
        "best_for": {"social_reel", "text_logo_rendering"},
    },
    "fal_fast_reel": {
        "provider": "fal",
        "quality": 8.0,
        "reliability": 0.88,
        "avg_cost_cents": 79,
        "avg_latency_s": 60,
        "best_for": {"social_reel", "product_ad"},
    },
    "replicate_animatrix": {
        "provider": "replicate",
        "quality": 8.3,
        "reliability": 0.82,
        "avg_cost_cents": 65,
        "avg_latency_s": 110,
        "best_for": {"character_animation", "motion_heavy"},
    },
}

ALL_SLUGS = list(MODELS.keys())
_MAX_COST_CENTS = max(m["avg_cost_cents"] for m in MODELS.values())
_MAX_LATENCY_S  = max(m["avg_latency_s"]  for m in MODELS.values())

# ── Use-case profiles ─────────────────────────────────────────────────────────

USE_CASES: dict[str, dict] = {
    "cinematic": {
        "model_weights": [
            ("replicate_veo_lite", 0.45),
            ("fal_kling_video",    0.35),
            ("replicate_animatrix",0.12),
            ("fal_fast_reel",      0.05),
            ("runpod_wan_budget",  0.03),
        ],
        "prompts": [
            "cinematic aerial shot of mountain range at sunrise with golden hour lighting",
            "dramatic cinematic scene with rain and reflections on city streets at night",
            "slow motion close-up of ocean waves crashing against rocky coastline",
        ],
        "rlhf_positive": [
            ("Great cinematic quality, realistic lighting and depth throughout",   0.88),
            ("Excellent production value, looks professional and polished",         0.85),
            ("smooth camera motion, perfect for our film project",                 0.80),
        ],
        "rlhf_negative": [
            ("motion was slightly unnatural in the second half",                   0.38),
            ("not quite the cinematic feel I wanted, colors seem off",             0.30),
            ("slow to generate but the output was acceptable overall",             0.50),
        ],
        "latency_mult": 1.20,
        "cost_mult":    1.15,
        "success_rate": 0.92,
        "error_rate":   0.05,
        "policy":       "highest_quality",
    },
    "product_ad": {
        "model_weights": [
            ("fal_kling_video",    0.40),
            ("fal_fast_reel",      0.35),
            ("replicate_veo_lite", 0.20),
            ("runpod_wan_budget",  0.05),
        ],
        "prompts": [
            "product showcase video for premium wireless headphones, clean white background",
            "dynamic product ad for running shoes with motion blur effects",
            "lifestyle product video for skincare brand with natural soft lighting",
        ],
        "rlhf_positive": [
            ("Product looks sharp and the branding is clear throughout",           0.87),
            ("Good color accuracy and excellent lighting for a product shot",       0.82),
            ("excellent for ad campaigns, very professional and clean output",      0.90),
        ],
        "rlhf_negative": [
            ("motion was jittery for a product shot, not ideal",                   0.35),
            ("the logo rendering was slightly off in the corner",                  0.40),
            ("did not follow the prompt exactly, wrong background color",           0.28),
        ],
        "latency_mult": 0.90,
        "cost_mult":    1.00,
        "success_rate": 0.90,
        "error_rate":   0.06,
        "policy":       "balanced",
    },
    "social_reel": {
        "model_weights": [
            ("fal_fast_reel",      0.45),
            ("runpod_wan_budget",  0.30),
            ("fal_kling_video",    0.20),
            ("replicate_veo_lite", 0.05),
        ],
        "prompts": [
            "upbeat social media reel for fitness brand with energetic pacing",
            "trendy fashion reel for Instagram with quick cuts and vibrant colors",
            "food brand social reel with close-up product shots and warm tones",
        ],
        "rlhf_positive": [
            ("Fast turnaround, great quality for social media content",            0.83),
            ("smooth and punchy transitions, exactly right for the reel",          0.86),
            ("good energy and pacing, worked perfectly for social",                0.78),
        ],
        "rlhf_negative": [
            ("blurry in the second half of the video",                             0.32),
            ("wrong aspect ratio for our social format",                           0.25),
            ("character inconsistent throughout the reel",                         0.30),
        ],
        "latency_mult": 0.70,
        "cost_mult":    0.75,
        "success_rate": 0.88,
        "error_rate":   0.08,
        "policy":       "fastest",
    },
    "character_animation": {
        "model_weights": [
            ("replicate_animatrix", 0.50),
            ("fal_kling_video",     0.30),
            ("replicate_veo_lite",  0.20),
        ],
        "prompts": [
            "3D animated character walking through a forest with consistent face and outfit",
            "animated humanoid robot explaining a concept with expressive movements",
            "cartoon character dancing sequence with consistent proportions and style",
        ],
        "rlhf_positive": [
            ("Character consistency was excellent throughout the entire sequence",  0.91),
            ("smooth character motion and expressive face, great frame preservation",0.88),
            ("great job maintaining the character design across all frames",        0.85),
        ],
        "rlhf_negative": [
            ("face changed mid-sequence inconsistently, very noticeable",           0.22),
            ("character looked different in each scene, not usable",               0.18),
            ("jitter in character movement during the fast sections",              0.35),
        ],
        "latency_mult": 1.30,
        "cost_mult":    1.10,
        "success_rate": 0.85,
        "error_rate":   0.10,
        "policy":       "highest_quality",
    },
    "motion_heavy": {
        "model_weights": [
            ("fal_kling_video",    0.45),
            ("replicate_veo_lite", 0.35),
            ("fal_fast_reel",      0.20),
        ],
        "prompts": [
            "high-speed car chase through city streets at night with motion blur",
            "extreme sports montage with skateboarding and BMX tricks",
            "wildlife video of a cheetah sprinting across the savanna in slow motion",
        ],
        "rlhf_positive": [
            ("Motion looked natural and fluid throughout the entire sequence",      0.86),
            ("impressive handling of fast-paced scenes, no visible artifacts",     0.89),
            ("smooth slow-motion effect with excellent detail retention",           0.84),
        ],
        "rlhf_negative": [
            ("jitter in fast movement sections, very distracting",                 0.30),
            ("unnatural motion at high speed, looks artificial",                   0.26),
            ("flickering during the action sequence at the end",                   0.34),
        ],
        "latency_mult": 1.10,
        "cost_mult":    1.05,
        "success_rate": 0.87,
        "error_rate":   0.08,
        "policy":       "balanced",
    },
    "text_logo_rendering": {
        "model_weights": [
            ("runpod_wan_budget",   0.40),
            ("fal_fast_reel",       0.35),
            ("replicate_animatrix", 0.25),
        ],
        "prompts": [
            "animated logo reveal for tech startup with clean minimal style",
            "bold typography animation for podcast intro with particle effects",
            "brand logo morphing animation with smooth transitions",
        ],
        "rlhf_positive": [
            ("Text was crisp and perfectly readable throughout the animation",      0.84),
            ("logo rendered perfectly with no artifacts or distortion",            0.87),
            ("excellent font rendering, matched our brand guidelines exactly",     0.82),
        ],
        "rlhf_negative": [
            ("wrong format for our needs, expected 16:9 not 9:16",                0.20),
            ("cost was too high relative to the output quality",                   0.40),
            ("distorted text in corners, not usable for production",              0.18),
        ],
        "latency_mult": 0.85,
        "cost_mult":    0.80,
        "success_rate": 0.86,
        "error_rate":   0.09,
        "policy":       "cheapest",
    },
}

# ── Reward formula (mirrors apps/api-go/cmd/api/routing_feedback.go) ──────────

_WEIGHT_RLHF    = 0.60
_WEIGHT_LATENCY = 0.20
_WEIGHT_COST    = 0.20
_LATENCY_REF_MS = 60_000.0
_COST_REF_USD   = 5.0


def _clamp(v: float, lo: float, hi: float) -> float:
    return max(lo, min(hi, v))


def compute_reward(
    rlhf_score: float,
    latency_ms: float,
    cost_usd: float,
    provider_error: bool,
    query_success: bool,
) -> dict:
    rlhf_comp = rlhf_score
    if provider_error:
        rlhf_comp = min(rlhf_comp, 0.10)
    elif not query_success:
        rlhf_comp = min(rlhf_comp, 0.20)

    lat_comp  = _clamp(1.0 - latency_ms / _LATENCY_REF_MS, 0.0, 1.0)
    cost_comp = _clamp(1.0 - cost_usd    / _COST_REF_USD,  0.0, 1.0)

    total = _clamp(
        _WEIGHT_RLHF    * rlhf_comp
        + _WEIGHT_LATENCY * lat_comp
        + _WEIGHT_COST    * cost_comp,
        0.0, 1.0,
    )
    return {
        "total_reward":       round(total, 4),
        "rlhf_component":     round(rlhf_comp, 4),
        "latency_component":  round(lat_comp,  4),
        "cost_component":     round(cost_comp, 4),
        "weights":            {"rlhf": _WEIGHT_RLHF, "latency": _WEIGHT_LATENCY, "cost": _WEIGHT_COST},
        "breakdown": {
            "rlhf_contribution":    round(_WEIGHT_RLHF    * rlhf_comp, 4),
            "latency_contribution": round(_WEIGHT_LATENCY * lat_comp,  4),
            "cost_contribution":    round(_WEIGHT_COST    * cost_comp, 4),
        },
    }


# ── Candidate scoring (balanced weights, mirrors router-rust heuristic) ───────

_SCORE_WEIGHTS = {
    "quality":       0.40,
    "cost":          0.25,
    "latency":       0.20,
    "use_case_match":0.10,
    "reliability":   0.05,
}


def _candidate_score(slug: str, use_case: str, jitter: float = 0.0) -> dict:
    m = MODELS[slug]
    q  = (m["quality"]       / 10.0)
    c  = 1.0 - m["avg_cost_cents"]    / _MAX_COST_CENTS
    la = 1.0 - m["avg_latency_s"]     / _MAX_LATENCY_S
    uc = 1.0 if use_case in m["best_for"] else 0.30
    r  = m["reliability"]

    score_breakdown = {
        "quality":        round(q,  4),
        "cost":           round(c,  4),
        "latency":        round(la, 4),
        "use_case_match": round(uc, 4),
        "reliability":    round(r,  4),
        # adaptive extensions (static routing → zeros)
        "feedback_adjustment": 0.0,
        "bandit_bonus":        0.0,
        "final_score": round(
            _SCORE_WEIGHTS["quality"]        * q
            + _SCORE_WEIGHTS["cost"]         * c
            + _SCORE_WEIGHTS["latency"]      * la
            + _SCORE_WEIGHTS["use_case_match"] * uc
            + _SCORE_WEIGHTS["reliability"]  * r
            + jitter,
            4,
        ),
    }
    return {
        "model_slug":               slug,
        "provider":                 m["provider"],
        "final_score":              score_breakdown["final_score"],
        "score_breakdown":          score_breakdown,
        "estimated_cost_cents":     m["avg_cost_cents"],
        "estimated_latency_seconds":m["avg_latency_s"],
        "was_selected":             False,
        "was_fallback":             False,
    }


# ── Env / DB helpers ──────────────────────────────────────────────────────────

def load_env(search: tuple[str, ...] = (".env", "../../.env", "../../../.env")) -> None:
    for p in search:
        path = Path(p)
        if not path.exists():
            continue
        for line in path.read_text().splitlines():
            line = line.strip()
            if not line or line.startswith("#") or "=" not in line:
                continue
            k, _, v = line.partition("=")
            os.environ.setdefault(k.strip(), v.strip().strip('"').strip("'"))
        return


# ── Row generation ─────────────────────────────────────────────────────────────

def _weighted_choice(pairs: list[tuple[str, float]]) -> str:
    slugs, weights = zip(*pairs)
    return random.choices(slugs, weights=weights, k=1)[0]


def _generate_event(use_case: str, ts: datetime) -> tuple[dict, dict | None]:
    """Return (routing_event_row, routing_feedback_row_or_None)."""
    profile   = USE_CASES[use_case]
    chosen    = _weighted_choice(profile["model_weights"])
    m         = MODELS[chosen]
    req_id    = f"synth-{uuid.uuid4()}"

    # ── Candidate list (3–5 models, always including chosen) ──────────────────
    pool = [chosen] + random.sample([s for s in ALL_SLUGS if s != chosen], k=min(3, len(ALL_SLUGS)-1))
    candidates = []
    for slug in pool:
        jitter = random.gauss(0, 0.02)
        c = _candidate_score(slug, use_case, jitter)
        candidates.append(c)

    # Ensure chosen has the highest score (exploitation) or a random score (exploration)
    epsilon        = 0.10
    n_candidates   = len(candidates)
    was_exploration = random.random() < 0.15

    chosen_cand = next(c for c in candidates if c["model_slug"] == chosen)
    if not was_exploration:
        # Make chosen candidate win
        max_other = max((c["final_score"] for c in candidates if c["model_slug"] != chosen), default=0.0)
        if chosen_cand["final_score"] <= max_other:
            chosen_cand["final_score"]                = round(max_other + random.uniform(0.02, 0.08), 4)
            chosen_cand["score_breakdown"]["final_score"] = chosen_cand["final_score"]

    chosen_cand["was_selected"] = True

    # ── Adaptive / bandit metadata ────────────────────────────────────────────
    ps = (epsilon / n_candidates) if was_exploration else (1 - epsilon + epsilon / n_candidates)
    bandit_meta = {
        "policy_name":        "epsilon-greedy",
        "exploration_rate":   epsilon,
        "was_exploration":    was_exploration,
        "arm_index":          next(i for i, c in enumerate(candidates) if c["was_selected"]),
        "arm_score":          chosen_cand["final_score"],
        "context_features":   ["use_case", "reliability", "cost", "latency"],
        "propensity_score":   round(ps, 4),
        "selected_action_id": str(uuid.uuid4()),
        "selection_reason":   "exploration" if was_exploration else "exploit_highest_reward",
        "beta":               0.0,
        "predicted_reward":   round(chosen_cand["final_score"] * 0.85, 4),
        "uncertainty":        round(random.uniform(0.15, 0.35), 3),
        "final_bandit_score": chosen_cand["final_score"],
        "sampled_reward":     0.0,
        "drift_score":        round(random.uniform(0.0, 0.15), 3),
        "effective_epsilon":  epsilon,
    }

    # ── Telemetry ─────────────────────────────────────────────────────────────
    is_error   = random.random() < profile["error_rate"]
    is_success = (not is_error) and (random.random() < profile["success_rate"])
    final_status = "succeeded" if is_success else ("failed" if not is_error else "failed")

    lat_ms = round(
        m["avg_latency_s"] * 1000 * profile["latency_mult"] * random.uniform(0.8, 1.3)
    )
    telemetry = {
        "worker_started_at":    (ts + timedelta(seconds=1)).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "provider_attempted_at":(ts + timedelta(seconds=2)).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "completed_at":         (ts + timedelta(milliseconds=lat_ms + 2000)).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "final_status":         final_status,
        "retry_count":          1 if (is_error and random.random() < 0.4) else 0,
        "provider_error":       is_error,
        "latency_ms":           lat_ms,
        "result_reference":     f"{MOCK_BASE_URL}/{req_id}.mp4" if is_success else None,
    }

    scoring_breakdown = {
        "weights":    _SCORE_WEIGHTS,
        "candidates": candidates,
    }

    event_row = {
        "request_id":        req_id,
        "user_id":           DEMO_USER_ID,
        "prompt":            random.choice(profile["prompts"]),
        "use_case":          use_case,
        "candidate_models":  json.dumps(candidates),
        "chosen_model":      chosen,
        "chosen_provider":   m["provider"],
        "chosen_route":      profile["policy"],
        "scoring_breakdown": json.dumps(scoring_breakdown),
        "adaptive_metadata": json.dumps(bandit_meta),
        "telemetry":         json.dumps(telemetry),
        "created_at":        ts.strftime("%Y-%m-%dT%H:%M:%SZ"),
    }

    # ── Feedback (~70% of events) ──────────────────────────────────────────────
    if random.random() > 0.70:
        return event_row, None

    sentiment = "positive" if (is_success and random.random() < 0.72) else "negative"
    comment_pool = profile[f"rlhf_{sentiment}"]
    comment_text, rlhf_score = random.choice(comment_pool)

    # Add small jitter to RLHF score
    rlhf_score = _clamp(rlhf_score + random.gauss(0, 0.04), 0.05, 0.99)
    user_sat   = _clamp(rlhf_score + random.gauss(0, 0.06), 0.05, 0.99)

    cost_usd   = round(m["avg_cost_cents"] / 100 * profile["cost_mult"] * random.uniform(0.85, 1.20), 4)
    query_ok   = is_success and not is_error

    reward = compute_reward(rlhf_score, lat_ms, cost_usd, is_error, query_ok)

    parsed_features = {
        "sentiment":        sentiment,
        "quality_signal":   round(rlhf_score * 0.9 + random.uniform(-0.05, 0.05), 3),
        "keywords_positive": (["great", "smooth", "clear"] if sentiment == "positive" else []),
        "keywords_negative": (["jitter", "blurry", "wrong"] if sentiment == "negative" else []),
        "topics":           [use_case.replace("_", " ")],
        "confidence":       round(random.uniform(0.55, 0.85), 2),
        "issues": {
            "accuracy_issue":              False,
            "latency_issue":               sentiment == "negative" and random.random() < 0.3,
            "freshness_issue":             False,
            "motion_issue":                use_case in {"motion_heavy", "character_animation"} and sentiment == "negative",
            "character_consistency_issue": use_case == "character_animation" and sentiment == "negative",
            "prompt_following_issue":      sentiment == "negative" and random.random() < 0.25,
            "visual_quality_issue":        sentiment == "negative" and random.random() < 0.35,
            "provider_issue":              is_error,
            "cost_issue":                  use_case == "text_logo_rendering" and sentiment == "negative",
            "safety_issue":                False,
            "format_issue":                use_case == "text_logo_rendering" and sentiment == "negative" and random.random() < 0.5,
            "severity":                    ("low" if sentiment == "positive" else "medium"),
        },
    }

    feedback_row = {
        "request_id":     req_id,
        "rlhf_score":     round(rlhf_score, 4),
        "rlhf_label":     sentiment,
        "rlhf_comment":   comment_text,
        "user_satisfaction": round(user_sat, 4),
        "query_success":  query_ok,
        "latency_ms":     float(lat_ms),
        "actual_cost_usd":cost_usd,
        "provider_error": is_error,
        "parsed_features":json.dumps(parsed_features),
        "computed_reward":json.dumps(reward),
    }

    return event_row, feedback_row


# ── SQL ───────────────────────────────────────────────────────────────────────

INSERT_EVENT = """\
INSERT INTO routing_events (
    request_id, user_id, prompt, use_case,
    candidate_models, chosen_model, chosen_provider, chosen_route,
    scoring_breakdown, adaptive_metadata, telemetry, created_at
) VALUES (
    %(request_id)s, %(user_id)s, %(prompt)s, %(use_case)s,
    %(candidate_models)s, %(chosen_model)s, %(chosen_provider)s, %(chosen_route)s,
    %(scoring_breakdown)s, %(adaptive_metadata)s, %(telemetry)s, %(created_at)s
)
ON CONFLICT (request_id) DO NOTHING
"""

INSERT_FEEDBACK = """\
INSERT INTO routing_feedback (
    request_id, rlhf_score, rlhf_label, rlhf_comment,
    user_satisfaction, query_success, latency_ms, actual_cost_usd,
    provider_error, parsed_features, computed_reward
) VALUES (
    %(request_id)s, %(rlhf_score)s, %(rlhf_label)s, %(rlhf_comment)s,
    %(user_satisfaction)s, %(query_success)s, %(latency_ms)s, %(actual_cost_usd)s,
    %(provider_error)s, %(parsed_features)s, %(computed_reward)s
)
"""

CLEANUP_FEEDBACK = "DELETE FROM routing_feedback WHERE request_id LIKE 'synth-%'"
CLEANUP_EVENTS   = "DELETE FROM routing_events   WHERE request_id LIKE 'synth-%'"


# ── Main ──────────────────────────────────────────────────────────────────────

def main() -> None:
    ap = argparse.ArgumentParser(
        description="Seed synthetic adaptive routing history (local demos only)",
    )
    ap.add_argument("--rows",     type=int, default=80, metavar="N",
                    help="Number of routing_events to generate (default: 80)")
    ap.add_argument("--seed",     type=int, default=42,
                    help="Random seed for reproducibility (default: 42)")
    ap.add_argument("--dry-run",  action="store_true",
                    help="Print row counts and sample data; do not write to DB")
    ap.add_argument("--append",   action="store_true",
                    help="Skip cleanup; append rows instead of replacing")
    args = ap.parse_args()

    random.seed(args.seed)

    # Spread rows over the past 72 hours, with heavier recency
    now  = datetime.now(timezone.utc)
    use_case_names = list(USE_CASES.keys())

    events:   list[dict] = []
    feedback: list[dict] = []

    for i in range(args.rows):
        # Distribute use cases roughly evenly with slight noise
        use_case = use_case_names[i % len(use_case_names)]
        hours_ago = random.uniform(0, 72)
        ts = now - timedelta(hours=hours_ago)
        ev, fb = _generate_event(use_case, ts)
        events.append(ev)
        if fb:
            feedback.append(fb)

    if args.dry_run:
        print(f"Dry run: {len(events)} events, {len(feedback)} feedback rows would be inserted.")
        print("\nSample event:")
        sample = dict(events[0])
        sample["candidate_models"]  = json.loads(sample["candidate_models"])
        sample["adaptive_metadata"] = json.loads(sample["adaptive_metadata"])
        sample["telemetry"]         = json.loads(sample["telemetry"])
        print(json.dumps(sample, indent=2))
        if feedback:
            print("\nSample feedback:")
            sf = dict(feedback[0])
            sf["parsed_features"]  = json.loads(sf["parsed_features"])
            sf["computed_reward"]  = json.loads(sf["computed_reward"])
            print(json.dumps(sf, indent=2))
        return

    load_env()
    db_url = os.environ.get("DATABASE_URL")
    if not db_url:
        sys.exit("DATABASE_URL is not set.")

    try:
        conn = psycopg2.connect(db_url)
    except psycopg2.OperationalError as e:
        sys.exit(f"Database connection failed: {e}")

    with conn:
        with conn.cursor() as cur:
            if not args.append:
                cur.execute(CLEANUP_FEEDBACK)
                deleted_fb = cur.rowcount
                cur.execute(CLEANUP_EVENTS)
                deleted_ev = cur.rowcount
                print(f"Cleaned up {deleted_ev} events, {deleted_fb} feedback rows.")

            psycopg2.extras.execute_batch(cur, INSERT_EVENT,    events,   page_size=50)
            psycopg2.extras.execute_batch(cur, INSERT_FEEDBACK, feedback, page_size=50)

    conn.close()

    uc_counts: dict[str, int] = {}
    for e in events:
        uc_counts[e["use_case"]] = uc_counts.get(e["use_case"], 0) + 1

    print(f"Inserted {len(events)} routing_events, {len(feedback)} routing_feedback rows.")
    print("\nDistribution:")
    for uc, n in sorted(uc_counts.items()):
        print(f"  {uc:<30} {n:>4} events")
    print("\nDone. Run  make replay-local  to evaluate.")


if __name__ == "__main__":
    main()
