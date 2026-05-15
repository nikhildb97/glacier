# Adaptive Routing API Contract

Two endpoints in the api-go service expose adaptive routing directly. The internal
`POST /route` (router-rust) remains unchanged; the contracts here are for the
public-facing api-go surface.

---

## POST /v1/routing/recommend

Returns a model recommendation without creating a generation. Calls router-rust, writes a
`routing_events` row (no `generation_id`), and returns the full adaptive payload.

### Validation

| Field | Rule |
|---|---|
| `prompt` | Required. Max 4000 characters. |
| `use_case` | Required. |
| `duration_seconds` | Required. 1–30. |
| `aspect_ratio` | Required. |
| `input_type` | Required. |
| `budget_limit_cents` | Optional. Must be ≥ 0 when present. |
| `priority` | Optional. Defaults to `"balanced"` when omitted. |

### Request

```json
{
  "prompt": "Cinematic product shot of sneaker in rain, slow motion",
  "use_case": "product_ad",
  "duration_seconds": 5,
  "aspect_ratio": "9:16",
  "input_type": "text",
  "priority": "balanced",
  "budget_limit_cents": 150
}
```

### Response — `200 OK`

```json
{
  "chosen_model": "runway_gen3",
  "provider": "Runway",
  "route_type": "ucb_bandit",
  "fallback_model": "kling_2",
  "estimated_cost_cents": 142,
  "estimated_latency_seconds": 72,
  "reason": "Highest UCB acquisition score for product_ad use case",
  "policy_used": "balanced",
  "candidate_scores": [
    {
      "action_id": "runway_gen3::product_ad",
      "action_type": "model_route",
      "provider": "Runway",
      "model_id": "uuid",
      "model_name": "Runway Gen-3",
      "route_class": "ucb_bandit",
      "base_router_score": 0.88,
      "quality_score": 0.94,
      "cost_estimate": 142,
      "latency_estimate_ms": 72000,
      "reliability_score": 0.92,
      "use_case_match_score": 0.96,
      "capability_match": true,
      "risk_notes": [],
      "predicted_reward": 0.83,
      "uncertainty": 0.21
    }
  ],
  "adaptive_metadata": {
    "selection": {
      "policy_name": "ucb_bandit",
      "exploration_rate": 0.10,
      "was_exploration": false,
      "arm_index": 0,
      "arm_score": 1.043,
      "context_features": ["product_ad", "9:16", "text"],
      "propensity_score": 0.82,
      "selected_action_id": "runway_gen3::product_ad",
      "selection_reason": "Highest UCB score among 6 candidates",
      "beta": 1.0,
      "predicted_reward": 0.83,
      "uncertainty": 0.21,
      "final_bandit_score": 1.043,
      "sampled_reward": 0.0,
      "drift_score": 0.12,
      "effective_epsilon": 0.05
    },
    "reward_prediction": {
      "predicted_reward": 0.83,
      "confidence": 0.79,
      "uncertainty": 0.21,
      "model_id": "runway_gen3",
      "use_case": "product_ad",
      "features_used": ["use_case_match", "reliability", "cost_penalty", "latency_penalty", "historical_performance"],
      "feature_contributions": {
        "base_router_score": 0.65,
        "use_case_match": 0.08,
        "reliability": 0.014,
        "cost_penalty": -0.06,
        "latency_penalty": -0.04,
        "historical_performance": 0.146
      },
      "prediction_version": "v1"
    },
    "drift": {
      "drift_score": 0.12,
      "rlhf_drift": 0.05,
      "latency_drift": 0.03,
      "error_drift": null,
      "success_drift": null,
      "cost_drift": 0.04,
      "use_case_mix_drift": 0.08,
      "model_mix_drift": 0.06
    }
  },
  "operator_explanation": {
    "summary": "Glacier routed to Runway Gen-3 via UCB bandit policy with predicted reward 83.0%.",
    "why_this_model": "Runway Gen-3 scored highest on the UCB acquisition function (1.043) for product_ad use case. Historical RLHF score 85%, 3241 observed decisions.",
    "why_not_runner_up": "Kling 2.0 had a bandit score of 0.991 vs 1.043 — a gap of 0.052. Kling 2.0 has higher uncertainty (28.0%).",
    "main_metrics_considered": [
      "Predicted reward 83.0%",
      "Uncertainty 21.0%",
      "Bandit score 1.043 (β=1.0)",
      "Drift proxy 12.0%",
      "3241 historical decisions"
    ],
    "tradeoffs": [
      "Cost penalty -6.0% applied"
    ],
    "risks": [],
    "recommended_monitoring": ["Monitor latency p95 — currently elevated relative to fleet"],
    "confidence": "high"
  }
}
```

### Errors

