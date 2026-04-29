# 12 — Thin Implementation Strategy

The smallest implementation that adds meaningful coverage and closes the highest-impact bug surfaces. Built on the priority plan in 08 but distilled to a single coherent change ready to execute.

## Goal

One PR. ~+780 lines added, ~+15 lines removed. Adds ~80 unit tests. Fixes 4 concrete bugs. No new dependencies. No architectural changes.

## Change set (7 atomic patches)

### A. Drop `.env.example` fallback (cleanup)

**Files**:
- `apps/api-go/cmd/api/main.go:186-193` — remove 3 lines
- `apps/router-rust/src/main.rs:144` — remove 1 line
- `apps/worker-rust/src/main.rs:47-54` — remove 7 lines

**Risk**: low. `.env.example` was a footgun — values leaked into prod when env vars were unset. Removing it forces explicit configuration. Existing `.env` loading still works.

### B. Add `WHERE status = ?` guards to worker UPDATEs

**File**: `apps/worker-rust/src/main.rs`

| Function | Change |
|---|---|
| `mark_generation_running` (line ~268) | Add `AND status = 'queued'` to WHERE |
| `mark_generation_succeeded` (line ~305) | Add `AND status = 'running'` to WHERE |
| `mark_generation_failed` (line ~354) | Add `AND status IN ('queued', 'running')` to WHERE |
| `handle_generation_failure` retry-branch UPDATE (line ~387) | Add `AND status = 'running'` to WHERE |

**Risk**: low. UPDATE returning 0 rows is now a possibility — but `process_next_job`'s terminal-state guard handles re-entry. New tests in patch D verify the math behind the transitions.

### C. Extract pure helpers in worker-rust

**File**: `apps/worker-rust/src/main.rs`

Extract three pure functions and update call sites:

```rust
fn derive_provider(slug: &str) -> &str {
    slug.split('_').next().unwrap_or("mock")
}

fn should_force_failure(prompt: &str) -> bool {
    prompt.to_lowercase().contains("fail")
}

#[derive(Debug, PartialEq, Eq)]
enum RetryDecision {
    Retry { next: i32 },
    Terminal { attempts: i32 },
}

fn compute_retry_decision(retry_count: i32, max_retries: i32) -> RetryDecision {
    let next = retry_count + 1;
    if next <= max_retries {
        RetryDecision::Retry { next }
    } else {
        RetryDecision::Terminal { attempts: next }
    }
}
```

Update 3 call sites (in `process_next_job` and `handle_generation_failure`). The call-site behavior is unchanged — these are just refactors to enable testing.

**Risk**: low. Behavioral identity is preserved.

### D. Add unit tests

#### D.1 — `apps/router-rust/src/main.rs` `mod tests`

Extend the existing `mod tests` block with ~16 new tests. Each ≤ 15 lines. No new fixture files.

Coverage:
- `validate_request` (5 tests covering A1.1, A1.3, A1.6, A1.5 boundary, A1.7).
- `estimate_cost_cents` (3 tests covering A5.1, A5.2, A5.4).
- `normalize_quality` (1 test covering clamp at value > 10).
- `normalize_lower_is_better` (2 tests covering A6.1 and A6.4).
- `use_case_match` branch (1 test confirming 0.3 floor).
- `apply_hard_filters` (4 tests covering A2.2, A2.3, A2.4, A2.8 budget=None).

#### D.2 — `apps/worker-rust/src/main.rs` `mod tests` (new)

Add ~9 tests:
- `derive_provider` (3 tests: with `_`, no `_`, empty).
- `should_force_failure` (3 tests: case-insensitive, false case, substring footgun pinned).
- `compute_retry_decision` (3 tests: retry, boundary terminal, max_retries=0).

#### D.3 — `apps/api-go/cmd/api/main_test.go` (new file)

