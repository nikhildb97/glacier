# 01 — System Deconstruction

## 8–10 bullet mental model

- **Purpose**: turn one user generation request into a routed, queued, executed video job with full audit trail. This is Phase 1 — the provider call is mocked, but every other piece (routing logic, persistence, queue, retry, status events, feedback) is real.
- **Three independent processes**, no shared library: `api-go` (HTTP intake, :8080), `router-rust` (HTTP scoring, :8081), `worker-rust` (Redis consumer, :8082 health only). They share Postgres + Redis, nothing else.
- **Single user model**: every api-go request is forced onto `cfg.demoUserID` (env `DEMO_USER_ID`). There is no auth; ownership scoping is by that one UUID.
- **Routing is pure-DB-driven**: `router-rust` reads `routing_policies` (weights per `priority`) and `model_registry` (active models), applies hard filters, scores, sorts, returns top + fallback. No external API calls.
- **Persistence is event-sourced for status**: every status change writes both `generations.status` AND a row in `generation_status_events`. Any code that bypasses the events table will silently break the timeline returned by `GET /v1/generations/{id}`.
- **Queue is a plain Redis list** (`generation_jobs`). Producer: `api-go` `RPUSH`. Consumer: `worker-rust` `BRPOP` (2s timeout). Retries are done by re-`RPUSH`-ing the original payload — there is no DLQ, no visibility timeout, no dedup.
- **Idempotency is enforced at two layers**: app-level pre-lookup + DB unique index on `(user_id, idempotency_key)`. The handler also handles the race by catching SQLSTATE `23505` and re-fetching.
- **Worker terminal-state guard**: `process_next_job` re-reads `generations.status` and skips if already `succeeded`/`failed` — protects against duplicate delivery (e.g., requeues that race with manual edits).
- **Mock provider has one deterministic failure trigger**: prompt containing `fail` (case-insensitive). This is the only knob to exercise retry/failure paths without changing code.
- **No tests across services** except 3 unit tests in `router-rust` (`score_models`, `apply_hard_filters`, tie-breaker). `api-go` and `worker-rust` are untested.

## Critical execution paths

### A. Create generation — `POST /v1/generations` (the only write path that touches all three components)

`apps/api-go/cmd/api/main.go:298` `createGeneration`:

1. **Decode + validate** (`decodeJSON` enforces 1 MiB limit, `DisallowUnknownFields`, single JSON value; `validateCreateGenerationRequest` enforces required fields, `0 < duration_seconds <= 30`, non-negative budget, idempotency_key ≤ 128 chars).
2. **Project ownership check** — `ensureProjectOwnership` (`SELECT 1 FROM projects WHERE id=$1 AND user_id=$2`). 404→400 mapping (`project_id not found for user`).
3. **Idempotency pre-lookup** — `findGenerationByIdempotencyKey`; on hit returns 200 with the existing generation, **including the original `routing_decisions.reason`** via LEFT JOIN.
4. **Router call** — `callRouter` POSTs to `${ROUTER_URL}/route` with `input_type: "text"` hard-coded, `routerTimeout` (default 5s). Maps router 400/422 through directly; everything else → 502. Validates returned UUIDs.
5. **DB write transaction** — `insertGeneration` opens one tx and writes 3 rows: `generations` (status=`queued`), `generation_status_events` (status=`queued`, message `"Generation queued for processing"`), `routing_decisions` (full router payload incl. `candidates`/`weights` as JSONB).
6. **Race guard** — if `INSERT generations` returns `23505` (the `(user_id, idempotency_key)` unique index), re-lookup and return the winning row. Note: `routing_decisions` from the losing call is rolled back with the tx.
7. **Enqueue** — `enqueueGeneration` builds `jobPayload` and `RPUSH`es to `generation_jobs`. **On enqueue failure** the code calls `markGenerationFailed` (separate tx) — generation lands in `failed` even though it was never attempted.
8. Respond 201 with `selected_model`, `fallback_model`, `estimated_cost_cents`, `estimated_latency_seconds`, `reason`.

