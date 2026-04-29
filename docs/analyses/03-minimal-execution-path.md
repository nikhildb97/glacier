# 03 — Minimal Execution Path

The only tests are 3 unit tests in `apps/router-rust/src/main.rs:491-601`. None of the api-go or worker-rust code is exercised by any test.

## Minimal call graph for passing tests

```
T1: cheapest_priority_prefers_low_cost      ─┐
T3: tie_breaker_prefers_reliability_...     ─┴─► score_models()
                                                  ├─► estimate_cost_cents()  [called 2× per model]
                                                  ├─► normalize_quality()
                                                  ├─► normalize_lower_is_better()  [×2: cost, latency]
                                                  ├─► (inline) model.best_for.iter().any(...)
                                                  └─► sort_by(compare_scored_models)
                                                        └─► f64::partial_cmp / Ord::cmp / String::cmp

T2: hard_filter_drops_unreliable_or_over_budget ──► apply_hard_filters()
                                                      ├─► (inline) input_types.iter().any(...)
                                                      ├─► (inline) aspect_ratios.iter().any(...)
                                                      ├─► (inline) duration_seconds <= max_duration_seconds
                                                      ├─► (inline) reliability_score >= reliability_floor
                                                      └─► estimate_cost_cents()  [only when budget_limit_cents.is_some()]
```

That's it. No async, no axum, no sqlx, no env, no logging, no `main`.

## Entry points

| Test | Entry point | Signature |
|---|---|---|
| T1 | `score_models` | `fn score_models(models: &[ModelRecord], req: &RouteRequest, weights: Weights) -> Vec<ScoredModel>` |
| T2 | `apply_hard_filters` | `fn apply_hard_filters(models: &[ModelRecord], req: &RouteRequest, reliability_floor: f64) -> Vec<ModelRecord>` |
| T3 | `score_models` | (same as T1) |

Tests construct inputs directly via the local `model()` helper (lines 495-518) and inline `RouteRequest { ... }` literals — **no HTTP, no DB, no policy lookup, no `route_handler`**.

## Functions actually executed (with line refs)

### Required for T1 + T3 (`score_models` path)

```rust
// apps/router-rust/src/main.rs:360-419
fn score_models(models: &[ModelRecord], req: &RouteRequest, weights: Weights) -> Vec<ScoredModel> {
    let estimated_costs: Vec<i32> = models
        .iter()
        .map(|m| estimate_cost_cents(m.avg_cost_cents, req.duration_seconds))
        .collect();
    // ... min/max over costs and latencies ...
    let mut scored = models.iter().map(|model| {
        // estimate_cost_cents, normalize_quality, normalize_lower_is_better,
        // best_for.iter().any, weighted sum
    }).collect::<Vec<_>>();
    scored.sort_by(compare_scored_models);
    scored
}
```

```rust
// apps/router-rust/src/main.rs:421-434
fn compare_scored_models(a: &ScoredModel, b: &ScoredModel) -> Ordering {
    b.final_score.partial_cmp(&a.final_score).unwrap_or(Ordering::Equal)
        .then_with(|| b.model.reliability_score.partial_cmp(&a.model.reliability_score).unwrap_or(Ordering::Equal))
        .then_with(|| a.estimated_cost_cents.cmp(&b.estimated_cost_cents))
        .then_with(|| a.estimated_latency_seconds.cmp(&b.estimated_latency_seconds))
        .then_with(|| a.model.model_slug.cmp(&b.model.model_slug))
}
```

```rust
// apps/router-rust/src/main.rs:436-450
fn estimate_cost_cents(avg_cost_cents_for_5s: i32, duration_seconds: i32) -> i32 {
    let scaled = (avg_cost_cents_for_5s as f64) * (duration_seconds as f64 / 5.0);
    scaled.ceil() as i32
}

fn normalize_quality(value_0_to_10: f64) -> f64 {
    (value_0_to_10 / 10.0).clamp(0.0, 1.0)
}

fn normalize_lower_is_better(value: f64, min: f64, max: f64) -> f64 {
    if (max - min).abs() < f64::EPSILON {
        return 1.0;
    }
    ((max - value) / (max - min)).clamp(0.0, 1.0)
}
```

