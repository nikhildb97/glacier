# 14 — Integration Map

How the three services connect at runtime, what they depend on, and where the integration points are.

## High-level architecture

```
                    ┌────────────────────┐
                    │  client / curl     │
                    └────────┬───────────┘
                             │ HTTP POST /v1/generations
                             ▼
                    ┌────────────────────┐
                    │  api-go (:8080)    │
                    │  ─ chi router      │
                    │  ─ pgxpool         │
                    │  ─ go-redis        │
                    │  ─ http.Client     │
                    └─┬──────┬──────┬────┘
                      │      │      │
       sqlx.PgPool ◀──┘      │      └──▶ go-redis: RPUSH
       SELECT/INSERT/UPDATE  │           generation_jobs
                             │
                             │ HTTP POST /route
                             │ (with timeout)
                             ▼
                    ┌────────────────────┐
                    │ router-rust (:8081)│
                    │  ─ axum            │
                    │  ─ sqlx::PgPool    │
                    └─┬──────────────────┘
                      │ SELECT
                      ▼
                ┌──────────────┐
                │ Postgres     │
                │ (shared by   │
                │  all 3       │
                │  services)   │
                └──────────────┘
                      ▲
                      │ INSERT/UPDATE
                      │
                    ┌─┴──────────────────┐
                    │ worker-rust (:8082)│
                    │  ─ sqlx::PgPool    │
                    │  ─ redis crate     │
                    │  ─ axum (health)   │
                    └────────┬───────────┘
                             │
                             │ BRPOP generation_jobs (2s)
                             ▼
                    ┌────────────────────┐
                    │ Redis (shared)     │
                    │ list: generation_jobs │
                    └────────────────────┘
```

## Per-service dependencies

### api-go

| Dependency | Direction | Protocol | Failure handling |
|---|---|---|---|
| Postgres | bidirectional | TCP via pgx | Returns 500 on conn error; pool max=10 |
| Redis | outbound | TCP via go-redis | RPUSH failure triggers `markGenerationFailed` |
| router-rust | outbound | HTTP/JSON | Timeout from `ROUTER_TIMEOUT_MS`; status code mapping |
| HTTP clients | inbound | HTTP/JSON | chi router; `:8080` |

**Failure modes**:
- Postgres down → 500 on every request (no graceful degradation).
- Redis down → POST /v1/generations returns 500 + marks generation `failed` (uneven UX).
- Router down → POST /v1/generations returns 502.
- Router slow → request times out at `ROUTER_TIMEOUT_MS` (default 5s) → 502.

### router-rust

| Dependency | Direction | Protocol | Failure handling |
|---|---|---|---|
| Postgres | outbound | TCP via sqlx | Returns 500 on conn error; pool max=10 |
| HTTP clients (api-go) | inbound | HTTP/JSON | axum; `:8081` |

**Failure modes**:
- Postgres down → 500 on every route call.
- No outbound dependencies besides Postgres.

### worker-rust

| Dependency | Direction | Protocol | Failure handling |
|---|---|---|---|
| Postgres | bidirectional | TCP via sqlx | Pool max=10; errors logged + retry on next loop iteration |
| Redis | outbound | TCP via redis crate | BRPOP errors logged + sleep poll_interval |
| HTTP clients | inbound (health only) | HTTP | axum; `:8082`/`/health` |

**Failure modes**:
- Postgres down → loop runs but `process_next_job` errors out → infinite warn logs.
- Redis down → BRPOP errors → warn + sleep loop.
- No graceful shutdown — SIGINT is hard kill.

## Shared infrastructure

### Postgres

**Connection string** (env `DATABASE_URL`): used identically by all 3 services.

**Tables touched by each service**:

| Table | api-go | router-rust | worker-rust |
|---|---|---|---|
| `users` | R (auth fallback) | — | — |
| `projects` | R (ownership check) | — | — |
| `model_registry` | R (read in JOINs for response) | R (load_active_models) | — |
| `routing_policies` | — | R (load_policy) | — |
| `generations` | R/W | — | R/W |
| `generation_status_events` | W | — | W |
| `generation_feedback` | W | — | — |
| `routing_decisions` | W (inside create-generation tx) | — | — |
| `provider_requests` | — | — | W |
| `credit_transactions` | — | — | — (unused) |

**Concurrency**: each service has its own `pgxpool`/`PgPool`, max 10 conns, default isolation `READ COMMITTED`. Cross-service writes are uncoordinated except via DB constraints.

### Redis

**Connection string** (env `REDIS_ADDR`): shared by api-go and worker-rust. **Not used by router-rust at all.**

**Keys used**:
- `generation_jobs` (list): producer api-go, consumer worker-rust.

**No other keys**. No pub/sub, no caching, no TTL-keyed entries.

## Cross-service contracts

### api-go ↔ router-rust

**Endpoint**: `POST {ROUTER_URL}/route`

**Request shape** (api-go produces, router-rust consumes):
```json
{
  "prompt": "...",
  "intent": "...",
  "priority": "...",
  "duration_seconds": 5,
  "aspect_ratio": "9:16",
  "budget_limit_cents": 150,
  "input_type": "text"
}
```

