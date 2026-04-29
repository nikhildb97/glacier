# 11 — Edge Case Enumeration

Comprehensive enumeration of edge cases for the critical paths, organized by component. Each entry includes the input shape, the expected behavior, and where the guard should live.

## A. `apps/router-rust/src/main.rs`

### A.1 — `validate_request`

| # | Input | Expected | Guard location |
|---|---|---|---|
| A1.1 | `prompt = ""` | `InvalidRequest("prompt is required")` | `validate_request` line 257 |
| A1.2 | `prompt = "   \n\t"` (whitespace-only) | `InvalidRequest("prompt is required")` | `prompt.trim().is_empty()` check |
| A1.3 | `duration_seconds = 0` | `InvalidRequest("duration_seconds must be in (0, 30]")` | `validate_request` line 263 |
| A1.4 | `duration_seconds = -1` | `InvalidRequest(...)` | Same |
| A1.5 | `duration_seconds = 30` | OK (boundary inclusive) | Same — must be `<= 30`, not `< 30` |
| A1.6 | `duration_seconds = 31` | `InvalidRequest(...)` | Same |
| A1.7 | `input_type = ""` | `InvalidRequest("input_type is required")` | `validate_request` line 268 |

### A.2 — `apply_hard_filters`

| # | Input shape | Expected | Guard |
|---|---|---|---|
| A2.1 | One model, all 5 filters pass | Returns `[model]` | All `.filter()` clauses |
| A2.2 | Model with `input_types = ["video"]`, req `input_type = "text"` | Dropped | filter clause 1 |
| A2.3 | Model with `aspect_ratios = ["16:9"]`, req `aspect_ratio = "9:16"` | Dropped | filter clause 2 |
| A2.4 | Model `max_duration_seconds = 5`, req `duration_seconds = 10` | Dropped | filter clause 3 |
| A2.5 | Model `max_duration_seconds = 10`, req `duration_seconds = 10` | OK (boundary inclusive) | Same |
| A2.6 | Model `reliability = 0.74`, floor `0.75` | Dropped | filter clause 4 |
| A2.7 | Model `reliability = 0.75`, floor `0.75` | OK (boundary inclusive) | Same |
| A2.8 | `budget = None`, model cost 999 | OK (filter skipped) | filter clause 5 conditional |
| A2.9 | `budget = Some(50)`, model `avg_cost_cents = 200`, duration 5 | Dropped (200 > 50) | filter clause 5 |
| A2.10 | `budget = Some(50)`, model `avg_cost_cents = 50`, duration 5 | OK (boundary inclusive) | Same |
| A2.11 | `budget = Some(0)` | All cost > 0 dropped | Same |
| A2.12 | Empty input `[]` | Returns `[]` | Iterator passthrough |

### A.3 — `score_models`

| # | Input | Expected | Guard |
|---|---|---|---|
| A3.1 | Empty `models` | Returns `[]` (no `[0]` access) | `score_models` returns Vec |
| A3.2 | Single eligible model | Returns `[that_model]` with `cost = latency = 1.0` | `normalize_lower_is_better` early return on `min ≈ max` |
| A3.3 | All models have identical cost & latency | All get `cost = latency = 1.0` | Same |
| A3.4 | Intent in zero models' `best_for` | All get `use_case_match = 0.3` | Inline `iter().any()` |
| A3.5 | Two models, identical inputs except `quality_score` | Higher quality wins (with non-zero quality weight) | Score sum |
| A3.6 | Two models, identical except cost | Cheaper wins (with non-zero cost weight) | Score sum |
| A3.7 | All weights zero | All scores = 0; sort falls through to tie-break chain | `compare_scored_models` |

### A.4 — `compare_scored_models`

| # | Two scored models | Expected winner |
|---|---|---|
| A4.1 | Different scores | Higher score |
| A4.2 | Same score, different reliability | Higher reliability |
| A4.3 | Same score & reliability, different cost | Lower cost |
| A4.4 | Same score, reliability, cost; different latency | Lower latency |
| A4.5 | Same score, reliability, cost, latency; different slug | Lexicographically smaller slug |
| A4.6 | Truly identical (incl. slug) | Equal — sort is stable |

### A.5 — `estimate_cost_cents`