### Required for T2 (`apply_hard_filters` path)

```rust
// apps/router-rust/src/main.rs:338-358
fn apply_hard_filters(models: &[ModelRecord], req: &RouteRequest, reliability_floor: f64) -> Vec<ModelRecord> {
    models.iter()
        .filter(|m| m.input_types.iter().any(|x| x == &req.input_type))
        .filter(|m| m.aspect_ratios.iter().any(|x| x == &req.aspect_ratio))
        .filter(|m| req.duration_seconds <= m.max_duration_seconds)
        .filter(|m| m.reliability_score >= reliability_floor)
        .filter(|m| {
            if let Some(budget) = req.budget_limit_cents {
                estimate_cost_cents(m.avg_cost_cents, req.duration_seconds) <= budget
            } else { true }
        })
        .cloned()
        .collect()
}
```

### Required types (just structural — fields read by the executed code)

| Type | Fields actually read by tests' code path |
|---|---|
| `ModelRecord` | All 13 fields are populated by the `model()` helper. `score_models` only reads `model_slug`, `best_for`, `avg_latency_seconds`, `avg_cost_cents`, `quality_score`, `reliability_score`. `apply_hard_filters` reads `input_types`, `aspect_ratios`, `max_duration_seconds`, `reliability_score`, `avg_cost_cents`. |
| `RouteRequest` | `intent`, `priority` *(not actually read by either function — `priority` is informational)*, `duration_seconds`, `aspect_ratio`, `budget_limit_cents`, `input_type` |
| `Weights` (input) | all 5 fields |
| `ScoreBreakdown` (output) | constructed but only `final_score` and `model_slug` are asserted |
| `ScoredModel` (output) | `model.model_slug`, `final_score`, `estimated_cost_cents`, `estimated_latency_seconds` |

## Where required logic must exist

If you were re-implementing just enough to pass these 3 tests, here's the minimum-surface contract per executed function:

### `apply_hard_filters(models, req, reliability_floor)`
- Must filter by AND of: `input_types` membership, `aspect_ratios` membership, `duration <= max_duration_seconds`, `reliability >= reliability_floor`, and **if** `budget_limit_cents.is_some()` then estimated cost ≤ budget.
- Failure modes:
  - Drops a row that should pass → T2 fails (`out.len()` mismatch).
  - Keeps a row below reliability floor or over budget → T2 fails.
  - Treats `budget = None` as zero → T1 would fail (T1 has no budget; if you treated `None` as 0, `b` cost 40 would fail and panic at `[0]`).

### `estimate_cost_cents(avg, duration)`
- Must produce a value `≤ avg` for `duration < 5` and `≥ avg` for `duration > 5`. T2 calls it at `duration = 5` so it must return ≈ `avg`. The `ceil` matters only for non-integer durations relative to 5; **tests never exercise that**.
- Failure mode: returning the wrong cost makes T2's budget filter let `b` (cost 200) through.

### `normalize_quality(q)`
- Returns `q/10` clamped to [0,1]. Used in T1's score for both models (`9.0 → 0.9`, `7.0 → 0.7`); used in T3 with both at `0.8`.
- Failure mode: returning unclamped value would still let T1/T3 pass given inputs ≤ 10. So strictly speaking the clamp is **not test-required** — only the divide-by-10 is.

