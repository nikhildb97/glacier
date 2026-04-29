# 05 — State Ownership Map

## State inventory

### Persistent state — Postgres (the only durable store)

| Table | Owner (writer) | Reader(s) | Lifecycle | Mutations | Notes |
|---|---|---|---|---|---|
| `users` | none at runtime (seed only) | api-go (auth fallback only) | created in seed; never deleted | none after seed | Single demo row read by api-go via `DEMO_USER_ID` env. |
| `projects` | none at runtime (seed only) | api-go (`ensureProjectOwnership`) | created in seed | none after seed | Read-only validation gate. FK target for `generations`. |
| `model_registry` | none at runtime (seed only) | router-rust (`load_active_models`), api-go (read in `getGeneration` JOIN) | seed → static | none after seed | If `is_active=false` rows exist, router silently filters them. |
| `routing_policies` | none at runtime (seed only) | router-rust (`load_policy`) | seed → static | none after seed | Falls back to `'balanced'` if requested priority missing. Removing `'balanced'` row is a cliff. |
| `generations` | api-go (`createGeneration`), worker-rust (`mark_*`), api-go (`markGenerationFailed`) | api-go (read endpoints), worker-rust (`fetch_generation`) | created on POST, mutated through statuses, never deleted | INSERT (api-go), UPDATE status/output/cost/timestamps (worker, api-go) | **Single source of truth for generation status.** |
| `generation_status_events` | api-go, worker-rust | api-go (`getGenerationStatusHistory`) | append-only | INSERT only | The audit log. Should mirror every `generations.status` change but no DB enforcement. |
| `generation_feedback` | api-go (`submitFeedback`) | none in code (write-only sink) | append-only | INSERT only | No dedup/upsert. Multiple feedback rows per generation allowed. |
| `provider_requests` | worker-rust (`run_mock_provider`) | none in code (write-only sink) | one row per attempt | INSERT (start), UPDATE (end with status=completed/failed) | Per-attempt records; never cleaned up. |
| `routing_decisions` | api-go (`insertGeneration` tx) | api-go (`getGeneration`, `findGenerationByIdempotencyKey` LEFT JOIN for `reason`) | one row per accepted generation insert | INSERT only | Lost on idempotency-collision rollback (only winning tx survives). |
| `credit_transactions` | nobody | nobody | inert | none | Schema exists, zero code references it. Dead state. |

### Transient state — Redis

| Key | Owner (writer) | Reader | Type | Lifecycle | Notes |
|---|---|---|---|---|---|
| `generation_jobs` (env `GENERATION_QUEUE_NAME`) | api-go (`RPUSH` after insert), worker-rust (`RPUSH` on retry) | worker-rust (`BRPOP` 2s) | List | Per-job; ephemeral | Only Redis state. No DLQ, no visibility timeout, no acknowledgement. Crash between BRPOP and DB update = lost job. |

No other Redis keys exist. No pub/sub. No SETs. No EXPIREs.

### In-process state — api-go

| Field | Where | Lifetime | Mutations | Notes |
|---|---|---|---|---|
| `app.cfg` (`config` struct) | populated in `loadConfig` (line 200), held in `app` struct | process lifetime | none (immutable after init) | All env-derived knobs (`demoUserID`, `routerURL`, timeouts, queue name, etc.). |
| `app.db` (`*pgxpool.Pool`) | `pgxpool.NewWithConfig` | process lifetime | implicit checkout/return | Max 10 conns. |
| `app.redis` (`*redis.Client`) | `redis.NewClient` | process lifetime | implicit pool | go-redis manages the pool internally. |
| `app.router` (`*routerClient`) | constructed in `newApp` | process lifetime | none | Wraps `http.Client` with timeout. |
| `app.logger` (`*slog.Logger`) | `slog.New` | process lifetime | none | structured logger. |
| Per-request scratch (`generationContext`) | `chi.URLParam` parses, request context vars | per-request | none | Includes URL params, parsed bodies, decoded user UUID. |

