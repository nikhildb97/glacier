# 07 — Deterministic vs Non-Deterministic Boundaries

## Deterministic logic — must be implemented exactly

These behaviors must produce **byte-identical outputs for identical inputs**. Tests must pin them precisely. Refactors require regression coverage.

### 1. Routing scoring & sort

**Where**: `apps/router-rust/src/main.rs:338-450`

| Function | Input → Output guarantee | Why deterministic |
|---|---|---|
| `apply_hard_filters` | `(models, req, reliability_floor) → Vec<ModelRecord>` — same set membership, preserving input order | Pure filter chain over `Vec<ModelRecord>`. No randomness, no time. |
| `estimate_cost_cents` | `(avg_cost_cents, duration_seconds) → i32 = ceil(avg * duration / 5.0)` | Pure arithmetic. The `ceil` is the integer boundary contract. |
| `normalize_quality` | `q → clamp(q/10, 0.0, 1.0)` | Pure. |
| `normalize_lower_is_better` | `(value, min, max) → 1.0 if min ≈ max else clamp((max-value)/(max-min), 0.0, 1.0)` | Pure. The `min ≈ max` early return is a critical contract: avoids NaN. |
| `score_models` | `(models, req, weights) → Vec<ScoredModel>` sorted by `compare_scored_models` | Pure transformation + deterministic sort. |
| `compare_scored_models` | `(a, b) → Ordering` with chain `score desc → reliability desc → cost asc → latency asc → slug asc` | Pure. The slug ordering is the deterministic backstop. |

**Test pinning strategy**: snapshot tests on `score_models` outputs for canonical input sets. The 3 existing tests pin some of this; gaps in 02 and 11 enumerate the rest.

### 2. Validation rules

**Where**:
- `apps/router-rust/src/main.rs:253-271` — `validate_request`
- `apps/api-go/cmd/api/main.go:1077-1115` — `validateCreateGenerationRequest`
- `apps/api-go/cmd/api/main.go:1117-1140` — `validateFeedbackRequest`

| Rule | Contract | Failure mode |
|---|---|---|
| `prompt` non-empty (after trim in api-go; non-empty in router) | Reject empty / whitespace-only | 400 `"prompt is required"` |
| `0 < duration_seconds <= 30` | Strict bounds | 400 `"duration_seconds must be in (0, 30]"` |
| `budget_limit_cents >= 0` | Non-negative integer if provided | 400 |
| `idempotency_key` length ≤ 128 | When provided | 400 |
| `project_id` parses as UUID | Strict UUID validation | 400 |
| Feedback `score_*` ∈ {1,2,3,4,5} | Integer set membership | 400 |

**Deterministic to the byte**: error messages are part of the API contract — clients may match on them. Changes are breaking.

### 3. SQL queries & schema constraints

**Where**: `db/migrations/001_init.sql`, all `INSERT`/`UPDATE`/`SELECT` in services.

| Behavior | Contract |
|---|---|
| `(user_id, idempotency_key)` unique index | DB-enforced. Duplicate insert → SQLSTATE `23505`. |
| `weight_quality + ... + weight_reliability = 1.0` CHECK | DB-enforced. Insert violation → constraint error. |
| `reliability_score ∈ [0,1]` CHECK | DB-enforced. |
| `score_overall ∈ [1,5]` CHECK | DB-enforced. App also validates. |
| `output_type = 'video'` filter in `load_active_models` | App-enforced. Schema doesn't restrict. |
| `is_active = true` filter | App-enforced. |
| `created_at` ordering for events | App-enforced (`ORDER BY created_at ASC`). Microsecond-precision tie not broken. |

**Deterministic to the row**: queries return rows in a defined order or panic. The `LIMIT` clauses, the `ORDER BY` clauses, and the predicates are all part of the data contract.

### 4. Status transitions (allowed values)

**Where**: implicit in code; no DB enum.

| Status | Producer | Allowed transitions |
|---|---|---|
| `queued` | api-go (initial), worker (retry) | → `running` (worker), → `failed` (api-go enqueue-fail) |
| `running` | worker | → `succeeded`, → `queued` (retry), → `failed` |
| `succeeded` | worker | terminal |
| `failed` | api-go (enqueue-fail), worker (terminal) | terminal |

**Deterministic to the state machine**: any code path that produces a status outside this set is a bug. The `isAllowedGenerationStatus` (api-go line 1043) governs **read filters**, not writes — so the write-side contract is convention-only.

### 5. Wire format casing & shape

| Layer | Contract |
|---|---|
| HTTP request bodies | snake_case JSON. UUIDs as strings. Timestamps as RFC3339. |
| HTTP response bodies | snake_case JSON. Same conventions. |
| DB column names | snake_case, mirror JSON. |
| Redis payload (`generation_jobs`) | JSON, snake_case, schema in `apps/worker-rust/src/main.rs:50-66` (`JobPayload`). |

