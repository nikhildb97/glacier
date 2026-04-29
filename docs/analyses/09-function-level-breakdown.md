# 09 — Function-Level Breakdown

Per-function expected behavior for the functions on the critical path. This is the implementation-level companion to 06 (control flow) and 11 (edge cases).

## `apps/router-rust/src/main.rs`

### `validate_request(req: &RouteRequest) -> Result<(), AppError>`
**Lines**: 253-271
**Purpose**: input validation gate before any DB access.
**Required logic**:
- Reject empty/whitespace `prompt` → `AppError::InvalidRequest("prompt is required")`.
- Reject `duration_seconds <= 0` or `> 30` → `AppError::InvalidRequest("duration_seconds must be in (0, 30]")`.
- Reject empty `input_type` → `AppError::InvalidRequest("input_type is required")`.
- All other fields are validated downstream (filters, scoring); this is the cheap rejection.
**Edge cases**: prompt with only whitespace must reject; whitespace-only is not "non-empty" semantically.

### `apply_hard_filters(models: &[ModelRecord], req: &RouteRequest, reliability_floor: f64) -> Vec<ModelRecord>`
**Lines**: 338-358
**Purpose**: drop ineligible models before scoring. Reduces N for `score_models`.
**Required logic** (all AND-composed):
1. `model.input_types.iter().any(|x| x == &req.input_type)` — model accepts request's input type.
2. `model.aspect_ratios.iter().any(|x| x == &req.aspect_ratio)` — model supports requested aspect ratio.
3. `req.duration_seconds <= model.max_duration_seconds`.
4. `model.reliability_score >= reliability_floor`.
5. If `req.budget_limit_cents.is_some()`, then `estimate_cost_cents(model.avg_cost_cents, req.duration_seconds) <= budget`.
**Edge cases**: budget=None must skip filter 5; reliability boundary at exactly the floor passes (`>=`); duration boundary at exactly `max_duration_seconds` passes (`<=`).

### `score_models(models: &[ModelRecord], req: &RouteRequest, weights: Weights) -> Vec<ScoredModel>`
**Lines**: 360-419
**Purpose**: compute weighted score per model and sort descending.
**Required logic**:
1. Compute `estimated_costs[i] = estimate_cost_cents(model.avg_cost_cents, req.duration_seconds)` for each model.
2. Compute `min_cost`, `max_cost`, `min_latency`, `max_latency` over the eligible set.
3. For each model, compute:
   - `quality = normalize_quality(model.quality_score)`
   - `cost = normalize_lower_is_better(estimated_cost_cents, min_cost, max_cost)`
   - `latency = normalize_lower_is_better(model.avg_latency_seconds, min_latency, max_latency)`
   - `use_case_match = 1.0 if model.best_for.iter().any(|x| x == &req.intent) else 0.3`
   - `reliability = model.reliability_score` (already in [0,1])
   - `final_score = q*wq + c*wc + l*wl + uc*wuc + r*wr`
4. Sort by `compare_scored_models`.
**Edge cases**: empty input → empty output; single model → cost = latency = 1.0; weights summing to anything (no enforcement here, only at DB CHECK on policies).

### `compare_scored_models(a: &ScoredModel, b: &ScoredModel) -> Ordering`
**Lines**: 421-434
**Purpose**: deterministic total order on scored models.
**Required logic** (chain):
1. `b.final_score.partial_cmp(&a.final_score)` (descending) — `Equal` on NaN should not occur given clamps.
2. `b.model.reliability_score.partial_cmp(&a.model.reliability_score)` (descending).
3. `a.estimated_cost_cents.cmp(&b.estimated_cost_cents)` (ascending).
4. `a.estimated_latency_seconds.cmp(&b.estimated_latency_seconds)` (ascending).
5. `a.model.model_slug.cmp(&b.model.model_slug)` (ascending) — final tiebreak.