| # | Input | Expected |
|---|---|---|
| A5.1 | `(50, 5)` | 50 |
| A5.2 | `(50, 10)` | 100 |
| A5.3 | `(50, 30)` | 300 |
| A5.4 | `(50, 1)` | `ceil(10) = 10` |
| A5.5 | `(50, 7)` | `ceil(70) = 70` |
| A5.6 | `(50, 0)` | 0 (validate_request rejects this earlier; but defensive 0) |
| A5.7 | `(0, 5)` | 0 |

### A.6 — `normalize_lower_is_better`

| # | Input `(value, min, max)` | Expected |
|---|---|---|
| A6.1 | `(50, 50, 50)` | 1.0 (early return) |
| A6.2 | `(40, 40, 100)` | 1.0 (the min, best score) |
| A6.3 | `(100, 40, 100)` | 0.0 (the max, worst score) |
| A6.4 | `(70, 40, 100)` | 0.5 (midpoint) |
| A6.5 | `(0, 40, 100)` | clamp to 1.0 |
| A6.6 | `(200, 40, 100)` | clamp to 0.0 |
| A6.7 | `(50, 60, 50)` (min > max — should never happen but defensive) | implementation-defined; current code returns clamped value |

### A.7 — `route_handler` integration paths

| # | Scenario | Expected response |
|---|---|---|
| A7.1 | Valid request, eligible models exist | 200 + selected + fallback |
| A7.2 | Validation fails | 400 |
| A7.3 | Policy not found, balanced fallback exists | 200 (silent fallback) |
| A7.4 | Policy not found, balanced also missing | 500 (Database error) |
| A7.5 | All models filtered out | 422 `NoRoutableModel` |
| A7.6 | DB connection drops | 500 |

## B. `apps/api-go/cmd/api/main.go`

### B.1 — `validateCreateGenerationRequest`

| # | Input deviation | Expected error |
|---|---|---|
| B1.1 | `prompt = ""` | `"prompt is required"` |
| B1.2 | `prompt = "   "` (whitespace-only) | Same |
| B1.3 | `intent = ""` | `"intent is required"` |
| B1.4 | `priority = ""` | `"priority is required"` |
| B1.5 | `aspect_ratio = ""` | `"aspect_ratio is required"` |
| B1.6 | `duration_seconds = 0` | `"duration_seconds must be in (0, 30]"` |
| B1.7 | `duration_seconds = -1` | Same |
| B1.8 | `duration_seconds = 31` | Same |
| B1.9 | `duration_seconds = 30` | OK |
| B1.10 | `budget_limit_cents = -1` | `"budget_limit_cents must be >= 0"` |
| B1.11 | `idempotency_key = ""` | After Phase 2.2 fix: error; currently OK (allowed) |
| B1.12 | `idempotency_key` 129 chars | `"idempotency_key must be ≤ 128 chars"` |
| B1.13 | `project_id` not a UUID | rejected at parse time before validator |

### B.2 — `validateFeedbackRequest`

| # | Input | Expected |
|---|---|---|
| B2.1 | `score_overall = 1` | OK |
| B2.2 | `score_overall = 5` | OK |
| B2.3 | `score_overall = 0` | error "score_overall must be in [1,5]" |
| B2.4 | `score_overall = 6` | Same |
| B2.5 | `score_overall = nil` (missing) | error "score_overall is required" |
| B2.6 | `score_overall = 3, score_quality = 0` | error on score_quality |
| B2.7 | All scores in [1,5] | OK |

### B.3 — `decodeJSON`

| # | Input | Expected |
|---|---|---|
| B3.1 | Body exactly 1 MiB of valid JSON | OK |
| B3.2 | Body 1 MiB + 1 byte | error (truncation produces invalid JSON) |
| B3.3 | Body has unknown field `{"foo":1}` for struct without `foo` | error "json: unknown field..." |
| B3.4 | Body has multiple JSON values: `{"a":1}{"b":2}` | error (second decode != EOF) |
| B3.5 | Empty body | error (EOF on first decode) |
| B3.6 | Malformed JSON | parse error |
| B3.7 | Invalid UTF-8 | parse error |

### B.4 — `createGeneration` flow

