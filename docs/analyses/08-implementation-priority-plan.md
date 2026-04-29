# 08 — Implementation Priority Plan

A file-by-file plan to add the missing test coverage and close the highest-blast-radius bug surfaces from analyses 02-07. Ordered by dependency, ROI, and minimal risk.

## Goals

1. Bring test coverage from `~3 tests in 1 file` → `~80 tests in 4 files`.
2. Close the 3 highest-impact bug surfaces (worker race, idempotency edge cases, provider derivation).
3. Keep changes surgical: no architectural rewrites, no new dependencies (with one optional exception for testcontainers).

## Phased order

### Phase 1 — Pure-function test coverage (1-2 hrs, zero risk)

Add tests against logic that already works correctly. No code changes; just lock behavior.

#### 1.1 — Extend `apps/router-rust/src/main.rs` `mod tests`

Add ~16 tests covering:
- `validate_request` (5 tests: empty prompt, duration=0, duration=31, empty input_type, valid)
- `estimate_cost_cents` (3 tests: duration=5, duration=10, duration=7 with ceil)
- `normalize_quality` (1 test: clamp at 12.0 → 1.0)
- `normalize_lower_is_better` (2 tests: equal min/max → 1.0; general case)
- `use_case_match` inline branch (1 test: intent not in best_for → 0.3)
- `apply_hard_filters` per-clause (4 tests: input_type, aspect_ratio, duration, budget=None)

**Estimated diff**: +200 lines in `mod tests`, no production code changes.

#### 1.2 — Add `apps/worker-rust/src/main.rs` `mod tests`

Refactor first: extract three pure helpers from inline logic.

```rust
fn derive_provider(slug: &str) -> &str { slug.split('_').next().unwrap_or("mock") }
fn should_force_failure(prompt: &str) -> bool { prompt.to_lowercase().contains("fail") }
fn compute_retry_decision(retry_count: i32, max_retries: i32) -> RetryDecision { ... }
```

Update 3 call sites to use them. Add ~9 tests:
- `derive_provider` — `runway_gen3` → `runway`, `kling-1.5` → `kling-1.5`, empty → `mock`.
- `should_force_failure` — `fail`, `Fail`, `failsafe`, `safe` (false), empty (false).
- `compute_retry_decision` — `(0,2)→Retry{1}`, `(1,2)→Retry{2}`, `(2,2)→Terminal`, `(0,0)→Terminal`, `(3,2)→Terminal` (defensive).

**Estimated diff**: +60 lines refactor (helpers), +120 lines tests, ~10 lines call-site changes.

#### 1.3 — Create `apps/api-go/cmd/api/main_test.go`

New test file. ~28 sub-cases across:
- `TestValidateCreateGenerationRequest` (10 sub-cases: empty prompt, duration=0/31, missing intent/priority/aspect, invalid UUID, idempotency_key 129 chars, negative budget, valid)
- `TestValidateFeedbackRequest` (4 sub-cases: score=0/1/5/6, all valid)
- `TestDecodeJSON` (4 sub-cases: 1 MiB exact, 1 MiB+1 fails, unknown field rejected, multiple JSON values rejected)
- `TestIsAllowedGenerationStatus` (5 sub-cases: each allowed value + `cancelled` + empty)
- `TestNullableString` (3 sub-cases: empty → nil, whitespace preserved in non-empty, normal string)
- `TestNullableInt` (2 sub-cases: nil pointer → nil, value → wrapped)

**Estimated diff**: +280 lines new file.

**Phase 1 total**: ~+750 lines, all in test code or pure-function refactors. Zero behavior change. Catches future regressions on the most-likely-to-break logic.

---

### Phase 2 — Surgical bug fixes (1 hr, low risk)

Each fix is a small change with a corresponding test from Phase 1 to verify.

#### 2.1 — Add `WHERE status = ?` guards to worker UPDATEs

**File**: `apps/worker-rust/src/main.rs`

| Function | Current | Fixed |
|---|---|---|
| `mark_generation_running` (line 268-285) | `WHERE id = $1` | `WHERE id = $1 AND status = 'queued'` |
| `mark_generation_succeeded` (line 305-324) | `WHERE id = $1` | `WHERE id = $1 AND status = 'running'` |
| `mark_generation_failed` (line 354-364) | `WHERE id = $1` | `WHERE id = $1 AND status IN ('queued', 'running')` |
| `handle_generation_failure` retry-branch UPDATE (line 387-394) | `WHERE id = $1` | `WHERE id = $1 AND status = 'running'` |

**Why**: prevents the multi-worker race documented in 04. Even if two workers BRPOP the same payload (e.g., a duplicated retry), only one can transition `queued → running`; the second's UPDATE returns 0 rows and the worker should treat that as a no-op (the existing terminal-state guard at the top of `process_next_job` will kick in for the second iteration).

**Estimated diff**: ~12 lines changed across 4 functions.

#### 2.2 — Fix idempotency edge case: empty `idempotency_key`

**File**: `apps/api-go/cmd/api/main.go:1077-1115` — `validateCreateGenerationRequest`

Currently allows `idempotency_key = ""` (no length check on lower bound). This makes `""` a global single-flight lock — first POST wins, subsequent POSTs with `""` get the original record back.

**Fix**: require either `idempotency_key` to be omitted/null OR ≥ 1 char.