| Status | Condition |
|---|---|
| `400` | Validation failure — `{"error": "prompt is required"}` |
| `502` | Router-rust unreachable or returned 5xx |
| `503` | Router circuit breaker open |

---

## POST /v1/routing/feedback

Records observed outcome signals for a prior routing decision and computes a composite reward
scalar. The `request_id` must match a `routing_events` row. The handler:

1. Looks up the `routing_events` row by `request_id`.
2. Parses `rlhf_comment` deterministically (keyword rules — no LLM call).
3. Computes reward: `0.60 × rlhf_component + 0.20 × latency_component + 0.20 × cost_component`.
4. Inserts a `routing_feedback` row.
5. Writes `rlhf` and `reward` JSONB columns back onto the `routing_events` row (atomic transaction).
6. Returns `201 Created` with parsed features and computed reward.

### Validation

| Field | Rule |
|---|---|
| `request_id` | Required. Must match an existing `routing_events.request_id`. |
| `rlhf_score` | Optional. 0.0–1.0. |
| `user_satisfaction` | Optional. 0.0–1.0. |
| `latency_ms` | Optional. Must be ≥ 0. |
| `actual_cost_usd` | Optional. Must be ≥ 0. |

### Reward computation

| Component | Formula | Unknown fallback |
|---|---|---|
| RLHF | `rlhf_score` → `user_satisfaction` → comment sentiment signal | `0.50` |
| Latency | `1.0 − clamp(latency_ms / 60_000, 0, 1)` | `0.70` |
| Cost | `1.0 − clamp(actual_cost_usd / 5.00, 0, 1)` | `0.70` |
| **Total** | `0.60 × rlhf + 0.20 × latency + 0.20 × cost` | — |

Hard caps: `provider_error=true` → rlhf ≤ 0.10; `query_success=false` → rlhf ≤ 0.20.

### Request

```json
{
  "request_id": "re_abc123",
  "rlhf_score": 0.85,
  "rlhf_label": "thumbs_up",
  "rlhf_comment": "Great cinematic quality, smooth motion. Slightly slow.",
  "user_satisfaction": 0.9,
  "query_success": true,
  "latency_ms": 72000,
  "actual_cost_usd": 1.42,
  "provider_error": false
}
```

### Response — `201 Created`

```json
{
  "feedback_id": "uuid",
  "request_id": "re_abc123",
  "parsed_features": {
    "sentiment": "mixed",
    "quality_signal": 0.75,
    "keywords_positive": ["great", "smooth"],
    "keywords_negative": ["slow"],
    "topics": ["performance", "quality"],
    "confidence": 0.60,
    "issues": {
      "accuracy_issue": false,
      "latency_issue": true,
      "freshness_issue": false,
      "motion_issue": false,
      "character_consistency_issue": false,
      "prompt_following_issue": false,
      "visual_quality_issue": false,
      "provider_issue": false,
      "cost_issue": false,
      "safety_issue": false,
      "format_issue": false,
      "severity": "low"
    }
  },
  "computed_reward": {
    "total_reward": 0.764,
    "rlhf_component": 0.85,
    "latency_component": 0.80,
    "cost_component": 0.716,
    "weights": {
      "rlhf": 0.60,
      "latency": 0.20,
      "cost": 0.20
    },
    "breakdown": {
      "rlhf_contribution": 0.51,
      "latency_contribution": 0.16,
      "cost_contribution": 0.1432
    }
  }
}
```

### Errors

| Status | Condition |
|---|---|
| `400` | Validation failure |
| `404` | `request_id` not found in `routing_events` |
| `500` | Database error |

---

## Adaptive Routing Metadata on Recommend Response

`adaptive_metadata` and `operator_explanation` are present when the router-rust
returns an `adaptive` block (i.e., when adaptive routing is enabled for the policy).

### `adaptive_metadata.selection` — bandit selection

```jsonc
{
  "policy_name": "ucb_bandit",          // routing policy that ran
  "exploration_rate": 0.10,             // configured ε / β parameter
  "was_exploration": false,             // true when UCB winner ≠ greedy winner
  "arm_index": 0,                       // index into candidates[] of selected arm
  "arm_score": 1.043,                   // final UCB acquisition score
  "context_features": ["product_ad", "9:16", "text"],
  "propensity_score": 0.82,
  "selected_action_id": "runway_gen3::product_ad",
  "selection_reason": "Highest UCB score among 6 candidates",
  "beta": 1.0,                          // UCB exploration weight
  "predicted_reward": 0.83,             // bandit reward estimate
  "uncertainty": 0.21,                  // epistemic uncertainty
  "final_bandit_score": 1.043,          // predicted_reward + beta × uncertainty
  "sampled_reward": 0.0,                // populated after feedback; 0 before
  "drift_score": 0.12,                  // model-level drift proxy
  "effective_epsilon": 0.05
}
```

