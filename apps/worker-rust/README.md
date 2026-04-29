# worker-rust

Queue worker for Glacier generation execution (Phase 1 mock provider).

## Behavior

- Reads jobs from Redis list `GENERATION_QUEUE_NAME`.
- Exposes `GET /health` on `WORKER_PORT`.
- Transitions generation status `queued -> running`.
- Records provider execution rows in `provider_requests`.
- On success:
  - marks generation `succeeded`
  - sets `output_url`, `actual_cost_cents`, `latency_ms`, `completed_at`
- On failure:
  - retries up to `WORKER_MAX_RETRIES`
  - requeues job while retries remain
  - marks generation `failed` when retries are exhausted

## Env

- `DATABASE_URL` (required)
- `REDIS_ADDR` (default `localhost:6379`)
- `REDIS_PASSWORD` (optional)
- `GENERATION_QUEUE_NAME` (default `generation_jobs`)
- `WORKER_POLL_INTERVAL_MS` (default `500`)
- `WORKER_MAX_RETRIES` (default `2`)
- `WORKER_PORT` (default `8082`)
- `MOCK_OUTPUT_BASE_URL` (default `https://example.com/mock`)

## Mock failure trigger

If prompt text contains `fail` (case-insensitive), mock provider returns a failure to exercise retry/failure behavior.