### `estimate_cost_cents(avg_cost_cents_for_5s: i32, duration_seconds: i32) -> i32`
**Lines**: 436-439
**Required logic**: `ceil((avg as f64) * (duration as f64 / 5.0)) as i32`. Linear scale anchored at 5s baseline.

### `normalize_quality(value_0_to_10: f64) -> f64`
**Lines**: 441-443
**Required logic**: `(value / 10.0).clamp(0.0, 1.0)`.

### `normalize_lower_is_better(value: f64, min: f64, max: f64) -> f64`
**Lines**: 445-450
**Required logic**: if `(max - min).abs() < f64::EPSILON` return `1.0`; else `((max - value) / (max - min)).clamp(0.0, 1.0)`.
**Edge case**: equal min/max must not divide by zero — early return is critical.

### `route_handler(...) -> Result<Json<RouteResponse>, AppError>`
**Lines**: 188-251
**Required logic**:
1. `validate_request(&req)?`
2. `policy = load_policy(&db, &req.priority)?` — falls back to `'balanced'` if not found.
3. `models = load_active_models(&db)?`
4. `effective_floor = max(state.reliability_floor, policy.reliability_floor)`.
5. `eligible = apply_hard_filters(&models, &req, effective_floor)`.
6. If `eligible.is_empty()` → `AppError::NoRoutableModel`.
7. `weights = Weights::from(&policy)`.
8. `scored = score_models(&eligible, &req, weights)`.
9. Build `selected = scored[0]`, `fallback = scored.get(1)`.
10. Build `RouteResponse` with both, candidates, reason.

### `load_policy(db, priority) -> Result<RoutingPolicyRow, AppError>`
**Lines**: 273-310
**Required logic**:
- SELECT from `routing_policies` WHERE name = $1.
- If not found AND name != "balanced", retry with name = "balanced".
- If still not found, `AppError::Database`.

### `build_reason(...)` — string composition
**Lines**: 452-485
**Required logic**: builds a human-readable string explaining the choice. Format includes selected model slug, its score breakdown, mention of fallback if any, mention of budget if any.

---

## `apps/api-go/cmd/api/main.go`

### `validateCreateGenerationRequest(req createGenerationRequest) error`
**Lines**: 1077-1115
**Required logic**:
- `prompt` non-empty after `strings.TrimSpace`.
- `intent` non-empty.
- `priority` non-empty.
- `aspect_ratio` non-empty.
- `duration_seconds > 0 && <= 30`.
- `budget_limit_cents` if present must be `>= 0`.
- `idempotency_key` if present must have length `> 0` and `<= 128` (after fix in Phase 2.2).
- `project_id` parses as UUID (caller validates).

### `validateFeedbackRequest(req feedbackRequest) error`
**Lines**: 1117-1140
**Required logic**: every score field (overall + provided sub-scores) must be in `[1, 5]`. Required: at least `score_overall`.

### `decodeJSON(r *http.Request, dst any) error`
**Lines**: 1043-1075
**Required logic**:
- Limit body to 1 MiB via `http.MaxBytesReader`.
- `json.NewDecoder` with `DisallowUnknownFields()`.
- Single decode call; subsequent decode must return `io.EOF` (i.e., reject multiple JSON values).