### `adaptive_metadata.reward_prediction` — reward model output

```jsonc
{
  "predicted_reward": 0.83,
  "confidence": 0.79,
  "uncertainty": 0.21,
  "model_id": "runway_gen3",
  "use_case": "product_ad",
  "features_used": [
    "use_case_match", "reliability", "cost_penalty",
    "latency_penalty", "historical_performance"
  ],
  "feature_contributions": {
    "base_router_score": 0.65,
    "use_case_match": 0.08,        // +0.08 for capability match, -0.05 when not
    "reliability": 0.014,          // (reliability/100 - 0.85) × 0.20
    "cost_penalty": -0.06,         // max(-0.10, -(avgCostUsd/5.0) × 0.10)
    "latency_penalty": -0.04,      // max(-0.10, -(p95LatencyMs/120000) × 0.10)
    "historical_performance": 0.146 // min(sampleCount/50, 0.50) × (avgReward - base)
  },
  "prediction_version": "v1"
}
```

### `adaptive_metadata.drift` — drift breakdown

```jsonc
{
  "drift_score": 0.12,             // composite; uncertainty×0.6 + (1-avgReward)×0.4
  "rlhf_drift": 0.05,             // null when not enough samples
  "latency_drift": 0.03,
  "error_drift": null,
  "success_drift": null,
  "cost_drift": 0.04,
  "use_case_mix_drift": 0.08,
  "model_mix_drift": 0.06
}
```

### `candidate_scores[]` — per-model UCB breakdown

Each item in the array represents one candidate model that passed hard filters:

```jsonc
{
  "action_id": "runway_gen3::product_ad",
  "action_type": "model_route",
  "provider": "Runway",
  "model_id": "uuid",
  "model_name": "Runway Gen-3",
  "route_class": "ucb_bandit",
  "base_router_score": 0.88,       // 0–1, normalised from weighted router score
  "quality_score": 0.94,
  "cost_estimate": 142,            // cents
  "latency_estimate_ms": 72000,
  "reliability_score": 0.92,
  "use_case_match_score": 0.96,
  "capability_match": true,        // model.bestUseCases includes requested use case
  "risk_notes": [],
  "predicted_reward": 0.83,        // reward model output
  "uncertainty": 0.21              // epistemic uncertainty
}
```

### `operator_explanation` — human-readable routing rationale

```jsonc
{
  "summary": "Glacier routed to Runway Gen-3 via UCB bandit policy with predicted reward 83.0%.",
  "why_this_model": "...",          // use case match, RLHF %, sample count
  "why_not_runner_up": "...",       // bandit score gap, uncertainty comparison
  "main_metrics_considered": [      // ordered list of key signals
    "Predicted reward 83.0%",
    "Uncertainty 21.0%",
    "Bandit score 1.043 (β=1.0)",
    "Drift proxy 12.0%",
    "3241 historical decisions"
  ],
  "tradeoffs": ["Cost penalty -6.0% applied"],
  "risks": [],
  "recommended_monitoring": ["Monitor latency p95 — currently elevated relative to fleet"],
  "confidence": "high"              // "high" | "medium" | "low"
}
```

Confidence thresholds: `high` = predicted_reward > 0.75 and uncertainty < 0.30;
`low` = predicted_reward ≤ 0.60 and uncertainty ≥ 0.50; otherwise `medium`.

---

## Routing Event Schema

Written by api-go on every `POST /v1/generations` and `POST /v1/routing/recommend` call.
Key: `routing_events.request_id` (TEXT UNIQUE — use as foreign key for feedback).

