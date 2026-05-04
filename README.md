# glacier

Video model routing and mock generation orchestration platform.

## What this project does

Glacier accepts a generation request, routes it to the best video model based on policy weights, queues the job, and processes it with a worker that updates lifecycle status.

Current implementation includes:
- Router service (`apps/router-rust`) for model selection (`POST /route`)
- Generation API (`apps/api-go`) for request intake and status endpoints
- Worker service (`apps/worker-rust`) for queue consumption and mock provider execution
- Postgres schema + seed data (`db/migrations`, `db/seeds`)
- Redis queue (`generation_jobs`)

## Architecture

1. Client calls `POST /v1/generations` on `api-go`
2. `api-go` calls `router-rust` `POST /route` for selected/fallback model
3. `api-go` writes generation + routing decision to Postgres
4. `api-go` pushes a job payload to Redis
5. `worker-rust` pops from Redis, marks generation `running`
6. Worker runs mock provider flow and marks generation:
- `succeeded` with output URL and latency/cost
- or `failed` after retries (`WORKER_MAX_RETRIES`)

## System design

```mermaid
flowchart LR
    U[Client / App / cURL] --> API[api-go\nGeneration API\n:8080]

    API -->|POST /route| R[router-rust\nModel Router\n:8081]
    R --> DB[(PostgreSQL)]

    API --> DB
    API --> Q[(Redis\nList: generation_jobs)]

    W[worker-rust\nQueue Worker\n:8082 health] --> Q
    W --> DB

    DB --> T1[generations]
    DB --> T2[routing_decisions]
    DB --> T3[generation_status_events]
    DB --> T4[provider_requests]
    DB --> T5[generation_feedback]
    DB --> T6[model_registry + routing_policies]

    API -->|GET /v1/generations*| U
    U -->|POST feedback| API
```

### Components

- `api-go`: request validation, idempotency, router call, DB writes, queue publish, status APIs
- `router-rust`: model filtering and weighted scoring for selected/fallback model
- `worker-rust`: queue consumer, lifecycle transitions, retries, mock provider execution
- `PostgreSQL`: persistent state for generations, decisions, events, provider requests, feedback
- `Redis`: async job queue used between API and worker

## Repo layout

- `apps/router-rust`: Rust routing engine
- `apps/api-go`: Go generation API
- `apps/worker-rust`: Rust queue worker
- `db/migrations`: SQL schema
- `db/seeds`: seed data
- `docs/contracts`: API contracts

## Prerequisites

Local runtime requires:
- PostgreSQL 16+
- Redis 7+
- Go 1.22+
- Rust toolchain (`cargo`)

On macOS (Homebrew):

```bash
brew install postgresql@16 redis go rustup-init
rustup-init -y
source "$HOME/.cargo/env"
```

## Environment

Create local env file:

```bash
cp .env.example .env
```

Primary vars (defaults are in `.env.example`):
- `DATABASE_URL`
- `REDIS_ADDR`
- `API_PORT` (8080)
- `ROUTER_PORT` (8081)
- `WORKER_PORT` (8082)
- `GENERATION_QUEUE_NAME` (`generation_jobs`)
- `WORKER_MAX_RETRIES` (2)

## Setup database and redis (without Docker)

Start services:

```bash
brew services start postgresql@16
brew services start redis
```

Create role/db (idempotent enough for local use):

```bash
psql -d postgres -c "CREATE ROLE glacier WITH LOGIN PASSWORD 'glacier';" || true
psql -d postgres -c "CREATE DATABASE glacier OWNER glacier;" || true
```

Apply all migrations and seed data:

```bash
make migrate-local
```

This is required because the current API/router/worker use schema added after
`001_init.sql`, including `generation_outbox`, `routing_decisions.policy_used`,
and model baseline columns.

## Setup with Docker (optional)

Infra and service definitions are in `docker-compose.yml`.

```bash
make up
make migrate
make logs
```

## Run services locally

Run each in separate terminals from repo root.

Router:

```bash
cd apps/router-rust
cargo run
```

API:

```bash
cd apps/api-go
go run ./cmd/api
```

Worker:

```bash
cd apps/worker-rust
cargo run
```

## Health checks

```bash
curl -s http://localhost:8081/health
curl -s http://localhost:8080/health
curl -s http://localhost:8082/health
```

## End-to-end test

Create generation:

```bash
curl -s -X POST http://localhost:8080/v1/generations \
  -H "Content-Type: application/json" \
  -d '{
    "project_id":"22222222-2222-2222-2222-222222222222",
    "prompt":"Create a cinematic product ad of a black sneaker in rain",
    "intent":"product_ad",
    "priority":"balanced",
    "duration_seconds":5,
    "aspect_ratio":"9:16",
    "budget_limit_cents":150,
    "idempotency_key":"demo-e2e-1"
  }'
```

Get one generation by id:

```bash
curl -s http://localhost:8080/v1/generations/<generation_id>
```

List generations by status:

```bash
curl -s "http://localhost:8080/v1/generations?status=running&limit=20"
curl -s "http://localhost:8080/v1/generations?status=queued&limit=20"
curl -s "http://localhost:8080/v1/generations?status=succeeded&limit=20"
curl -s "http://localhost:8080/v1/generations?status=failed&limit=20"
```

Get grouped status counts:

```bash
curl -s http://localhost:8080/v1/generations/status
```

Submit feedback:

```bash
curl -s -X POST http://localhost:8080/v1/generations/<generation_id>/feedback \
  -H "Content-Type: application/json" \
  -d '{
    "visual_quality_score":5,
    "prompt_following_score":4,
    "motion_score":4,
    "usefulness_score":5,
    "would_use_again":true,
    "text_feedback":"Great output"
  }'
```

## Notes and gotchas

- Idempotency: using the same `idempotency_key` returns the original generation instead of creating a new one.
- Mock failure trigger: if prompt contains `fail` (case-insensitive), worker forces provider failure to exercise retry/failure paths.
- Queue visibility:

```bash
redis-cli LLEN generation_jobs
```

## API contracts

- Router: `docs/contracts/router-api.md`
- Generation: `docs/contracts/generation-api.md`