### In-process state — router-rust

| Field | Where | Lifetime | Notes |
|---|---|---|---|
| `AppState { db, reliability_floor }` | constructed in `main` (line 167), cloned into axum extension | process lifetime | `db` is `sqlx::PgPool`. `reliability_floor` is `f64` from env. |
| `tracing` subscriber | global init in `main` | process lifetime | one-time. |
| Per-request: parsed `RouteRequest`, queried `RoutingPolicyRow`, queried `Vec<ModelRecord>`, computed `Vec<ScoredModel>` | local stack frames in `route_handler` | per-request | All local; no caches. |

### In-process state — worker-rust

| Field | Where | Lifetime | Notes |
|---|---|---|---|
| `Pool<Postgres>` | `PgPoolOptions::new()` (line 105) | process lifetime | sqlx pool, max 10. |
| `redis::Client` | `redis::Client::open` (line 117) | process lifetime | Reconnects per BRPOP via `get_async_connection`. |
| `WorkerConfig` | `WorkerConfig::from_env` | process lifetime | `queue_name`, `poll_interval_ms`, `max_retries`, `mock_output_base_url`. |
| Per-job: `JobPayload`, `GenerationRow`, retry counters | local stack frames in `process_next_job` | per-job | No persistent worker-side state. |

### Configuration / env state

Loaded once at startup, never reloaded:
- All `.env` values (`DATABASE_URL`, `REDIS_ADDR`, `ROUTER_URL`, `ROUTER_TIMEOUT_MS`, ports, `GENERATION_QUEUE_NAME`, `WORKER_MAX_RETRIES`, `WORKER_POLL_INTERVAL_MS`, `MOCK_OUTPUT_BASE_URL`, `RELIABILITY_FLOOR`, `DEMO_USER_ID`).
- The `dotenvy::from_filename(".env.example")` fallback at `apps/router-rust/src/main.rs:144` makes `.env.example` part of effective state.

## State boundaries

```
┌─────────────────────────────────────────────────────────────────────────────┐
│                              STATE OWNERSHIP                                 │
├─────────────────────────────────────────────────────────────────────────────┤
│                                                                              │
│  ╔═════════════╗      reads/writes      ╔════════════════════════════════╗   │
│  ║   api-go    ║◀────────────────────▶  ║  generations                   ║   │
│  ║  :8080      ║      writes (initial)  ║  generation_status_events      ║   │
│  ║             ║      writes (failed   ║  routing_decisions              ║   │
│  ║             ║       enqueue path)   ║  generation_feedback            ║   │
│  ║             ║──RPUSH──┐             ╚════════════════════════════════╝   │
│  ╚═════════════╝         │                                                   │
│        │                 ▼                                                   │
│        │   ┌──────────────────────────┐                                      │
│        │   │   Redis: generation_jobs │                                      │
│        │   │   (LIST, no expiry)      │                                      │
│        │   └──────────────────────────┘                                      │
│        │                 ▲ ▲                                                 │
│        │                 │ └──────RPUSH (retry)──┐                           │
│        │           BRPOP │                       │                           │
│        │                 │                       │                           │
│  ╔═════════════╗         │             ╔═════════════╗                       │
│  ║ router-rust ║         │             ║ worker-rust ║                       │
│  ║  :8081      ║         │             ║  :8082      ║                       │
│  ║             ║         │             ║             ║                       │
│  ╚═════════════╝         │             ╚═════════════╝                       │
│        │                 │                       │                           │
│        │ HTTP            │                       │                           │
│        │  POST /route    │                       │                           │
│  api-go┘                 │                       │                           │
│        │                                          │                          │
│        ▼ reads (read-only)                ▼ reads/writes                     │
│  ╔════════════════════════╗     ╔════════════════════════════════════╗      │
│  ║ model_registry         ║     ║ generations (status updates)        ║      │
│  ║ routing_policies       ║     ║ generation_status_events            ║      │
│  ║ (seed-only, static)    ║     ║ provider_requests                   ║      │
│  ╚════════════════════════╝     ╚════════════════════════════════════╝      │
│                                                                              │
│  Seeded but never written by code:  users, projects, model_registry,         │
│                                      routing_policies                        │
│  Defined but never used by code:    credit_transactions                     │
└─────────────────────────────────────────────────────────────────────────────┘
```