### B. Routing — `POST /route` on router-rust

`apps/router-rust/src/main.rs:188` `route_handler`:

1. **Validate** (`prompt` non-empty, `0 < duration_seconds <= 30`, `input_type` non-empty).
2. **Load policy** for `req.priority` from `routing_policies`; if priority not found, **falls back to `'balanced'`** (silent — caller never knows).
3. **Load active models** (`is_active = true AND output_type = 'video'`).
4. **Hard filters** (`apply_hard_filters`): `input_type` in model's `input_types`, `aspect_ratio` in `aspect_ratios`, `duration_seconds <= max_duration_seconds`, `reliability_score >= max(env RELIABILITY_FLOOR, policy.reliability_floor)`, and if `budget_limit_cents` set, `estimate_cost_cents(...) <= budget`.
5. **Score** (`score_models`): per-axis scores in [0,1], weighted sum. Cost/latency normalized lower-is-better against the eligible set's min/max — so single-eligible-model edge case yields `cost = latency = 1.0`. Quality is `score/10`. `use_case_match` is binary 1.0 if `intent ∈ best_for` else 0.3.
6. **Sort** (`compare_scored_models`): score desc → reliability desc → cost asc → latency asc → slug asc (deterministic tie break).
7. Return `selected = scored[0]`, `fallback = scored.get(1)`. If no eligible models → 422 `"No eligible models after filters"`.
8. **Cost formula**: `ceil(avg_cost_cents * duration_seconds / 5.0)` — i.e. `avg_cost_cents` is treated as a 5s baseline. Latency is **not** scaled by duration.

### C. Job execution — worker loop (`apps/worker-rust/src/main.rs:174` `process_next_job`)

1. `BRPOP generation_jobs` with 2s timeout. Empty result → return (loop continues).
2. Parse JSON payload + UUID; on parse failure **drops the job silently** (warn log). No DLQ.
3. `fetch_generation` for status / retry_count / estimated_cost_cents.
4. **Terminal-state skip**: if status is `succeeded`/`failed` → drop.
5. If status is `queued` → `mark_generation_running` (tx: UPDATE + INSERT event).
6. Derive `provider` as everything before the first `_` in `selected_model` (e.g. `fal_kling_video → fal`).
7. **Run mock provider** (`run_mock_provider`): INSERT `provider_requests` row (status=`running`), `sleep(1200ms)`, then either:
   - prompt contains `fail` → UPDATE provider_requests to `failed` and `bail!` with error message
   - else → UPDATE provider_requests to `completed` with response payload, return Ok
8. On Ok → `mark_generation_succeeded` (sets `output_url = "{MOCK_OUTPUT_BASE_URL}/{generation_id}.mp4"`, actual cost from estimate, `latency_ms`, `completed_at`, event row).
9. On Err → `handle_generation_failure`: `next_retry = retry_count + 1`. If `next_retry <= max_retries` → set status back to `queued` + `retry_count` + error_message + event, then `RPUSH` the original payload (keeps original `created_at`). Else → status `failed`, `completed_at = now()`, event.
10. On any error in the loop iteration → log + `sleep(poll_interval)`, then continue. Loop never exits.

### D. Read paths

- `GET /v1/generations/{id}`: joins `generations` + `model_registry` (selected/fallback) + reads ordered `generation_status_events` for the timeline. Scoped by `user_id = demoUserID`.
- `GET /v1/generations?status=...&limit=N`: same join, optional status filter (validated against `{queued,running,succeeded,failed}`), `limit` bound 1–100, default 20, sorted `created_at DESC`.
- `GET /v1/generations/status`: `SELECT status, COUNT(*) GROUP BY status` for the demo user.
- `POST /v1/generations/{id}/feedback`: existence check, then INSERT into `generation_feedback`. Each insert is a new row — there is no upsert/dedup, so multiple feedback rows per generation are allowed.

## Implementation / test impact notes