```go
if req.IdempotencyKey != nil {
    s := strings.TrimSpace(*req.IdempotencyKey)
    if s == "" {
        return errors.New("idempotency_key, when provided, must be non-empty")
    }
    if len(*req.IdempotencyKey) > 128 {
        return errors.New("idempotency_key must be ≤ 128 chars")
    }
}
```

**Estimated diff**: ~6 lines changed.

#### 2.3 — Add `id ASC` secondary sort to status events query

**File**: `apps/api-go/cmd/api/main.go:1009-1041` — `getGenerationStatusHistory`

Add `, id ASC` after `created_at ASC` to break microsecond ties deterministically.

**Estimated diff**: 1 line changed.

#### 2.4 — Drop `.env.example` fallback

**Files**:
- `apps/api-go/cmd/api/main.go:186-193` — remove `.env.example` paths
- `apps/router-rust/src/main.rs:144` — remove `dotenvy::from_filename(".env.example")`
- `apps/worker-rust/src/main.rs:47-54` — remove `.env.example` paths

**Why**: `.env.example` values leaking into prod is documented as a footgun. The `.env` file is sufficient.

**Estimated diff**: ~10 lines removed total.

**Phase 2 total**: ~+30 lines added, ~+15 lines removed. Behavior changes are isolated and verifiable by Phase 1 tests + manual smoke test.

---

### Phase 3 — Integration test infrastructure (3-4 hrs, medium risk)

Lay groundwork for cross-service tests. Don't write more tests yet; just enable them.

#### 3.1 — Add testcontainers-go dependency to api-go

**File**: `apps/api-go/go.mod`

```
require github.com/testcontainers/testcontainers-go v0.30.0
```

#### 3.2 — Add a `tests/` integration test directory in api-go

`apps/api-go/tests/integration_test.go`:
- Spin up Postgres + Redis containers.
- Run migrations + seed.
- Start api-go in a goroutine.
- Stub router-rust with `httptest.NewServer`.
- Run end-to-end POST → DB assertions.

**Initial test**: just verifies container plumbing works. No assertions on Glacier behavior yet.

**Estimated diff**: ~150 lines new file + go.mod + go.sum delta.

#### 3.3 — Add a `tests/` directory for Rust services

For router-rust and worker-rust: use `sqlx::test` macro with `cargo test --features=postgres`.

`apps/router-rust/tests/integration.rs`:
- Connect to a fresh test DB (use `sqlx::test`).
- Apply migrations.
- Seed minimal data.
- POST to `/route` and verify response.

**Estimated diff**: ~100 lines per service (worker-rust is similar).

**Phase 3 total**: infrastructure only. Costs ~3 hrs setup, pays back over time as integration tests are added.

---

### Phase 4 — Critical integration tests (2-3 hrs, low-medium risk)

Once Phase 3 plumbing exists, write the 5-10 highest-value integration tests.

1. **End-to-end happy path**: POST → poll → succeeded.
2. **Idempotency same-key**: two POSTs with the same key → one generation, one routing_decisions row, one event log of length N.
3. **Worker retry on `fail` prompt**: prompt `"please fail this"` → worker retries `WORKER_MAX_RETRIES` times → terminal `failed` with full event log.
4. **Worker terminal-state guard**: pre-set `succeeded`, push job → no DB writes happen.
5. **API enqueue failure**: stop Redis, POST → 500 + generation row marked `failed`.
6. **Router policy fallback**: POST with `priority="unknown"` → router uses `'balanced'` policy.

**Estimated diff**: ~50 lines per test, ~6 tests = 300 lines total.

---

### Phase 5 — Operational hardening (deferred)

These are valuable but not test-blocked. Consider after Phases 1-4.

| Item | File | Risk |
|---|---|---|
| Add `running_at` reaper job (transitions `running` rows older than 5 min to `failed`) | new file or worker `main.rs` | medium — needs careful handoff to existing workers |
| Add DB CHECK on `generations.status` | new migration `db/migrations/002_status_check.sql` | low — but locks the status set |
| Add `(generation_id, user_id)` unique to `generation_feedback` | migration | low |
| Add graceful shutdown to worker (SIGINT handler) | `apps/worker-rust/src/main.rs` `main()` | low |
| Add structured tracing for "fallback policy used" | `apps/router-rust/src/main.rs` `load_policy` | trivial |
| Add CI workflow (.github/workflows/ci.yml) | new file | low |

---

## Summary table

| Phase | Files touched | Lines added | Risk | Time | What it unlocks |
|---|---|---|---|---|---|
| 1 | 3 (extend 1, refactor 1, new 1) | ~750 | none | 1-2 hr | Coverage of 80% of pure functions; safety net for refactors |
| 2 | 3 | ~30 net | low | 1 hr | Closes worker race, empty-idempotency edge, env-leak |
| 3 | 4 (deps + 3 test entry points) | ~350 + deps | medium | 3-4 hr | Infrastructure for cross-service tests |
| 4 | 1-2 (new integration test files) | ~300 | low | 2-3 hr | 6 high-value end-to-end checks |
| 5 | 4-5 (migrations, reaper, CI) | ~200 | medium | deferred | Production readiness |

## Recommended start

Do **Phase 1 + Phase 2** as a single PR (~3 hrs, ~+780 lines, very low risk). This:
- Adds ~80 unit tests covering everything pure-function in the codebase.
- Fixes 4 concrete bugs (worker race, empty idempotency key, status-event ordering tie, env-leak).
- Doesn't introduce new dependencies.
- Doesn't break existing 3 tests.
- Establishes the testing pattern that future PRs can extend.

Phases 3-5 should be separate PRs as appetite allows.
