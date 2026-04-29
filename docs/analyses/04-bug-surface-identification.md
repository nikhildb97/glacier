# 04 — Bug Surface Identification

## Top failure surfaces (ranked by blast radius)

### 1. `worker-rust` — duplicate / lost job execution at the queue boundary

**Where**: `apps/worker-rust/src/main.rs`
- `process_next_job` (lines 174-252)
- `handle_generation_failure` + `requeue_job` (lines 372-420)
- `mark_generation_running` (lines 263-291), `mark_generation_succeeded` (293-340), `mark_generation_failed` (342-370)

**Why this fails**:

- **No atomicity between Redis BRPOP and DB state.** A job is popped from `generation_jobs` first; the DB is updated second. If the worker crashes between the two, the job is gone and the generation stays `queued` forever. There's no DLQ, no visibility timeout, no acknowledgement.
- **Multi-worker race on the same generation.** `mark_generation_running`'s `UPDATE generations SET status='running' WHERE id=$1` does **not** check the current status. Two workers reading the same payload (e.g., from a duplicated requeue) can both flip `queued → running`, both write `generation_status_events`, both call `run_mock_provider`, and both attempt `mark_generation_succeeded`. The terminal-state guard at line 199 only catches sequential races, not concurrent ones.
- **Retry requeue uses the *original* JSON payload** (line 412), preserving `created_at`. If the consumer of `generation_status_events` keys off `(generation_id, created_at)` for ordering, the retried event has a stale timestamp from the producer's perspective — but the worker actually re-uses `enqueued_at` from the wire payload, not the DB. This means the order of events vs. retries on the wire is decorrelated from the actual retry attempt time.
- **`handle_generation_failure` writes status, then enqueues** (lines 387 → 412). If `RPUSH` fails after the DB transaction commits, the row stays `queued` with `retry_count` already incremented and never gets retried. There is no compensating action.
- **`run_mock_provider`'s "fail" trigger is case-insensitive substring match** (line 469): a perfectly legitimate prompt like `"failsafe demonstration"` will be treated as a forced failure. There's no test, no doc warning.
- **Provider derivation from slug** (line 215): `selected_model.split('_').next().unwrap_or("mock")` returns `"runway"` for `runway_gen3` but returns the **whole slug** for `kling-1.5` (no underscore). Schema-allowed slugs without underscores silently mis-attribute providers in `provider_requests.provider`, breaking later analytics joins.
- **Worker has no graceful shutdown.** `tokio::select!` over two infinite tasks; SIGINT cuts mid-transaction. If it cuts between `INSERT generation_status_events` and the `UPDATE generations` (they run in the same tx so this is safe) but before `RPUSH` of a retry, the generation is left in inconsistent app-visible state. Bigger risk: between `UPDATE provider_requests SET status='completed'` (line 504, **not in a tx with the generation update**) and `mark_generation_succeeded`. Half-written state survives.

### 2. `api-go` — `POST /v1/generations` can leave the system in an inconsistent state

**Where**: `apps/api-go/cmd/api/main.go`
- `createGeneration` (298-381)
- `insertGeneration` (599-687) — the 3-table transaction
- `enqueueGeneration` (689-728) and the failure-fallback at lines 367-374

**Why this fails**:

