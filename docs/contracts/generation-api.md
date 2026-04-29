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

Response:
```json
{
  "generation_id": "uuid",
  "status": "queued",
  "selected_model": "fal_kling_video",
  "fallback_model": "replicate_video_model_1",
  "estimated_cost_cents": 72,
  "estimated_latency_seconds": 90,
  "reason": "Best product ad quality within budget and reliability constraints"
}
```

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