### `normalize_lower_is_better(value, min, max)`
- Returns `(max - value) / (max - min)` clamped, with `1.0` when `max ≈ min`.
- T1: `costs = [100, 40]` → `b` gets `1.0`, `a` gets `0.0`.
- T3: `costs = [50, 50]` → both get `1.0` (the `max ≈ min` branch must be hit, otherwise division by zero would NaN-poison the score and the sort tie-break wouldn't be reachable).
- Failure mode: missing the `max ≈ min` early return → T3 panics or produces NaN scores → tie-break path never executes → wrong winner or non-deterministic sort.

### `score_models(models, req, weights)` body
- Must build `final_score = q*wq + c*wc + l*wl + uc*wuc + r*wr` where `uc = 1.0 if intent ∈ best_for else 0.3`. T1 needs `uc = 1.0` for both (both have `product_ad`); T3 same. The `0.3` branch is **not test-required**.
- Must sort the result vec descending by score and call `compare_scored_models` for tie-break.

### `compare_scored_models(a, b)`
- Tie-break order required: **score desc → reliability desc → cost asc → latency asc → slug asc**.
- T3 only asserts the **reliability** rung (cost/latency/slug all equal between the two inputs). The other rungs are present in code but not test-isolated.
- Failure mode: swap reliability for any other key → T3 fails (`scored[0].model.model_slug == "b"` becomes "a").

## What can be ignored safely

Anything in `apps/router-rust/src/main.rs` outside the functions above is **not exercised by any test**. Specifically, you can delete or replace the following without breaking the test suite:

### HTTP / app boot (irrelevant to tests)
- `main()` (lines 141-182) — env loading, tracing, sqlx pool, axum server.
- `AppState` struct (line 14) — only used by `route_handler`.
- `health()` handler (line 184).
- `route_handler()` (line 188-251) — entire HTTP layer.
- `HealthResponse` (line 109).

### Validation / DB / response building (not called by tests)
- `validate_request()` (line 253-271).
- `load_policy()` (line 273-310) — both the primary query and the `'balanced'` fallback.
- `load_active_models()` (line 312-336).
- `build_reason()` (line 452-485) — string composition only used by `route_handler`.
- `round3()` (line 487) — only used in `route_handler`'s response serialization.

### Error types
- `AppError` enum (line 114-122) and its `IntoResponse` impl (line 124-139) — tests don't touch errors.

### Response serialization types
- `RouteResponse`, `CandidateScore` (lines 31-53) — output shape only used by `route_handler`.

### DB row types
- `RoutingPolicyRow` (line 90-98) — only used by `load_policy`.

### Dependencies you could theoretically drop (if isolating just these tests)
- `axum`, `tokio`, `sqlx`, `tracing`, `tracing-subscriber`, `dotenvy`, `thiserror`, `chrono`, `anyhow`, `serde_json`.
- The tests only need: `serde::{Deserialize, Serialize}` (for `RouteRequest`/`Weights` derives that are technically used), `uuid::Uuid` (for the `model()` helper), and `std::cmp::Ordering`. Even `serde` derives aren't strictly required since tests construct values directly.

### Branches inside executed functions that tests never hit
- `apply_hard_filters`: `input_types` mismatch, `aspect_ratios` mismatch, `duration > max_duration_seconds`, `budget_limit_cents = None` short-circuit (T2 has budget set; T1 doesn't call this function at all).
- `score_models`: the `0.3` branch of `use_case_match`.
- `normalize_lower_is_better`: the general (non-equal min/max) branch is hit in T1; the `max ≈ min` branch is hit in T3. Both are required.
- `normalize_quality`: the `clamp` is never triggered (test inputs all ≤ 10).
- `compare_scored_models`: rungs 3, 4, 5 (cost/latency/slug tie-breaks) are reached by zero tests in isolation.

### Tests don't observe
- Whether `routing_decisions` rows are written, whether events are emitted, whether the worker mock latency is correct, whether the API rejects invalid JSON, whether retries fire — **none of this is in the minimal execution path**, even though it's the bulk of the codebase.

## Bottom line

To make all 3 existing tests pass, you need ~80 lines of pure functions: `apply_hard_filters`, `score_models`, `compare_scored_models`, `estimate_cost_cents`, `normalize_quality`, `normalize_lower_is_better`, plus the `ModelRecord` / `RouteRequest` / `Weights` / `ScoreBreakdown` / `ScoredModel` structs (definitions only — no traits required). The other ~520 lines of `router-rust/src/main.rs` and **all** of `api-go` and `worker-rust` are dead from the test suite's perspective.