```jsonc
// routing_events row as JSON
{
  "id": "uuid",
  "request_id": "re_abc123",          // stable reference for feedback submission
  "generation_id": "uuid | null",     // null when called via /routing/recommend
  "user_id": "uuid",
  "prompt": "Cinematic product shot of sneaker in rain",
  "use_case": "product_ad",

  // JSONB — array of model slugs that were considered
  "candidate_models": ["runway_gen3", "kling_2", "pika_2"],

  "chosen_model": "runway_gen3",
  "chosen_provider": "Runway",
  "chosen_route": "ucb_bandit",

  // JSONB — weights map + full candidates array from router /route response
  "scoring_breakdown": {
    "weights": { "quality": 0.40, "cost": 0.25, "latency": 0.20, "use_case_match": 0.10, "reliability": 0.05 },
    "candidates": [{ "model_slug": "runway_gen3", "final_score": 0.88, "score_breakdown": {} }]
  },

  // JSONB — banditMetadata from router adaptive block (empty when non-adaptive)
  "adaptive_metadata": {
    "policy_name": "ucb_bandit",
    "arm_index": 0,
    "predicted_reward": 0.83,
    "uncertainty": 0.21,
    "final_bandit_score": 1.043,
    "drift_score": 0.12,
    "was_exploration": false,
    "beta": 1.0
  },

  "operator_explanation": "{ ... }",  // TEXT — JSON-serialised operatorExplanation

  // JSONB — populated by POST /v1/routing/feedback
  "rlhf": {
    "rlhf_score": 0.85,
    "rlhf_label": "thumbs_up",
    "rlhf_comment": "Great cinematic quality.",
    "user_satisfaction": 0.9,
    "query_success": true,
    "latency_ms": 72000,
    "actual_cost_usd": 1.42,
    "provider_error": false,
    "parsed_features": { "sentiment": "positive", "quality_signal": 0.80, "..." : "..." }
  },

  // JSONB — computed reward written by POST /v1/routing/feedback
  "reward": {
    "total_reward": 0.764,
    "rlhf_component": 0.85,
    "latency_component": 0.80,
    "cost_component": 0.716,
    "weights": { "rlhf": 0.60, "latency": 0.20, "cost": 0.20 },
    "breakdown": { "rlhf_contribution": 0.51, "latency_contribution": 0.16, "cost_contribution": 0.1432 }
  },

  "created_at": "2026-05-13T10:00:00Z",
  "updated_at": "2026-05-13T10:05:00Z"
}
```

---

## Feedback Schema

### `routing_feedback` table (row shape)

```jsonc
{
  "id": "uuid",
  "request_id": "re_abc123",           // FK to routing_events.request_id
  "generation_id": "uuid | null",

  // Raw inputs
  "rlhf_score": 0.85,                  // null when not provided; 0.0–1.0
  "rlhf_label": "thumbs_up",           // free-text label; null when not provided
  "rlhf_comment": "Great output.",     // free-text comment; null when not provided
  "user_satisfaction": 0.9,            // null when not provided; 0.0–1.0
  "query_success": true,               // null when not provided
  "latency_ms": 72000,                 // null when not provided; actual end-to-end ms
  "actual_cost_usd": 1.42,             // null when not provided
  "provider_error": false,

  // JSONB — output of parseRLHFComment
  "parsed_features": {
    "sentiment": "positive",           // "positive" | "negative" | "neutral" | "mixed"
    "quality_signal": 0.80,            // 0.0–1.0 derived from keyword sentiment
    "keywords_positive": ["great", "smooth"],
    "keywords_negative": [],
    "topics": ["quality"],             // detected topics from comment
    "confidence": 0.40,                // 0.0–1.0; scales with number of keyword matches
    "issues": {
      "accuracy_issue": false,
      "latency_issue": false,
      "freshness_issue": false,
      "motion_issue": false,
      "character_consistency_issue": false,
      "prompt_following_issue": false,
      "visual_quality_issue": false,
      "provider_issue": false,
      "cost_issue": false,
      "safety_issue": false,
      "format_issue": false,
      "severity": "none"               // "none" | "low" | "medium" | "high"
    }
  },

  // JSONB — output of computeRoutingReward
  "computed_reward": {
    "total_reward": 0.764,
    "rlhf_component": 0.85,
    "latency_component": 0.80,
    "cost_component": 0.716,
    "weights": { "rlhf": 0.60, "latency": 0.20, "cost": 0.20 },
    "breakdown": {
      "rlhf_contribution": 0.51,
      "latency_contribution": 0.16,
      "cost_contribution": 0.1432
    }
  },

  "created_at": "2026-05-13T10:05:00Z"
}
```

### Issue severity thresholds

| Active flags | Severity |
|---|---|
| 0 | `none` |
| 1 | `low` |
| 2–3 | `medium` |
| 4+ | `high` |

### RLHF comment — keyword detection rules

Issue flags are set by simple substring match (case-insensitive) on `rlhf_comment`:

| Flag | Trigger phrases (any match fires) |
|---|---|
| `accuracy_issue` | `inaccurate`, `not accurate`, `hallucination`, `factually wrong` |
| `latency_issue` | `slow`, `latency`, `took too long`, `too slow`, `took forever` |
| `freshness_issue` | `outdated`, `stale`, `out of date`, `not current` |
| `motion_issue` | `motion bad`, `bad motion`, `jitter`, `jittery`, `unnatural motion`, `flickering` |
| `character_consistency_issue` | `character changed`, `inconsistent`, `face changed` |
| `prompt_following_issue` | `wrong`, `didn't follow`, `not what i asked`, `off prompt` |
| `visual_quality_issue` | `blurry`, `artifact`, `distorted`, `pixelated`, `grainy` |
| `provider_issue` | `provider`, `api`, `error`, `failed` |
| `cost_issue` | `expensive`, `cost` |
| `safety_issue` | `unsafe`, `policy` |
| `format_issue` | `wrong format`, `wrong aspect`, `wrong size`, `format issue` |