Add ~28 sub-cases across 7 tests:
- `TestValidateCreateGenerationRequest` (10 sub-cases).
- `TestValidateFeedbackRequest` (4 sub-cases).
- `TestDecodeJSON` (4 sub-cases).
- `TestIsAllowedGenerationStatus` (5 sub-cases).
- `TestNullableString` (3 sub-cases).
- `TestNullableInt` (2 sub-cases).

**Risk**: zero. Tests only.

## What's deliberately not in this PR

- Empty `idempotency_key` validation (Phase 2.2 in 08). Cleaner as its own PR — needs careful migration of existing data if any prod records exist.
- Integration test infrastructure (testcontainers). Big enough to deserve its own PR.
- `generation_feedback` dedup migration. Schema change.
- Reaper for orphaned `running` rows. Operational change.
- DB CHECK on `generations.status`. Migration + careful rollout.
- CI workflow. Separate ops PR.

## Acceptance criteria

1. `cargo test -p router-rust` passes — 19 tests (3 existing + 16 new).
2. `cargo test -p worker-rust` passes — 9 tests (all new).
3. `go test ./...` in api-go passes — ~28 sub-cases.
4. Existing 3 router tests still pass identically (no regressions).
5. End-to-end smoke test from README still works (manual verification):
   ```
   curl -s -X POST http://localhost:8080/v1/generations -H "Content-Type: application/json" -d '{"project_id":"22222222-2222-2222-2222-222222222222","prompt":"cinematic sneaker ad","intent":"product_ad","priority":"balanced","duration_seconds":5,"aspect_ratio":"9:16","budget_limit_cents":150,"idempotency_key":"demo-1"}'
   ```
6. `cargo fmt`, `gofmt -w .`, `cargo clippy --all-targets` are clean.

## Why this is "thin"

| Dimension | Choice |
|---|---|
| Files touched | 5 (3 source files, 1 new test file, no new deps) |
| New abstractions | 1 enum (`RetryDecision`), 3 free functions (all in same file) |
| New dependencies | 0 |
| Schema changes | 0 |
| Behavior changes | 4 narrow bug fixes (env-leak, 4 worker UPDATE WHEREs) |
| Test additions | ~80 unit tests, all pure-function, all <50ms each |
| Lines of code | ~+780 / ~−15 net (90%+ in test code) |

The strategy avoids:
- New abstraction layers / interfaces.
- New runtime dependencies (testcontainers, mockery, mockall).
- Changes to public APIs (HTTP request/response shapes are untouched).
- Schema changes that require migrations.
- Anything that touches the cross-service contract.

## Why this is "correct"

The patches are independently verifiable:

- **Patch A** (`.env.example` removal) is a deletion. A failing service after this change indicates a missing `.env` — which is the fix.
- **Patch B** (UPDATE WHERE guards) only restricts which rows are updated. It can never broaden the set. New tests in D.2 (`compute_retry_decision`) lock the math; the actual UPDATE clauses are a defensive concurrency-only change.
- **Patch C** (helpers extraction) is a pure refactor. The new `derive_provider`, `should_force_failure`, and `compute_retry_decision` are equivalence-preserving extracts — tests in D.2 pin them to current behavior.
- **Patch D** (tests) only reads existing code; it can't introduce regressions in production paths.

## Estimated implementation time

- Patches A + B + C: ~30 min for an experienced dev.
- Patch D.1 (router-rust tests): ~30 min.
- Patch D.2 (worker-rust tests): ~20 min.
- Patch D.3 (api-go tests): ~45 min (longest because new file + Go conventions).

**Total: ~2 hrs of focused work.**

## What this enables next

After this lands:
- Future refactors of `score_models`, `apply_hard_filters`, validation, and worker retry logic become safe — covered by tests.
- The pure-helper extraction pattern in worker-rust can be extended to api-go and router-rust as new logic is added.
- Integration test infrastructure (Phase 3 of 08) can be added without conflicting with this PR.
- The 4 concrete bug fixes harden the hottest paths against multi-worker races and config drift.

This is the "thinnest" change that meaningfully improves correctness and testability without expanding scope.