### `findGenerationByIdempotencyKey(ctx, db, userID, key) (*generationRecord, error)`
**Lines**: 552-595
**Required logic**: SELECT generation + LEFT JOIN routing_decisions for `reason`, scoped by `(user_id, idempotency_key)`.
**Edge case**: routing_decisions row may be missing (defensive — shouldn't happen in normal flow).

### `ensureProjectOwnership(ctx, db, projectID, userID) error`
**Lines**: 305-330
**Required logic**: `SELECT 1 FROM projects WHERE id=$1 AND user_id=$2`. Map `pgx.ErrNoRows` → app-level `errProjectNotFound`. Other errors propagate.

### `callRouter(ctx, req createGenerationRequest) (routerResponse, error)`
**Lines**: 518-572
**Required logic**:
- POST `${ROUTER_URL}/route` with snake_case body, `input_type: "text"` hardcoded.
- Map status codes: 200 → success, 400/422 → propagate as-is, others → `errors.New("router returned non-success: ...")` mapped to 502 by caller.
- Validate response UUIDs.

### `insertGeneration(ctx, db, ...) (generationRecord, error)`
**Lines**: 599-687
**Required logic**: open tx, INSERT generations + INSERT generation_status_events (status=queued) + INSERT routing_decisions, commit. On `23505` SQLSTATE: rollback, `findGenerationByIdempotencyKey`, return its result.

### `enqueueGeneration(ctx, redis, payload) error`
**Lines**: 689-728
**Required logic**: `RPUSH generation_jobs <json>` with `marshal(JobPayload{...})`. Return error on RPUSH failure.

### `markGenerationFailed(ctx, db, id, reason) error`
**Lines**: 843-877
**Required logic**: open tx, UPDATE generations SET status='failed', completed_at=now(), error_message=$2 + INSERT generation_status_events. Used only by api-go's enqueue-fail path.

### `getGeneration(ctx, db, id, userID) (*generationRecord, error)`
**Lines**: 879-943
**Required logic**: SELECT generation joined with model_registry (selected/fallback) + LEFT JOIN routing_decisions for reason; status events fetched separately via `getGenerationStatusHistory`.

### `listGenerations(ctx, db, userID, status, limit) ([]generationRecord, error)`
**Lines**: 945-994
**Required logic**: same join as `getGeneration`, optional `WHERE status = $X`, `ORDER BY created_at DESC LIMIT $Y`. Limit clamped 1-100, default 20.

### `isAllowedGenerationStatus(s string) bool`
**Lines**: ~1043
**Required logic**: returns true iff `s ∈ {"queued","running","succeeded","failed"}`. Used as a *filter validator*, not a write-side check.

### `nullableString(s string) any` / `nullableInt(p *int) any`
**Lines**: helper utilities
**Required logic**: empty string → `nil`; non-empty → `s`. Nil pointer → `nil`; pointer → dereferenced value. Used to map Go zero-values to SQL NULL.

---

## `apps/worker-rust/src/main.rs`

### `process_next_job(ctx, db, redis, payload, cfg) -> Result<()>`
**Lines**: 174-252
**Required logic**:
1. Parse JSON `JobPayload` from `payload`.
2. Parse `generation_id` UUID.
3. `fetch_generation(&db, gen_id).await?`.
4. If status in {`succeeded`, `failed`}: log, return Ok (drop).
5. If status == `queued`: `mark_generation_running(&db, gen_id).await?`.
6. Derive `provider = derive_provider(&gen.selected_model)`.
7. `started_at = Utc::now()`.
8. `result = run_mock_provider(&db, gen_id, provider, &payload.prompt, &cfg.mock_output_base_url, started_at).await`.
9. If `Ok(response)`: `mark_generation_succeeded(...).await?`.
10. If `Err(e)`: `handle_generation_failure(&db, &redis, gen_id, retry_count, max_retries, e, original_payload).await?`.

### `derive_provider(slug: &str) -> &str`
**New helper (Phase 1.2)**: `slug.split('_').next().unwrap_or("mock")`.

### `should_force_failure(prompt: &str) -> bool`
**New helper (Phase 1.2)**: `prompt.to_lowercase().contains("fail")`.

### `compute_retry_decision(retry_count: i32, max_retries: i32) -> RetryDecision`
**New helper (Phase 1.2)**:
```rust
let next = retry_count + 1;
if next <= max_retries { RetryDecision::Retry { next } } else { RetryDecision::Terminal { attempts: next } }
```

### `mark_generation_running(db, gen_id) -> Result<()>`
**Lines**: 263-291
**Required logic**: tx { UPDATE generations SET status='running', started_at=now() WHERE id=$1 AND status='queued' (after Phase 2.1 fix); INSERT generation_status_events (status='running', message='Generation started') }.

### `mark_generation_succeeded(db, gen_id, output_url, cost, latency_ms, completed_at) -> Result<()>`
**Lines**: 293-340
**Required logic**: tx { UPDATE generations SET status='succeeded', output_url, actual_cost_cents, latency_ms, completed_at WHERE id=$1 AND status='running' (after Phase 2.1 fix); INSERT generation_status_events (status='succeeded') }.

### `mark_generation_failed(db, gen_id, reason) -> Result<()>`
**Lines**: 342-370
**Required logic**: tx { UPDATE generations SET status='failed', completed_at=now(), error_message WHERE id=$1 AND status IN ('queued', 'running') (after Phase 2.1 fix); INSERT generation_status_events (status='failed', message=reason) }.

### `handle_generation_failure(db, redis, gen_id, retry_count, max_retries, error, original_payload) -> Result<()>`
**Lines**: 372-410
**Required logic**:
- `decision = compute_retry_decision(retry_count, max_retries)`.
- If `Retry { next }`:
  - tx { UPDATE generations SET status='queued', retry_count=$1, error_message=$2 WHERE id=$3 AND status='running'; INSERT event (status='queued', message='Retry scheduled') }.
  - `requeue_job(redis, queue_name, original_payload).await?`.
- If `Terminal`:
  - call `mark_generation_failed(db, gen_id, error_message)`.

### `requeue_job(redis, queue_name, payload) -> Result<()>`
**Lines**: 412-419
**Required logic**: `redis.rpush(queue_name, payload).await`. Note: failure here after the tx commit leaves the row in `queued` state without a queue entry.

### `run_mock_provider(db, gen_id, provider, prompt, base_url, started_at) -> Result<MockResponse>`
**Lines**: 446-526
**Required logic**:
1. INSERT provider_requests (provider, status='running', started_at).
2. `tokio::sleep(Duration::from_millis(1200)).await`.
3. If `should_force_failure(prompt)`:
   - UPDATE provider_requests SET status='failed', error_message, completed_at=now().
   - `bail!("forced failure: prompt contains 'fail' keyword")`.
4. Else:
   - Build `output_url = format!("{base_url}/{gen_id}.mp4")`.
   - UPDATE provider_requests SET status='completed', completed_at=now(), response_payload.
   - Return `Ok(MockResponse { output_url, latency_ms: ... })`.

### `fetch_generation(db, gen_id) -> Result<Option<GenerationRow>>`
**Lines**: 254-261
**Required logic**: SELECT id, status, retry_count, estimated_cost_cents, selected_model FROM generations WHERE id=$1. Return None if no row.

---

## Function-level test priority

| Function | Test priority | Why |
|---|---|---|
| `apply_hard_filters` (each clause isolated) | High | Branch coverage, easy to test |
| `score_models` (single-model edge case) | High | NaN-poisoning risk if normalize fails |
| `compute_retry_decision` | High | Off-by-one is the most likely bug |
| `derive_provider` | High | Two semantics depending on slug shape |
| `should_force_failure` | High | Case-insensitive substring match is subtle |
| `validate_request` | High | All branches |
| `validateCreateGenerationRequest` | High | All branches |
| `decodeJSON` | Medium | Body limit boundary |
| `nullableString`, `nullableInt` | Medium | Trivial helpers but affect SQL NULL handling |
| `compare_scored_models` (all rungs) | Medium | Tie-break determinism |
| `estimate_cost_cents` | Low | Simple arithmetic |
| `normalize_quality`, `normalize_lower_is_better` | Low | Simple math, edge cases covered by `score_models` tests |

This breakdown is the per-function shopping list for the Phase 1 testing work in 08.
