# Router API Contract (Phase 1)

## POST /route
Request:
```json
{
  "prompt": "Create a cinematic product shot",
  "intent": "product_ad",
  "priority": "balanced",
  "duration_seconds": 5,
  "aspect_ratio": "9:16",
  "budget_limit_cents": 150,
  "input_type": "text"
}
```

Response:
```json
{
  "selected_model_id": "uuid",
  "selected_model_slug": "fal_kling_video",
  "fallback_model_id": "uuid",
  "fallback_model_slug": "replicate_video_model_1",
  "estimated_cost_cents": 72,
  "estimated_latency_seconds": 90,
  "reason": "Best weighted score for balanced mode within budget",
  "decision_version": "v1",
  "policy_used": "balanced",
  "candidates": [
    {
      "model_id": "uuid",
      "model_slug": "fal_kling_video",
      "final_score": 0.88,
      "score_breakdown": {
        "quality": 0.9,
        "cost": 0.8,
        "latency": 0.7,
        "use_case_match": 1.0,
        "reliability": 0.92
      }
    }
  ],
  "weights": {
    "quality": 0.40,
    "cost": 0.25,
    "latency": 0.20,
    "use_case_match": 0.10,
    "reliability": 0.05
  }
}
```