- **Enqueue happens after the DB commit** (line 367). If Redis is briefly unavailable, the code marks the generation `failed` (lines 367-374) — but the row already has `routing_decisions` written and a `queued` event recorded. The next event row says `failed` with no `running` in between, breaking the implicit `queued → running → succeeded|failed` invariant the readers expect.
- **`markGenerationFailed` runs in a *separate* transaction** from the original insert. Between commit-of-insert and commit-of-fail, a reader can see status=`queued`. A worker can also pop the job (Redis is back up by then) — but wait, `RPUSH` failed, so it shouldn't have been in the queue. Unless `RPUSH` partially succeeded (network split-brain). Worth flagging: `enqueueGeneration` doesn't check `IntCmd.Err()` independent of the connection-level error path.
- **Idempotency race** (lines 351-364): the unique-violation handler re-fetches by `(user_id, idempotency_key)` and returns the winning row. But the **losing** transaction had already inserted into `routing_decisions` and rolled it back. That's fine — except `insertGeneration`'s transaction also calls `INSERT INTO generation_status_events`. If the unique violation is on the second `INSERT`, you've burned a router call, returned the original record, and the winning record has only its own event log. This is correct, but only because the unique violation is on the first `INSERT`. **There is no test that verifies which `INSERT` raises 23505 in practice.**
- **`callRouter` validates UUIDs from the router response** (lines 565-572) but doesn't validate that `selected_model.model_id` corresponds to an *active, video-output* model. If router-rust is somehow misconfigured (or its DB is ahead of api-go's expectations), api-go writes a model_id that violates downstream worker expectations.
- **Project ownership check uses 404→400 mapping** (line 312): legitimate "project doesn't exist" returns `400 project_id not found for user`. This conflates "you sent garbage" with "your project was deleted" — a UX bug at minimum, but more importantly: if `ensureProjectOwnership` fails for any reason other than "no row" (timeout, conn error), it returns a generic 500, while a **deleted project** returns 400. Asymmetric error semantics.
- **Body limit (1 MiB) is decoded inside `decodeJSON`** but `validateCreateGenerationRequest` doesn't bound `prompt` length explicitly — a 999 KiB prompt would be accepted. Postgres `TEXT` accepts it, the router accepts it, but the worker's mock provider also accepts it — no upper bound until the wire limit. Real providers will reject; the system leaks "queued" jobs.

### 3. `router-rust` — incorrect ranking when the eligible set is small or skewed

**Where**: `apps/router-rust/src/main.rs`
- `score_models` (360-419)
- `normalize_lower_is_better` (445-450)
- `apply_hard_filters` (338-358)

**Why this fails**:

- **Single-eligible-model case**: `normalize_lower_is_better` returns `1.0` when `max ≈ min` (line 446). For one model, cost and latency both score `1.0` regardless of absolute values — composition with quality and reliability still ranks the only candidate first, but the **score is artificially inflated**, which leaks into the `routing_decisions.candidates` JSONB and the `reason` string ("score=0.97"). External tooling reading these scores for trend analysis will see meaningless numbers.
- **`avg_cost_cents` baseline drift**: cost is computed as `ceil(avg_cost_cents * duration_seconds / 5.0)`. Models in `model_registry` are seeded with costs at 5s, but **nothing enforces this**. If anyone seeds a 10-second-baseline model and writes `avg_cost_cents = 200`, the router under-counts by 2× for any duration ≠ 5. There is no schema CHECK on the duration assumption.
- **Latency does NOT scale with duration** (line 386 just reads `avg_latency_seconds`). For the cost-weighted models, this is fine; for any latency-weighted policy on a 30s generation, the comparative latency between models becomes meaningless.
- **Reliability floor "max" composition** (line 230: `effective_floor = max(env_floor, policy.reliability_floor)`): this is correct, but the **policy is silently overridden** if env is set higher than expected. Operators changing `RELIABILITY_FLOOR` accidentally exclude models a policy should allow. There's no telemetry on which floor was applied.
- **`'balanced'` fallback in `load_policy`** (lines 286-296): if the requested policy doesn't exist, the router silently falls back to `'balanced'`. The caller never knows. If someone deletes the `'balanced'` row from `routing_policies`, **every unknown-priority request errors with `AppError::Database`**, but for `'balanced'` itself, the original `Ok(None)` from the SELECT becomes a 500 with no clear "policy missing" semantics.
- **Tie-break stability**: after the `final_score` tie, the chain is reliability desc → cost asc → latency asc → slug asc. **Slug** is the deterministic backstop. If two models share a slug (schema doesn't prevent this, only `(provider, model_slug)` is implicitly unique via primary key + business convention), the sort is non-deterministic. There's no DB unique constraint on `model_slug` alone.

### 4. Status / event timeline corruption

**Where**: distributed
- `apps/api-go/cmd/api/main.go` — `markGenerationFailed` (843-877)
- `apps/worker-rust/src/main.rs` — `mark_generation_running` (263), `mark_generation_succeeded` (293), `mark_generation_failed` (342)
- `db/migrations/001_init.sql` — `generations.status` and `generation_status_events`

**Why this fails**:

- **No DB-level invariant on transitions.** The schema accepts arbitrary `status` strings (no enum, no CHECK constraint listing valid values). The app-side allowlist `isAllowedGenerationStatus` (api-go line 1043) only governs *query filters*, not writes. A bug that writes `status='cancelled'` would persist with no early signal.
- **No constraint that every `generations.status` change has a matching `generation_status_events` row.** Both worker and api-go discipline this, but a future migration that touches `generations` directly (e.g., via psql) will silently break the timeline.
- **Worker writes events with `created_at = now()` set by Postgres default**; the API's `getGenerationStatusHistory` orders `BY created_at ASC` (line 1027). If two events land in the same microsecond (Postgres default `NOW()` is microsecond-resolution but multi-statement txs can collapse), order becomes ambiguous. Mitigated by `id` as secondary, but the API doesn't add an `id ASC` tiebreaker.
- **`generation_status_events.message` is constructed in code per-call site**. Six different message strings are spread between api-go and worker. Any UI matching on these strings will desync.
- **Retry `queued` event is written by `mark_generation_failed`'s retry branch?** No — `handle_generation_failure` writes `INSERT INTO generation_status_events (generation_id, status, message) VALUES ($1, 'queued', $2)` (line 397) **before** the requeue. If `requeue_job` later fails, the event log says `queued` but the row truly is `queued` and unrunnable. The state is consistent in DB but inconsistent with the queue.

### 5. Idempotency window

**Where**: `apps/api-go/cmd/api/main.go`
- `findGenerationByIdempotencyKey` (lines 552-595)
- `insertGeneration` 23505 handler (lines 660-668)

**Why this fails**:

- **Two simultaneous requests with the same `(user_id, idempotency_key)`** both call `findGenerationByIdempotencyKey` (returns nothing for both), both call `callRouter` (router does the work twice — wasted resources), both attempt `INSERT INTO generations` (one wins on `23505`, one re-fetches). **Net result is correct**, but you've paid for two router calls, and if the router has side effects (it doesn't today, but `routing_decisions` rows are written in api-go's tx — so only one survives), you've coupled router idempotency to api-go's transaction boundary.
- **Idempotency is keyed by `(user_id, key)` with `user_id = demoUserID`** for the entire system. If `DEMO_USER_ID` is changed mid-run, idempotency keys stop colliding with prior records. The fact that auth is hardcoded to a single user makes this currently fine, but the moment real auth is added, every legacy record's idempotency key collides with all *new* users.
- **Empty `idempotency_key`** is allowed (the validator only checks length ≤ 128). Multiple `POST` requests with `""` would all hit the unique index — the first succeeds, the rest get 23505 and re-fetch the *first* one. Effectively, `""` becomes a global "single-flight" lock. Likely unintended.

## Where new tests will catch the most bugs

Ranked by ROI (test cost vs. surface covered):

### 1. Worker retry math (highest ROI)

`apps/worker-rust/src/main.rs:373-410` — `handle_generation_failure`. Pure function on `(retry_count, max_retries)` with side effects bracketed by clear DB writes.

**Tests to add** (extract the retry decision into a pure helper first):

- `retry_count = 0, max_retries = 2` → next_retry = 1, status = `queued`, requeue.
- `retry_count = 1, max_retries = 2` → next_retry = 2, status = `queued`, requeue.
- `retry_count = 2, max_retries = 2` → next_retry = 3, **status = `failed`**, no requeue. (Boundary: `>` vs `>=`.)
- `retry_count = 3, max_retries = 2` → defensive: should still go `failed`, not panic.
- `max_retries = 0` → first failure goes straight to `failed`.

**Catches**: off-by-one in retry policy, infinite-retry bug if comparator flips, retry-count drift on requeue.

### 2. Router scoring under skewed inputs

`apps/router-rust/src/main.rs:360-419` — same surface as existing 3 tests but covering uncovered branches.

**Tests to add**:

- `score_models` with **single eligible model** → `cost = 1.0, latency = 1.0` regardless of absolute values; final score still bounded; `[0]` is that model.
- `apply_hard_filters` with `input_type` mismatch only → drops it.
- `apply_hard_filters` with `aspect_ratio` mismatch only → drops it.
- `apply_hard_filters` with `duration > max_duration_seconds` only → drops it.
- `apply_hard_filters` with `budget_limit_cents = None` → never drops on budget (T1 implicitly relies on this; pin it).
- `estimate_cost_cents(50, 10)` → 100 (linear scale). `estimate_cost_cents(50, 7)` → ceil(70) = 70.
- `compare_scored_models` with everything equal **except slug** → smaller slug wins (T3 doesn't isolate this).
- `score_models` with `intent` not in any model's `best_for` → `use_case_match = 0.3` and final scores reflect that.
- `validate_request`: empty prompt → `InvalidRequest`. `duration_seconds = 0` → `InvalidRequest`. `duration_seconds = 31` → `InvalidRequest`. Empty `input_type` → `InvalidRequest`.

**Catches**: math bugs in normalization, off-by-one in duration ceiling, missing-branch coverage in filters.

### 3. API validators and idempotency lookup

`apps/api-go/cmd/api/main.go` — pure validator functions and the lookup query.

**Tests to add** (Go testing, no DB):

- `validateCreateGenerationRequest`: empty prompt, prompt 1 char, intent missing, priority missing, duration ≤ 0, duration = 31, aspect_ratio missing, project_id non-UUID, idempotency_key 129 chars, `budget_limit_cents = -1`, all valid → no error.
- `validateFeedbackRequest`: score_overall = 0, 1, 5, 6 → expect 0/6 to fail; null score → fail.
- `decodeJSON`: 1 MiB exact body, 1 MiB + 1 byte body, body with unknown field → all expected behaviors.
- `isAllowedGenerationStatus`: each of `queued/running/succeeded/failed` → true; `cancelled`, empty, uppercase → false.

**Catches**: validation drift between contract docs and code; silent acceptance of invalid input.

### 4. End-to-end happy-path (integration test, lower ROI but high value)

Spin up Postgres + Redis test containers, run all three services, hit `POST /v1/generations` with a non-`fail` prompt, poll until `succeeded`.

**Catches**: cross-service contract drift, missing migrations, env config breakage.

## Code areas that survive refactors safely

These are stable and shouldn't be the target of testing investment:

- **`docs/contracts/*.md`**: human-reference only, no executed code.
- **`db/migrations/001_init.sql`**: append-only by convention; CHECK constraints already enforce the most important invariants (`weight_quality + weight_cost + ... = 1.0`, `reliability ∈ [0,1]`, `score ∈ [1,5]`).
- **`db/seeds/001_seed.sql`**: dev-only, not on the critical path.
- **Health endpoints** (`/health` in api/router/worker): trivial, hard to break.
- **`docker-compose.yml` / `Makefile`**: dev infra; runtime correctness doesn't depend on these in production.
- **`AppError::IntoResponse`** in router-rust (line 124-139): one-to-one mapping, easy to read.
- **Routing policy weight CHECK** (`weight_quality + weight_cost + weight_latency + weight_use_case_match + weight_reliability = 1.0`): DB-enforced, hard to drift.
- **`pgcrypto` UUID generation**: relies on Postgres, not app code.
- **`gen_random_uuid()` defaults**: same.

## Summary

The two highest-blast-radius surfaces are the **worker's queue ↔ DB ↔ retry transitions** and the **API's create-generation transaction + enqueue boundary**. Both have:
- Multi-step state changes across at least two systems (Redis + Postgres or HTTP + Postgres + Redis).
- No tests at all.
- Compensating logic that only kicks in on the unhappy path (and is itself untested).

Add 3 small test files to lock down (1) worker retry math, (2) router edge cases, (3) API validators. That's the cheapest large reduction in failure surface.