**Deterministic to the field name**: changing `selected_model` to `selectedModel` or `selectedModelId` breaks api-go ↔ router-rust ↔ worker-rust simultaneously.

### 6. Idempotency lookup query

**Where**: `apps/api-go/cmd/api/main.go:552-595`

The `findGenerationByIdempotencyKey` SELECT has a specific shape: it `LEFT JOIN`s `routing_decisions` to recover the original `reason`. **This shape must not change** without updating the response contract — clients receive `reason` even on idempotency hits.

### 7. UUID generation

**Where**: `gen_random_uuid()` in Postgres defaults; `Uuid::new_v4()` is **not** used in code.

**Deterministic to the source**: all UUIDs originate at the DB, not the app. This means UUIDs are not visible until INSERT returns, which constrains code that needs an ID before commit.

## Non-deterministic / heuristic / approximate logic — can be stubbed or simplified

These behaviors involve external systems, time, randomness, or tunable thresholds. Tests should mock them or verify ranges, not exact values.

### 1. Mock provider behavior

**Where**: `apps/worker-rust/src/main.rs:446-526` — `run_mock_provider`

| Behavior | Determinism level | How to handle in tests |
|---|---|---|
| `tokio::sleep(1200ms)` | Fixed but timing-dependent | Mock with `tokio::test` and `pause()` clock, or test the surrounding logic without the sleep. |
| `prompt.to_lowercase().contains("fail")` | **Deterministic** — this trigger IS the contract for forcing failure | Test as deterministic; don't stub. |
| `output_url = "{base_url}/{generation_id}.mp4"` format | Deterministic given inputs | Verify exact format. |
| The "completed" payload structure | Deterministic | Snapshot test. |

This function is **mostly deterministic but I/O-bound** (writes to `provider_requests`). The `fail` keyword is the testing seam.

### 2. External HTTP calls

**Where**:
- `apps/api-go/cmd/api/main.go:518-572` — `callRouter`
- `apps/router-rust/src/main.rs:166-181` — server itself doesn't call out, but is called by api-go.

| Behavior | Determinism level | How to handle in tests |
|---|---|---|
| `routerHTTPClient.Do(req)` | Non-deterministic (network) | Mock with `httptest.NewServer` or interface-mock the `routerClient`. |
| `ROUTER_TIMEOUT_MS` triggers | Time-dependent | Test with synthetic delay; don't pin timeout duration in tests. |
| Status code mapping (200 → success, 400/422 passthrough, others → 502) | Deterministic | Test each branch with mocked responses. |

### 3. Database I/O

**Where**: every `pgxpool.Query`, `sqlx::query`, etc.

| Behavior | Determinism level |
|---|---|
| Query returns the data we wrote | Deterministic given the schema |
| Connection pool checkout | Non-deterministic timing |
| Lock contention / `SELECT FOR UPDATE` semantics | Deterministic but observable timing |
| `ON CONFLICT DO NOTHING` / `23505` raising | Deterministic in semantics |

**Test approach**: integration tests with testcontainers Postgres (recommended for cross-service flows); unit tests should mock or use sqlx's `Execute` in `--offline` mode.

### 4. Redis operations

**Where**:
- `apps/api-go/cmd/api/main.go:689-728` — `enqueueGeneration` (RPUSH)
- `apps/worker-rust/src/main.rs:204-241` (BRPOP) and `412-419` (RPUSH retry)

| Behavior | Determinism level |
|---|---|
| `RPUSH` returns new list length | Deterministic |
| `BRPOP` blocks with 2s timeout | Time-dependent; deterministic on timeout/empty |
| Connection failure modes | Non-deterministic |

**Test approach**: redis testcontainer or fakeredis. Mocking the client interface is also viable.

### 5. Time-dependent fields

| Field | Source | Determinism |
|---|---|---|
| `generations.created_at` | Postgres `now()` | Wall-clock; non-deterministic |
| `completed_at`, `started_at` | Postgres `now()` or worker `Utc::now()` | Same |
| `latency_ms` | Worker computes `(completed - started).num_milliseconds()` | Approximately equals 1200 + DB write time |
| `ROUTER_POLL_INTERVAL_MS`, `WORKER_POLL_INTERVAL_MS` | Configured timing | Tunable |

**Test approach**: don't assert exact timestamps. Use `assert!(timestamp > some_baseline)` or freeze the clock in tests where possible.

### 6. Concurrency-sensitive ordering

| Behavior | Why non-deterministic |
|---|---|
| Order of two concurrent `POST /v1/generations` with same idempotency key | Race; one wins, but which is unpredictable |
| Order of events when DB tx commit timestamps overlap | Microsecond-precision tie |
| Order in which two workers BRPOP simultaneously | Redis serializes but the assignment to a specific worker is unobservable |
| `generation_status_events` ordering for events written in the same Postgres tx | Depends on `now()` precision and statement order — usually monotonic but not strictly |