### Boundary rules

- **One writer per status transition**: api-go owns the `queued` insert. Worker owns `running`, `succeeded`, `failed` — except api-go also owns `failed` via `markGenerationFailed` when enqueue fails. So `failed` has two writers; both should compose, but no DB constraint enforces it.
- **`generations.status` is the single source of truth**; `generation_status_events` is the audit log. The contract is that every status change must appear in events, but it's only enforced at the application layer (each `mark_*` function does both writes in one tx).
- **Reads cross boundaries one-way**: api-go is the only HTTP read interface. Workers and router never serve generation queries.
- **Routing reads are immutable from runtime**: `model_registry` and `routing_policies` are seeded and never mutated by code. A schema change to either is a deploy-time event, not a runtime event.
- **Redis is *only* for the queue.** No caching, no rate limiting, no session state. If Redis is down, api-go fails enqueue (and writes `failed`); worker can't pop and just sleeps in a warn loop.

### Boundary violations / leaks (existing or potential)

- **`api-go` writes `failed` directly into `generations`** when `RPUSH` fails — a worker-domain status owned by api-go. Documented but the asymmetry is not test-protected.
- **Idempotency uses `(user_id, key)` with `user_id` hardcoded to demo**: changing `DEMO_USER_ID` mid-deploy "leaks" old state into a new effective tenant. If real auth is added later, all legacy demo records' idempotency keys will collide with new users (because the unique index is `(user_id, key)` and old user_ids stick around).
- **`provider_requests` is updated in two separate (non-tx) DB calls** — INSERT at start of `run_mock_provider`, UPDATE at end. The UPDATE is **not** in the same tx as the generation status update, so an interruption between them leaves `provider_requests.status='running'` orphaned even though the generation row moved to `succeeded`/`failed`.
- **`routing_decisions` lifecycle is bound to the *insert* transaction in api-go**, not the generation row. On idempotency collision, the losing tx's `routing_decisions` row is rolled back — there is no "every generation has exactly one routing_decisions row" guarantee at the DB level (no FK CHECK that mandates it; FK is just `ON DELETE CASCADE`).

## State changes per execution path

### Path A — `POST /v1/generations` happy path

| Step | Component | State changed | Atomicity |
|---|---|---|---|
| 1 | api-go | none (validate) | n/a |
| 2 | api-go | none (read `projects`) | single SELECT |
| 3 | api-go | none (read `generations` for idempotency) | single SELECT + LEFT JOIN |
| 4 | router-rust | none (reads `routing_policies` + `model_registry`) | single SELECT each |
| 5a | api-go | INSERT `generations` (status=`queued`) | one tx with 5b, 5c |
| 5b | api-go | INSERT `generation_status_events` (status=`queued`) | same tx |
| 5c | api-go | INSERT `routing_decisions` | same tx |
| 6 | api-go | RPUSH `generation_jobs` | separate (post-tx) |
| Worker step 1 | worker-rust | BRPOP `generation_jobs` | separate |
| Worker step 2 | worker-rust | UPDATE `generations` SET status=`running` | tx with step 3 |
| Worker step 3 | worker-rust | INSERT `generation_status_events` (running) | same tx |
| Worker step 4 | worker-rust | INSERT `provider_requests` (status=`running`) | separate single-statement |
| Worker step 5 | worker-rust | UPDATE `provider_requests` (status=`completed`) | separate single-statement |
| Worker step 6 | worker-rust | UPDATE `generations` SET status=`succeeded`, output_url, cost, latency | tx with step 7 |
| Worker step 7 | worker-rust | INSERT `generation_status_events` (succeeded) | same tx |