**Response shape** (router-rust produces, api-go consumes):
```json
{
  "selected_model": { "model_id": "<uuid>", "model_slug": "...", "score": 0.97, ... },
  "fallback_model": { ... } | null,
  "reason": "selected because ...",
  "candidates": [ ... ],
  "weights": { ... }
}
```

**Hidden contracts**:
- `input_type` is hardcoded to `"text"` in api-go.
- `model_id` returned must be a valid UUID. api-go validates this.
- `model_id` SHOULD reference a real `model_registry.id` (api-go doesn't validate).
- Router 400/422 are passed through; router 5xx becomes api-go 502.
- `weights` and `candidates` are stored as JSONB in `routing_decisions`.

### api-go ↔ Redis (producer)

**Operation**: `RPUSH generation_jobs <json>`

**Payload** (`JobPayload`):
```json
{
  "generation_id": "<uuid>",
  "user_id": "<uuid>",
  "project_id": "<uuid>",
  "prompt": "...",
  "selected_model_id": "<uuid>",
  "selected_model_slug": "...",
  "estimated_cost_cents": 50,
  "estimated_latency_seconds": 100,
  "duration_seconds": 5,
  "aspect_ratio": "9:16",
  "intent": "...",
  "priority": "...",
  "enqueued_at": "2026-04-28T10:00:00Z"
}
```

**Hidden contracts**:
- The producer struct in api-go and the consumer struct in worker-rust are independent definitions. Schema drift is silent.
- Retries reuse the *original* payload (not a fresh one), so `enqueued_at` is the original time even on attempt 3.

### worker-rust ↔ Redis (consumer)

**Operation**: `BRPOP generation_jobs 2`

**Returns**: a 2-tuple of `(key_name, payload_string)` or None on timeout.

**Hidden contracts**:
- BRPOP timeout is 2s; outer loop continues immediately on timeout.
- On Redis disconnect, `get_async_connection` is called fresh in each loop iteration — there's no persistent connection.

### Worker → Postgres write contract

The worker's tx contract (per `mark_*` function):
- Each tx writes to **two** tables: `generations` (UPDATE) and `generation_status_events` (INSERT).
- After Phase 2 fix, UPDATEs include `WHERE status = ?` to enforce transitions.
- `provider_requests` writes are **outside** the tx — INSERT on start, UPDATE on end. This is a known integrity weakness.

## Critical integration points (where failures cascade)

### Point 1: api-go → router-rust HTTP call

**What can go wrong**:
- Network partition → timeout → 502.
- Router process down → connection refused → 502.
- Router DB down → 500 → 502 mapping in api-go.
- Router returns malformed JSON → api-go decodes; if it fails, 502.

**Blast radius**: every `POST /v1/generations` is blocked. No degraded mode.

### Point 2: api-go → Redis RPUSH

**What can go wrong**:
- Redis down → RPUSH error → api-go marks generation `failed` (separate tx).
- Redis up but `markGenerationFailed` tx fails → generation stuck `queued`, never enqueued.

**Blast radius**: orphaned `queued` rows. No reaper.

### Point 3: worker → Redis BRPOP

**What can go wrong**:
- Redis down → BRPOP errors → worker logs and sleeps `poll_interval` → no progress.
- Redis up but slow → BRPOP times out at 2s → worker continues to next iteration.

**Blast radius**: queued jobs accumulate. No backpressure to api-go.

### Point 4: worker → Postgres tx

**What can go wrong**:
- DB down → tx fails → worker logs error, sleeps, retries.
- DB up but slow → tx blocks until pool conn available; can stall the worker.
- Crash mid-tx → Postgres rolls back; on restart, generation status is unchanged but the popped Redis payload is lost.

**Blast radius**: lost jobs. Critical integrity boundary.

### Point 5: provider_requests INSERT/UPDATE atomicity

**What can go wrong**:
- INSERT succeeds, UPDATE fails or process dies → orphaned `running` row.

**Blast radius**: stale data, no reaper. Affects analytics, not user-visible state.

## Configuration sources

All 3 services load config from env. `.env` file is loaded as fallback. After Phase 2.4 fix, `.env.example` is no longer loaded.

**Required env vars per service**:

| Env var | api-go | router-rust | worker-rust |
|---|---|---|---|
| `DATABASE_URL` | ✓ | ✓ | ✓ |
| `REDIS_ADDR` | ✓ | — | ✓ |
| `ROUTER_URL` | ✓ | — | — |
| `ROUTER_TIMEOUT_MS` | optional | — | — |
| `API_PORT` | optional (default 8080) | — | — |
| `ROUTER_PORT` | — | optional (default 8081) | — |
| `WORKER_PORT` | — | — | optional (default 8082) |
| `GENERATION_QUEUE_NAME` | optional (default `generation_jobs`) | — | optional (default `generation_jobs`) |
| `WORKER_MAX_RETRIES` | — | — | optional (default 2) |
| `WORKER_POLL_INTERVAL_MS` | — | — | optional (default 500) |
| `MOCK_OUTPUT_BASE_URL` | — | — | required |
| `RELIABILITY_FLOOR` | — | optional (default 0.75) | — |
| `DEMO_USER_ID` | required | — | — |

**Hidden coupling**: `GENERATION_QUEUE_NAME` must match between api-go and worker-rust. If they diverge, jobs are written to one queue and read from another — silent.

## Observability (or lack thereof)

| Service | Logging | Metrics | Tracing |
|---|---|---|---|
| api-go | `slog` JSON to stdout | none | none |
| router-rust | `tracing` to stdout | none | none |
| worker-rust | `tracing` to stdout | none | none |

**Health endpoints**:
- `GET /health` on `:8080` (api-go), `:8081` (router-rust), `:8082` (worker-rust).
- Health checks verify process liveness. They do **not** check DB or Redis connectivity.

**No alerting, no metrics aggregation, no distributed tracing.** Phase 1 is "logs to stdout, look at them with grep."

## Deployment topologies (implied)

### Local dev (per README)

Each service in its own terminal. Postgres + Redis via brew or docker-compose.

### Docker compose (per `docker-compose.yml`)

All 3 services + Postgres + Redis in one compose file. `make up && make migrate && make logs`.

### Production (not provided)

No Dockerfiles, no Helm charts, no Kubernetes manifests, no CI/CD. The system is currently dev-only.

## Sequence diagrams

### Happy path: POST /v1/generations → succeeded

```
Client    api-go    router-rust    Postgres    Redis    worker-rust
  │         │            │            │          │           │
  │ POST    │            │            │          │           │
  ├────────▶│            │            │          │           │
  │         │ SELECT     │            │          │           │
  │         ├──────────────────────▶  │          │           │
  │         │ POST /route│            │          │           │
  │         ├───────────▶│            │          │           │
  │         │            │ SELECT pol │          │           │
  │         │            ├──────────▶ │          │           │
  │         │            │ SELECT mod │          │           │
  │         │            ├──────────▶ │          │           │
  │         │            │ ...        │          │           │
  │         │◀───────────┤ 200        │          │           │
  │         │            │            │          │           │
  │         │ BEGIN; INSERT × 3; COMMIT          │           │
  │         ├──────────────────────▶  │          │           │
  │         │ RPUSH      │            │          │           │
  │         ├──────────────────────────────────▶ │           │
  │◀────────┤ 201        │            │          │           │
  │         │            │            │          │  BRPOP    │
  │         │            │            │          │ ◀─────────┤
  │         │            │            │          │  job      │
  │         │            │            │          ├──────────▶│
  │         │            │            │          │           │ SELECT
  │         │            │            │ ◀────────────────────┤
  │         │            │            │          │           │ UPDATE+INSERT (running)
  │         │            │            │ ◀────────────────────┤
  │         │            │            │          │           │ INSERT pr
  │         │            │            │ ◀────────────────────┤
  │         │            │            │          │           │ sleep 1.2s
  │         │            │            │          │           │ UPDATE pr
  │         │            │            │ ◀────────────────────┤
  │         │            │            │          │           │ UPDATE+INSERT (succeeded)
  │         │            │            │ ◀────────────────────┤
```

### Failure path: enqueue fails

```
Client    api-go    Postgres    Redis
  │         │          │          │
  │ POST    │          │          │
  ├────────▶│          │          │
  │         │ ... DB tx commits OK│
  │         ├────────▶ │          │
  │         │ RPUSH    │          │
  │         ├──────────────────▶  │ ✗ (Redis down)
  │         │          │          │
  │         │ BEGIN; UPDATE+INSERT (failed); COMMIT
  │         ├────────▶ │          │
  │◀────────┤ 500      │          │
```

## Test coverage by integration point

| Integration point | Has tests? |
|---|---|
| api-go → router-rust HTTP | No |
| api-go → Postgres | No |
| api-go → Redis | No |
| router-rust internal logic | Partial (3 tests) |
| router-rust → Postgres | No |
| worker-rust → Redis | No |
| worker-rust → Postgres | No |
| End-to-end | No |

After Phase 1+2 of 08, pure-function logic in all 3 services is covered. Integration points remain uncovered until Phase 3-4.

## Recommendations for hardening integration

1. **Health endpoints should check downstream connectivity** (DB ping, Redis ping) so that orchestrators can detect partial failures.
2. **Add a circuit breaker** to api-go's router HTTP client — if router is failing, fail fast with a clearer error.
3. **Add structured retry/backoff** to worker's BRPOP and DB calls — currently flat 500ms sleep on any error.
4. **Add a reaper process** for `running` generations older than 5 min and `provider_requests` rows where `status='running'` and INSERT was > 5 min ago.
5. **Add distributed tracing** with `OTEL_EXPORTER_OTLP_ENDPOINT` integration. The 3 services pass enough context (UUIDs everywhere) that adding span propagation is mostly free.
6. **Promote queue ops to Redis transactions or Lua scripts** if the BRPOP-then-DB-update gap becomes operationally problematic.
