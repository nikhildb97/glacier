# Generation API Contract (Phase 1)

## POST /v1/generations
Request:
```json
{
  "project_id": "uuid",
  "prompt": "Create a cinematic product shot of a black sneaker in rain",
  "intent": "product_ad",
  "priority": "balanced",
  "duration_seconds": 5,
  "aspect_ratio": "9:16",
  "budget_limit_cents": 150,
  "idempotency_key": "optional-string"
}
```

Optional header: `traceparent` (W3C trace context) — when present, it is copied into the Redis job payload for worker-side correlation/logging.

Response:
```json
{
  "generation_id": "uuid",
  "status": "queued",
  "selected_model": "fal_kling_video",
  "fallback_model": "replicate_video_model_1",
  "estimated_cost_cents": 72,
  "estimated_latency_seconds": 90,
  "reason": "Best product ad quality within budget and reliability constraints",
  "policy_used": "balanced"
}
```

`policy_used` is the routing policy name whose weights were actually applied (equals `priority` when that policy exists; otherwise falls back to `balanced`).

**Enqueue behavior**: a `generation_outbox` row is written in the same database transaction as the generation. If Redis `RPUSH` fails, the API still returns `201` with `status: "queued"`; the worker’s outbox pump retries Redis until the row’s `enqueued_at` is set.

## GET /v1/generations?status=running&limit=20
Response:
```json
{
  "items": [
    {
      "generation_id": "uuid",
      "status": "running",
      "selected_model": "fal_kling_video",
      "fallback_model": "replicate_veo_lite",
      "estimated_cost_cents": 72,
      "actual_cost_cents": null,
      "estimated_latency_seconds": 90,
      "latency_ms": null,
      "output_url": null,
      "retry_count": 0,
      "created_at": "2026-04-28T22:00:00Z",
      "completed_at": null
    }
  ]
}
```

## GET /v1/generations/status
Response:
```json
{
  "items": [
    { "status": "failed", "count": 1 },
    { "status": "queued", "count": 2 },
    { "status": "running", "count": 1 },
    { "status": "succeeded", "count": 4 }
  ]
}
```

## GET /v1/generations/{id}
```json
{
  "generation_id": "uuid",
  "status": "running",
  "selected_model": "fal_kling_video",
  "fallback_model": "replicate_video_model_1",
  "estimated_cost_cents": 72,
  "actual_cost_cents": 72,
  "estimated_latency_seconds": 90,
  "latency_ms": 41000,
  "output_url": null,
  "events": [
    { "status": "queued", "at": "2026-04-28T22:00:00Z" },
    { "status": "running", "at": "2026-04-28T22:00:03Z" }
  ]
}
```

## POST /v1/generations/{id}/feedback

Upserts feedback for `(generation_id, user_id)`: a second POST replaces the prior row (HTTP `200` with `{"status":"ok"}`).

> **Routing feedback** (RLHF scores, latency, cost observations, computed reward) is submitted
> via `POST /v1/routing/feedback` using the `request_id` from the routing event, not this
> endpoint. See `adaptive-routing-api.md` for that contract.

## Adaptive routing on generation decisions

When adaptive routing is active, `routing_decisions` rows receive additional columns
(migration `011_routing_decisions_adaptive_metadata.sql`):

| Column | Type | Description |
|---|---|---|
| `adaptive_metadata` | `jsonb` | `banditMetadata` from the router adaptive block |
| `reward_prediction` | `jsonb` | `rewardPrediction` from the router adaptive block |
| `bandit_policy` | `text` | Policy name (e.g. `"ucb_bandit"`) |
| `drift_score` | `double precision` | Model-level drift proxy from the selection event |
| `operator_explanation` | `text` | JSON-serialised `operatorExplanation` block |

The generation API response (`POST /v1/generations`) does not currently surface these
columns — they are accessible via `routing_events` using the `request_id` written at
generation time. The `POST /v1/routing/recommend` response does return `adaptive_metadata`
and `operator_explanation` directly. See `adaptive-routing-api.md`.
```json
{
  "visual_quality_score": 5,
  "prompt_following_score": 4,
  "motion_score": 4,
  "usefulness_score": 5,
  "would_use_again": true,
  "text_feedback": "Great output, slight darkness in background"
}
```
