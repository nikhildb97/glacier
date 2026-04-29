# 02 — Test-Driven Reverse Engineering

## Test inventory

The repo contains **exactly 3 unit tests, all in one file**:

`apps/router-rust/src/main.rs:491-601` — `mod tests`:

| # | Test name | Function under test | Lines |
|---|---|---|---|
| T1 | `cheapest_priority_prefers_low_cost` | `score_models` | 520-547 |
| T2 | `hard_filter_drops_unreliable_or_over_budget` | `apply_hard_filters` | 549-570 |
| T3 | `tie_breaker_prefers_reliability_then_cost_then_latency_then_slug` | `score_models` (sort tie-break path) | 572-600 |

No tests in `apps/api-go`, `apps/worker-rust`, `db/`, or `docs/`. No fixtures, snapshots, integration tests, or CI configs. Treat the rest of the system as **completely unverified by tests**.

## Checklist of requirements derived purely from tests

Strictly what the 3 tests **assert**, nothing inferred:

### From the shared `model()` helper (T1-T3)
- `ModelRecord` is constructible with: `id, provider, model_slug, input_types, output_type, best_for, aspect_ratios, max_duration_seconds, avg_latency_seconds, avg_cost_cents, quality_score, reliability_score, is_active`. (Schema contract from tests' POV.)
- `input_types` and `aspect_ratios` are `Vec<String>`; `best_for` is `Vec<String>`.
- A model with `input_types = ["text"]`, `aspect_ratios = ["9:16"]`, `max_duration_seconds = 10`, `is_active = true` is a valid input to both `score_models` and `apply_hard_filters`.

### From T1 — `cheapest_priority_prefers_low_cost`
- `score_models(models, req, weights) -> Vec<ScoredModel>` returns an **ordered** vec; index `[0]` is the winner.
- With `cost weight = 0.60` (dominant), among two models that both match `intent = "product_ad"` and have the same aspect ratio / duration eligibility, the **cheaper** model wins — even when the cheaper model has lower `quality_score` (7.0 vs 9.0) and lower `reliability_score` (0.90 vs 0.95) and **higher** latency (150 vs 90).
- Result vec must contain at least one element when input has eligible models (no panic on `[0]`).
- `ScoredModel.model.model_slug` is exposed and matches the input slug.
- Weights object accepts `quality + cost + latency + use_case_match + reliability` summing to 1.0 (0.10 + 0.60 + 0.15 + 0.10 + 0.05).

### From T2 — `hard_filter_drops_unreliable_or_over_budget`
- `apply_hard_filters(models, req, reliability_floor: f64) -> Vec<ModelRecord>` is the **filter** step (separate from scoring).
- With `reliability_floor = 0.75` and `budget_limit_cents = Some(80)`, a model with `reliability = 0.70` is dropped (below floor).
- A model with `avg_cost_cents = 200` for `duration_seconds = 5` is dropped (over budget — implies the budget check happens at the model's natural-duration cost, since 200 > 80).
- A model with `reliability = 0.90` AND `avg_cost_cents = 50` (≤ 80) survives — exactly **one** model survives in this scenario.
- The surviving record's `model_slug` is preserved (`"c"`).
- The reliability floor is **inclusive at the boundary on the failing side**: `0.70 < 0.75` is dropped (boundary direction confirmed; equality not tested).

### From T3 — `tie_breaker_prefers_reliability_then_cost_then_latency_then_slug`
- When two models have **identical scoring inputs except `reliability_score` (0.90 vs 0.95)** and the `reliability` weight is `0.0`, the model with **higher reliability still wins**. → reliability is a tie-breaker independent of its weight.
- `score_models` accepts `Weights` with some fields set to `0.0` without panicking or dividing by zero.
- The function does **not** crash when `reliability` weight is 0 even though reliability is used as a sort key.
- Slug is the final tie-breaker by name (asserted by the test name; not isolated by a separate assertion since reliability already differs in the inputs).

## Hidden edge cases / failure conditions

What the tests **expose without explicitly asserting** (look-don't-touch behaviors that any change must preserve):

- **Zero weights are legal input** (T3 sets `cost = latency = reliability = 0.0`). Don't add a `> 0` validation on weights.
- **`Vec` indexing `[0]` is used directly** — `score_models` must never return empty when called with non-empty models that pass scoring (T1 + T3 both index `scored[0]`). Empty-input behavior is **not tested**.
- **Tests pass `models` containing only items already eligible** — they never feed `score_models` an item that should later be dropped. So `score_models` is **not proven to filter**; that's `apply_hard_filters`' job.
- **The budget check inside `apply_hard_filters` uses cost computed from `avg_cost_cents` and `duration_seconds`**. T2 uses `duration_seconds = 5` and `avg_cost_cents = 200`, expecting drop at budget 80 — consistent with the implementation's `ceil(avg_cost_cents * duration_seconds / 5.0)` formula at duration 5. **The cost-scaling-with-duration behavior is not tested at any duration ≠ 5.**
- **`reliability_floor` is a parameter, not read from env or policy** in T2 (passed as literal `0.75`). Tests don't prove the `max(env_floor, policy_floor)` combination from `route_handler`.
- **`use_case_match`** in T1: both models have `intent = "product_ad"` in `best_for`, so the 1.0/0.3 fork is **not exercised**. T3 same.
- **Aspect ratio / duration / input_type filters in `apply_hard_filters` are not isolated** — T2 only asserts the reliability + budget filters. The other 3 filters exist in code but have no test coverage.
- **Sorting stability for *full* tie** (everything equal incl. reliability) → falls through to cost / latency / slug. T3 only proves the **reliability** rung; the cost / latency / slug rungs are named in the test but not independently asserted.
- **No test exercises the failure path** `AppError::NoRoutableModel` — empty filter result behavior is unverified.

## Mapping: test → code path → required logic

### T1 — `cheapest_priority_prefers_low_cost`
- **Setup**: 2 models, `req.duration_seconds = 5`, `budget = None`, `priority = "cheapest"` (informational only — `score_models` is called directly, bypassing policy lookup).
- **Code path exercised**:
  - `score_models` (`apps/router-rust/src/main.rs:360-419`) — full body
  - `estimate_cost_cents` (line 436) — for both models at `duration_seconds = 5`
  - `normalize_lower_is_better` (line 445) — for cost and latency axes
  - `normalize_quality` (line 441)
  - `compare_scored_models` (line 421) — sort
- **Required logic proven**:
  - Cost is normalized lower-is-better against the eligible set's min/max (`100` vs `40` → `b` gets cost score `1.0`, `a` gets `0.0`).
  - Final score = weighted sum across all 5 axes; with cost dominant (`0.60`) the cheaper model wins despite losing on quality, latency, reliability.
  - Returned vec is sorted descending by `final_score`.

### T2 — `hard_filter_drops_unreliable_or_over_budget`
- **Setup**: 3 models (`a` reliability 0.70, `b` cost 200, `c` reliability 0.90 + cost 50), `req.duration_seconds = 5`, `aspect_ratio = "9:16"`, `input_type = "text"`, `budget_limit_cents = Some(80)`, `reliability_floor = 0.75`.
- **Code path exercised**:
  - `apply_hard_filters` (line 338-358) — all 5 filter clauses (input_type, aspect_ratio, duration, reliability, budget), but only **reliability** and **budget** discriminate; the other 3 pass for all inputs.
  - `estimate_cost_cents` (line 436) — invoked inside the budget filter.
- **Required logic proven**:
  - Reliability floor strictly excludes models below threshold.
  - Budget filter uses estimated cost (= `avg_cost_cents` at `duration = 5`) and excludes if over budget.
  - Both filters compose (AND semantics) — not OR.

### T3 — `tie_breaker_prefers_reliability_then_cost_then_latency_then_slug`
- **Setup**: 2 models with **identical** cost (50), latency (100), quality (8.0), `best_for` (`["product_ad"]`); only `reliability_score` differs (`0.90` vs `0.95`). Weights set so cost/latency/reliability all contribute 0 to the score; quality and use_case_match are equal for both → tied `final_score`.
- **Code path exercised**:
  - `score_models` end-to-end
  - `compare_scored_models` (line 421) — specifically the tie-break chain `reliability desc → cost asc → latency asc → slug asc`
- **Required logic proven**:
  - When `final_score` is equal, sort uses `reliability_score` (descending) **before** considering anything else.
  - Reliability participates in ordering even with weight 0 in the score.

## Gaps not covered by tests

These behaviors are present in code but **completely unverified**:

### Routing logic (router-rust)
- `validate_request` — empty prompt, `duration_seconds <= 0`, `> 30`, empty `input_type`.
- `route_handler` end-to-end (HTTP layer, error mapping `AppError` → status codes).
- `load_policy` fallback to `'balanced'` when priority is unknown.
- `effective_reliability_floor = max(env_floor, policy_floor)` combination.
- `apply_hard_filters` clauses for `input_type` mismatch, `aspect_ratio` mismatch, `duration > max_duration_seconds`.
- `estimate_cost_cents` at `duration ≠ 5` (e.g., 10s should double the cost; not tested).
- `normalize_lower_is_better` when `min == max` (single eligible model — code returns 1.0).
- Empty-eligible-set → `AppError::NoRoutableModel` (422).
- `build_reason` string composition with/without budget/fallback.
- Tie-break rungs **after** reliability (cost asc, latency asc, slug asc) in isolation.
- Pure-equal-everything case (asserts `compare_scored_models` returns `Ordering::Equal` chain through to slug).

### API service (api-go) — **0 tests**
- `validateCreateGenerationRequest` — every clause unverified.
- `validateFeedbackRequest` — score range checks unverified.
- `decodeJSON` — body size limit (1 MiB), `DisallowUnknownFields`, multiple-JSON-values rejection.
- Idempotency path — pre-lookup hit, race on `23505`, post-conflict re-fetch.
- `ensureProjectOwnership` — wrong-user / missing-project responses.
- `callRouter` — timeout, non-2xx mapping (400/422 passthrough vs 502), invalid UUID in router response.
- `insertGeneration` transactional behavior — partial failure rollback.
- `enqueueGeneration` failure → `markGenerationFailed` side effect.
- All read endpoints (`getGeneration`, `listGenerations`, `getGenerationStatusSummary`, `submitFeedback`).
- `isAllowedGenerationStatus` filter validation.
- `limit` parameter bounds (1–100).

### Worker (worker-rust) — **0 tests**
- `process_next_job` end-to-end.
- BRPOP empty timeout → no-op.
- Invalid JSON payload → drop (warn, no crash).
- Invalid `generation_id` UUID → drop.
- Missing generation row → drop.
- Terminal-state guard (`succeeded` / `failed` skip).
- `mark_generation_running` transactional UPDATE + INSERT.
- `mark_generation_succeeded` — `output_url` formatting, cost/latency/completed_at write.
- `handle_generation_failure` — retry math (`next_retry <= max_retries` boundary), requeue payload preservation, terminal failure write.
- `requeue_job` — RPUSH semantics.
- `run_mock_provider` — `fail` keyword case-insensitive trigger; provider derivation from slug split.
- Provider extraction: `selected_model.split('_').next()` for slugs without `_` (returns the whole string).
- Health server lifecycle.

### Cross-service contracts
- Idempotency-key collision behavior between concurrent api-go writes.
- Worker → API consistency (does `GET /v1/generations/{id}` reflect what the worker just wrote?).
- Status-event timeline ordering after retries (`queued → running → queued → running → succeeded`).
- Schema CHECK constraints behavior under app violations (e.g., feedback score outside 1-5 — app validates, but DB CHECK is the real backstop and untested via app).

### Operational behaviors
- Graceful shutdown on SIGINT — code has none, no test would catch a regression.
- Connection pool exhaustion (10 max in both services).
- Redis disconnect mid-loop (worker logs and sleeps `poll_interval`, but no recovery assertion).

## Bottom line

The test surface is **~600 lines of mock-data unit tests covering 3 pure functions in 1 service**. Routing's *scoring math* and *one filter combination* are pinned down. Everything else — HTTP layer, DB writes, idempotency, queue behavior, retries, mock provider, all of api-go and worker-rust — is implemented but unproven. Any refactor outside `score_models` / `apply_hard_filters` / `compare_scored_models` cannot lean on existing tests to catch regressions; you'd have to add tests yourself or rely on manual end-to-end curl runs.