**Test approach**: don't assert specific orderings unless using `id ASC` as secondary; assert *invariants* (e.g., "exactly one row created").

### 7. Logging output

**Where**: every `slog.Info`, `tracing::info!`, etc.

**Determinism**: logs are intended for humans and observability tools. Don't pin log strings in tests. They are **non-deterministic in style** by design.

## Testing strategy by category

### Pure-function tests (deterministic, fastest)

**Targets**: validation, routing math, scoring, normalize/clamp helpers, retry decision math, status allowlist, decode bounds.

**Estimated count**: ~80 tests across all three services. Most can run in <1ms each.

**Layout**:
- `apps/router-rust/src/main.rs` — extend `mod tests` (add ~16 tests).
- `apps/worker-rust/src/main.rs` — new `mod tests` (extract pure helpers; add ~9 tests).
- `apps/api-go/cmd/api/main_test.go` — new file (add ~28 sub-tests).

### Stateful unit tests with mocks (deterministic, medium-fast)

**Targets**: idempotency lookup, transaction commit/rollback, RPUSH-fail compensation, BRPOP-empty no-op.

**Estimated count**: ~10-20 tests, each requiring a mock DB or fake Redis.

**Layout**:
- Use `pgxpool` interface mocks (or testcontainers-go) for api-go.
- Use sqlx test pool for Rust.
- Use `mini-redis` or interface-mocked Redis client.

### Integration tests (deterministic-ish, slow)

**Targets**: cross-service flow (POST → router → DB → queue → worker → DB).

**Estimated count**: 5-10 tests.

**Layout**: testcontainers Postgres + Redis, spin up all 3 services, run curl-style scenarios.

### Property/fuzz tests (deterministic semantics, exploratory)

**Targets**: routing math invariants (e.g., "score is always in [0,1]" given valid weights), retry math (`next_retry = retry_count + 1` always increases), ordering stability under permutation.

**Estimated count**: 3-5 properties, each with ~100 cases via `proptest` or `quickcheck`.

## Boundaries that need attention

### 1. The `fail` keyword in mock provider

**Status**: deterministic by design, but it's a dual-use boundary (test scaffolding + production code).

**Risk**: a real prompt containing `fail` (e.g., `"failsafe demonstration"`) is treated as a forced failure. This is documented in `AGENTS.md` but is a footgun.

**Recommendation**: keep as-is for Phase 1 (it's the only knob), but mark clearly in docs and add a test pinning the case-insensitive substring match so future edits don't regress it.

### 2. Provider derivation from slug

**Status**: deterministic but ambiguous semantics (`runway_gen3 → runway` vs `kling-1.5 → kling-1.5`).

**Recommendation**: extract `derive_provider(slug: &str) -> &str` and pin its behavior with tests for both cases. Alternatively, add a `provider` column to `model_registry` and read it directly.

### 3. Reliability floor composition

**Where**: `apps/router-rust/src/main.rs:230` — `effective_floor = max(env_floor, policy.reliability_floor)`.

**Status**: deterministic but cross-source (env + DB).

**Recommendation**: log the effective floor when filtering. Add a test that pins the `max` semantics.

### 4. Status events ordering

**Status**: time-dependent (microsecond `created_at`).

**Recommendation**: add a secondary `id ASC` ordering in `getGenerationStatusHistory` to break ties deterministically.

### 5. Routing policy fallback

**Status**: deterministic (always falls back to `'balanced'`), but invisible to caller.

**Recommendation**: log the fallback and include it in the response `reason` string when used.

## Summary

| Category | Bytes-deterministic? | Test approach |
|---|---|---|
| Validation | Yes | Pure-function tests, pin error strings |
| Routing math | Yes | Pure-function tests, snapshot scores |
| SQL semantics | Yes (given a fixed schema) | Integration with testcontainers |
| Wire format | Yes | Contract tests via doc + struct mirror |
| Status state machine | Yes | Pure-function tests on `isAllowedGenerationStatus` + integration tests for transitions |
| Mock provider | Mostly yes (the `fail` trigger is the only knob) | Pure-function test on `should_force_failure` |
| External HTTP | No | Mock |
| DB / Redis I/O | Semantics yes, timing no | Mock or testcontainer |
| Timestamps | No (wall clock) | Don't assert; only assert relative ordering |
| Logs | No (free text) | Never assert |

The deterministic-vs-non-deterministic boundary lines up cleanly with **pure-function vs I/O-bound code**. Pure functions are abundant in router-rust and the validation layer of api-go; the I/O is where the tests have to reach for mocks or testcontainers. Phase 1's heaviest determinism debt is the **mocked provider**: it's deterministic but isolated, and the `fail` keyword is the only branch — a clean target to lock down with one test.