| # | Scenario | Expected |
|---|---|---|
| B4.1 | Happy path, no idempotency | 201 with new generation |
| B4.2 | Same idempotency key, second request | 200 with original generation |
| B4.3 | Concurrent identical requests | One 201, others 200 (race-converged) |
| B4.4 | Project doesn't exist | 400 "project_id not found for user" |
| B4.5 | Project belongs to different user | Same as B4.4 (intentionally same response) |
| B4.6 | Router timeout | 502 |
| B4.7 | Router 422 (no eligible) | 422 propagated |
| B4.8 | Router 400 | 400 propagated |
| B4.9 | DB connection drops mid-tx | 500 |
| B4.10 | Redis RPUSH fails | 500 + generation row marked `failed` |

### B.5 — Read endpoints

| # | Scenario | Expected |
|---|---|---|
| B5.1 | `GET /v1/generations/{valid-id-owned-by-demo}` | 200 |
| B5.2 | `GET /v1/generations/{valid-id-NOT-owned}` | 404 |
| B5.3 | `GET /v1/generations/{not-a-uuid}` | 400 |
| B5.4 | `GET /v1/generations?status=invalid` | 400 |
| B5.5 | `GET /v1/generations?status=queued` | 200 with filtered list |
| B5.6 | `GET /v1/generations?limit=0` | 400 or clamp to default |
| B5.7 | `GET /v1/generations?limit=101` | clamp to 100 |
| B5.8 | `GET /v1/generations?limit=foo` | 400 |
| B5.9 | `GET /v1/generations/status` | 200 with summary |

### B.6 — `submitFeedback`