**Boundary risks**: steps 5/6 not atomic with the queue (DB committed before RPUSH). Worker steps 4/5 not atomic with steps 6/7. Both leak partial state on crash.

### Path B — Idempotency hit (pre-lookup)

| Step | Component | State changed |
|---|---|---|
| 1-3 | api-go | none (validate, project check, lookup hits) |
| 4 | api-go | none — return existing record + reason |

No state mutation. **Router is not called.** This is a key invariant: idempotent re-POST does NOT re-route or re-enqueue.

### Path C — Idempotency collision (race)

| Step | Component | State changed |
|---|---|---|
| 1-4 | both racers | reads, router calls (yes, both racers call router) |
| 5 | racer A | tx commits: INSERT generations + events + routing_decisions |
| 5 | racer B | tx INSERT fails on `23505`, **rolls back routing_decisions and event row** |
| 5b | racer B | re-fetch generation by key, return racer A's record |
| 6 | racer A | RPUSH succeeds |
| 6 | racer B | no RPUSH (returns existing) |

**State outcome**: one generation, one routing_decisions row (A's), one event log (A's). B's router call was wasted compute but produced no persistent state.

### Path D — Worker retry

| Step | Component | State changed |
|---|---|---|
| 1 | worker-rust | BRPOP returns payload |
| 2 | worker-rust | UPDATE generations SET status=`running` (in tx with event) |
| 3 | worker-rust | INSERT provider_requests (running) |
| 4 | worker-rust | UPDATE provider_requests (failed) — separate stmt |
| 5 | worker-rust | (handle_generation_failure path) — UPDATE generations SET status=`queued`, retry_count++, error_message + INSERT event (queued retry) — single tx |
| 6 | worker-rust | RPUSH original payload back to queue |

**State outcome on success of retry**: timeline is `queued → running → queued → running → succeeded`. The audit log shows two `running` events and two `queued` events. Consumers must group by `created_at`.

### Path E — Enqueue failure (api-go)

| Step | Component | State changed |
|---|---|---|
| 1-5 | api-go | tx commits with status=`queued` and event |
| 6 | api-go | RPUSH **fails** |
| 7 | api-go | UPDATE generations SET status=`failed`, error_message + INSERT event (failed) — separate tx |

**State outcome**: timeline is `queued → failed` with no `running` event. This violates the "every generation runs through `running` before terminal" assumption that any UI might encode. Worth pinning in tests.

## State-related risks

### 1. Lost state — high impact

- **Crash between BRPOP and `mark_generation_running` tx commit**: job vanishes from Redis, generation stays `queued` forever, no retry, no telemetry.
- **Crash between `RPUSH` (in api-go) and DB commit**: not actually a risk — DB commits first, then RPUSH. But the inverse (DB commit succeeds, RPUSH fails) → handled by `markGenerationFailed`. **However**, if Redis is unreachable for the entire RPUSH attempt AND `markGenerationFailed`'s second tx also fails (e.g., DB just dropped), generation stays `queued` and is never enqueued.
- **Worker shutdown mid-mock-provider**: the 1.2s sleep in `run_mock_provider` is interruptible. A SIGINT during the sleep aborts the in-flight UPDATE of `provider_requests`. The generation row was set to `running` and **stays running**. No reaper will ever transition it to `failed`.

### 2. Stale state — medium impact

- **`provider_requests.status='running'` rows orphaned**: any abrupt termination after step 3 in path A but before step 5. No reaper. Analytics queries that filter `WHERE status='running'` see false positives forever.
- **`generations.status='running'` orphaned**: same as above. No timeout/reaper.
- **`routing_decisions` from stale router schema**: if `model_registry` is updated and a model is removed, old `routing_decisions.candidates` JSONB still references the removed model_id. Reads still work (the JOIN is `LEFT JOIN model_registry`), but UI may break.

### 3. Duplicated state — low–medium impact