**Files that matter most** (in priority order):
- `apps/api-go/cmd/api/main.go:298-381` — the only writer of generation/routing_decisions/initial event rows. Touch carefully.
- `apps/router-rust/src/main.rs:188-251, 338-434` — scoring + filter logic; the only place tests exist.
- `apps/worker-rust/src/main.rs:174-252, 344-420` — terminal-state guard, retry math, requeue. No tests.
- `db/migrations/001_init.sql` — schema constraints (CHECKs for score ranges, weight sum ≈ 1.0, non-negative numerics) act as the second line of defense. Add new migrations rather than editing.
- `db/seeds/001_seed.sql` — defines the only demo user/project the API talks to and the routing policies the router falls back to. Removing the `'balanced'` policy will break router fallback.

**Hidden coupling / contracts**:
- **Request shape mirrored across 3 places**: `createGenerationRequest` (api-go), `routerRequest` (api-go DTO), `RouteRequest` (router-rust). Add a field → update all three + `docs/contracts/*.md`.
- **`input_type` is hard-coded to `"text"` in api-go** (`callRouter`). If you ever expose image input, this is the choke point.
- **Status set is duplicated**: `isAllowedGenerationStatus` in api-go (`queued|running|succeeded|failed`) and the implicit set in worker. There is no DB enum.
- **Snake_case is baked into both wire format AND SQL columns** — JSON tags map 1:1 to columns. Any rename is a 3-place change.
- **Idempotency response shape**: pre-lookup returns 200 with the original record, post-conflict returns 200, normal create returns 201. Clients should not branch on status code alone.
- **`routing_decisions` is created per-request** even when the request later collides on idempotency — only the winning tx survives. Don't assume one-row-per-generation invariant.
- **Cost scaling is asymmetric**: cost scales linearly with duration, latency does not. Surfaces in router responses + worker `actual_cost_cents`.
- **Worker retries reuse the *original* payload** (not a fresh router call), so a failed retry will not re-route to the fallback model.
- **`mark_generation_failed` from api-go and `handle_generation_failure` from worker can race** if enqueue is slow and worker somehow sees the row first — but worker fetches by id so the failed row would just be skipped at step 4.

**Risky areas / things that will bite you**:
- `worker-rust` poll-loop has **no graceful shutdown** — `tokio::select!` on two infinite tasks; SIGINT just kills mid-tx.
- `BRPOP` failure causes a 500ms sleep then retry. A persistently broken Redis means infinite warn logs.
- `dotenvy::from_filename(".env.example")` is loaded as a fallback — values from `.env.example` will leak into prod runs if an env var isn't otherwise set.
- `pgxpool` and sqlx pools are both capped at 10 connections; with 3 services + worker reconnects this can starve a small Postgres.
- `provider_requests` rows never get `error_message` cleared on success of a later retry — they're per-attempt records.
- `mark_generation_running` only fires when status is `queued`; on retry, status was set back to `queued` by the previous failure, so this still works. But if you change the retry logic to set `running` directly, the event log will skip a transition.

**Where to add tests if you change anything**:
- Router scoring edge cases (single eligible model, all-zero weights for an axis, missing policy).
- Worker retry math (boundary at `max_retries`, what happens when DB is down mid-tx).
- API idempotency: concurrent identical requests should produce exactly one generation + one routing_decisions row.
- API enqueue failure path: ensure `markGenerationFailed` actually runs and the generation is queryable as `failed`.

## What to ignore for now

- `Makefile` / `docker-compose.yml` — only matters if you change the local-dev story.
- `credit_transactions` table — defined in schema but never written to by any service. Inert.
- `generation_feedback` analytics — no consumer reads this table; it's write-only for now.
- `RELIABILITY_FLOOR` env var on router — can stay default; the seeded policies set their own floors that already meet/exceed it.
- `JWT_SECRET` in `.env.example` — unused (no auth path exists).
- The `tower-http` envfilter mention in router-rust `main.rs:149` — there's no tower-http dependency wired up; cosmetic.
- `defaultRouterTimout` typo in api-go — works correctly, just ugly.
- Historical / phase planning context — README mentions "Phase 1" multiple times; don't infer architectural promises about Phase 2.