| # | Scenario | Expected |
|---|---|---|
| B6.1 | Valid feedback for owned generation | 201 |
| B6.2 | Generation doesn't exist | 404 |
| B6.3 | Generation owned by different user | 404 (security: don't leak existence) |
| B6.4 | Score outside range | 400 |
| B6.5 | Multiple feedback for same generation | All accepted (no dedup) |

## C. `apps/worker-rust/src/main.rs`

### C.1 — `process_next_job`

| # | Scenario | Expected |
|---|---|---|
| C1.1 | Valid payload, status=queued | mark running → run provider → mark succeeded |
| C1.2 | Status=succeeded already | Skip silently (terminal-state guard) |
| C1.3 | Status=failed already | Skip silently |
| C1.4 | Status=running (worker crashed mid-run) | Skip `mark_running`, proceed to provider call (no event for re-attempt) |
| C1.5 | Generation row missing | Warn log, drop |
| C1.6 | Invalid JSON payload | Warn log, drop (no panic) |
| C1.7 | `generation_id` not a UUID | Warn log, drop |
| C1.8 | `mark_running` fails (DB error) | Return Err to outer loop |
| C1.9 | Provider succeeds | mark succeeded; status='running' guard (Phase 2.1) accepts |
| C1.10 | Provider fails, retry budget left | mark queued + RPUSH original payload |
| C1.11 | Provider fails, retry exhausted | mark failed |
| C1.12 | Provider fails, RPUSH fails after DB commit | Generation stuck queued; outer loop logs error |

### C.2 — `compute_retry_decision`

| # | `(retry_count, max_retries)` | Expected |
|---|---|---|
| C2.1 | `(0, 2)` | `Retry { next: 1 }` |
| C2.2 | `(1, 2)` | `Retry { next: 2 }` |
| C2.3 | `(2, 2)` | `Terminal { attempts: 3 }` |
| C2.4 | `(0, 0)` | `Terminal { attempts: 1 }` (no retries allowed) |
| C2.5 | `(3, 2)` (defensive — shouldn't happen) | `Terminal` |
| C2.6 | `(0, 1)` | `Retry { next: 1 }` |
| C2.7 | `(1, 1)` | `Terminal { attempts: 2 }` |

### C.3 — `derive_provider`

| # | Slug | Expected |
|---|---|---|
| C3.1 | `"runway_gen3"` | `"runway"` |
| C3.2 | `"fal_kling_video"` | `"fal"` (only first segment) |
| C3.3 | `"kling-1.5"` (no underscore) | `"kling-1.5"` (whole slug) |
| C3.4 | `""` | `"mock"` (unwrap_or fallback) |
| C3.5 | `"_leading"` (starts with underscore) | `""` (split returns empty first segment) |

### C.4 — `should_force_failure`

| # | Prompt | Expected |
|---|---|---|
| C4.1 | `"please fail this"` | true |
| C4.2 | `"FAIL"` | true |
| C4.3 | `"Fail"` | true |
| C4.4 | `"failsafe demonstration"` | **true** (substring match — known footgun) |
| C4.5 | `"safe and stable"` | false |
| C4.6 | `""` | false |
| C4.7 | `"   "` | false |

### C.5 — `run_mock_provider`

| # | Scenario | Expected |
|---|---|---|
| C5.1 | Normal prompt | INSERT pr (running) → sleep 1.2s → UPDATE pr (completed) → return Ok |
| C5.2 | "fail" prompt | INSERT pr (running) → UPDATE pr (failed) → bail! |
| C5.3 | Sleep interrupted (signal) | tokio sleep is cancellable; UPDATE never runs; pr orphaned |
| C5.4 | DB connection drops mid-INSERT | Err propagated; no follow-up UPDATE |

### C.6 — Worker outer loop

| # | Scenario | Expected |
|---|---|---|
| C6.1 | BRPOP timeout (no jobs) | Continue loop, no sleep |
| C6.2 | BRPOP returns Err (Redis disconnect) | Log + sleep poll_interval, continue |
| C6.3 | `process_next_job` returns Err | Log + sleep poll_interval, continue |
| C6.4 | Process keeps running indefinitely | Yes (no exit condition) |
| C6.5 | SIGINT received | Hard kill mid-tx; no graceful shutdown |

## D. Cross-service edge cases

### D.1 — Idempotency

| # | Scenario | Expected |
|---|---|---|
| D1.1 | Two identical concurrent POSTs | One 201, one 200; both router calls fire; one routing_decisions row survives |
| D1.2 | Same key, different prompt | Router called twice; router result of *first* survives; second POST returns first's record (silent prompt mismatch) |
| D1.3 | Same key after DEMO_USER_ID changes | New record created (different `(user_id, key)`) |
| D1.4 | Empty idempotency_key, repeated | After Phase 2.2 fix: 400. Currently: all collapse to one record |

### D.2 — Status timeline

| # | Scenario | Timeline |
|---|---|---|
| D2.1 | Happy path | queued → running → succeeded |
| D2.2 | One retry | queued → running → queued → running → succeeded |
| D2.3 | Retries exhausted | queued → running → queued → running → ... → failed |
| D2.4 | Enqueue fails (api-go) | queued → failed (no running) |
| D2.5 | Worker crashes after marking running | queued → running → (forever) — no reaper |

### D.3 — Connection pool exhaustion

| # | Scenario | Expected |
|---|---|---|
| D3.1 | api-go saturated (10/10 conns) | New requests block on pool checkout, eventually timeout → 500 |
| D3.2 | router-rust saturated | Same |
| D3.3 | worker pool exhausted (single-threaded) | Worker can't make progress; loop iteration errors out |

### D.4 — Time-related

| # | Scenario | Expected |
|---|---|---|
| D4.1 | Two events written in same Postgres tx | created_at may be identical to microsecond precision |
| D4.2 | Clock skew between worker and api-go | latency_ms may be slightly off |
| D4.3 | Long-running generation crosses midnight | created_at and completed_at on different dates — fine, no special logic |

## Where to implement guards

Most guards already exist; the following gaps remain:

1. **Empty idempotency_key** — guard in `validateCreateGenerationRequest`. (Phase 2.2)
2. **Worker UPDATE race** — `WHERE status = ?` clauses. (Phase 2.1)
3. **`provider_requests` orphaned 'running' rows** — would need a reaper or DB CHECK; deferred to Phase 5.
4. **Status timeline integrity** — would need a DB trigger to enforce events-on-status-change; deferred.
5. **`should_force_failure` substring vs whole-word** — current behavior is intentional; only add a doc warning.
6. **Provider derivation ambiguity** — could add a `provider` column to `model_registry`; deferred.

## Test priority

By how cheap and how high-impact:

**Tier 1 (cheap & critical)**: A1, A2, B1, B2, B3, C2, C3, C4 — all pure-function, all in Phase 1 of 08.

**Tier 2 (medium cost)**: B4, B5, C1 — require some test scaffolding (mocks or testcontainers). Phase 3-4 of 08.

**Tier 3 (high cost / deferred)**: D1, D2, D3, D4 — require integration tests with real Postgres + Redis + multiple processes. Phase 4 of 08.
