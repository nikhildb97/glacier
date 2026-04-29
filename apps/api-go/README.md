# api-go

Generation API service for Glacier Phase 1.

## Endpoints

- `GET /health`
- `POST /v1/generations`
- `GET /v1/generations`
- `GET /v1/generations/status`
- `GET /v1/generations/{id}`
- `POST /v1/generations/{id}/feedback`

## Behavior

- Calls router service (`ROUTER_URL`) to select a model.
- Persists generation + routing decision in Postgres.
- Emits status events (`queued`, and `failed` on enqueue errors).
- Enqueues jobs into Redis list `GENERATION_QUEUE_NAME`.
- Lists requests with optional status filtering.
- Returns grouped request counts by status.

## Required env vars

- `DATABASE_URL`
- `ROUTER_URL`
- `REDIS_ADDR`

Optional:

- `API_PORT` (default `8080`)
- `ROUTER_TIMEOUT_MS` (default `5000`)
- `DEMO_USER_ID` (defaults to seeded demo user)
- `GENERATION_QUEUE_NAME` (default `generation_jobs`)