- **Multiple `generation_feedback` rows per generation**: by design, but if a UI assumes 1:1 it will break. Add `(generation_id, user_id)` unique constraint or upsert if dedup is desired.
- **Duplicate `provider_requests` rows on retry**: each retry creates a new row. This is intentional ("per-attempt"), so labeled "duplicated" only relative to a "one row per generation" misreading.
- **Duplicate `generation_status_events` rows**: same `status` value can repeat across retries (`queued → running → queued → running`). This is by design.

### 4. Unbounded growth

- **`generation_status_events`**: append-only, no TTL, no archival. Will grow with every status transition. Per generation: 2 events (happy path) up to ~`2 + 2*max_retries` events.
- **`provider_requests`**: append-only, no archival.
- **`generation_feedback`**: append-only.

None of these are problems at Phase 1 scale, but no rotation strategy exists for any of them.

### 5. Concurrency / race conditions

- **Two workers picking up the same job**: prevented if Redis is deployed correctly (BRPOP is atomic). But if a retry RPUSHes the same payload while the first worker is still processing a duplicate, both can hit `mark_generation_running` simultaneously and the UPDATE has no `WHERE status = 'queued'` clause to prevent the second one from re-flipping a `running` row to `running` and inserting a duplicate event.
- **api-go idempotency race**: covered above; converges correctly modulo wasted router calls.

### 6. Cross-service consistency

- **Worker writes vs api-go reads**: both use Postgres directly. `READ COMMITTED` (default) means an in-flight worker tx is invisible to api-go's GET — fine, but the GET returns the *previous* state until the worker commits. Clients polling `GET /v1/generations/{id}` will see status flap exactly when they expect it to.
- **`routing_decisions` reads in `getGeneration`** use `LEFT JOIN`, so a missing routing_decisions row produces nulls. If an external write removes the routing_decisions row but leaves the generation, the response shape becomes inconsistent (no `reason`, no `candidates`).

## Where state ownership creates risk

### Hot spots — single-writer invariant violated or weakly enforced

1. **`generations.status`** — written by api-go (queued, failed-on-enqueue-fail) AND worker (running, succeeded, failed-terminal). Two writers means a race in pathological cases (e.g., worker picks up a job that's already been marked failed by api-go). The terminal-state guard in worker (`if status in ('succeeded','failed') return`) handles this correctly today, but a future code change that removes that guard would break silently.
2. **`generation_status_events`** — multiple writers, no constraint that consecutive events have a valid transition. A bug that writes `succeeded → running` would persist with no signal.
3. **`provider_requests`** — owned by worker, but the row's lifecycle (INSERT then UPDATE in separate statements) crosses a non-atomic boundary. A database CHECK that `(status='completed' OR status='failed') ⇒ completed_at IS NOT NULL` would catch half-written rows.

### Cold spots — single-writer is clean

- `routing_decisions`: api-go is the sole writer, in one tx. Safe.
- `generation_feedback`: api-go is the sole writer. Safe.
- `users`, `projects`, `model_registry`, `routing_policies`: nobody writes at runtime. Effectively immutable. Safe.

### Recommendations

If state correctness becomes a priority, in this order:

1. **Add `WHERE status = 'queued'` to `mark_generation_running`'s UPDATE** so the transition is conditional. Returns 0 rows ⇒ skip the rest. Eliminates the multi-worker race.
2. **Make `provider_requests` INSERT and the subsequent UPDATE atomic** by deferring the INSERT until you know success/failure, or by wrapping in a tx with `mark_generation_*`.
3. **Add a DB CHECK on `generations.status`** listing valid values, so app bugs that write garbage fail loudly.
4. **Add a reaper** for `running` generations older than some threshold (e.g., `now() - interval '5 minutes'`). Marks them failed, writes an event.
5. **Add a unique index on `(generation_id, user_id)` in `generation_feedback`** if dedup is desired.
6. **Consider an outbox table** for the "DB committed, queue not yet pushed" gap, or use Redis transactions / lua scripts to make enqueue + DB updates closer to atomic. (Won't fully solve but reduces surface.)
