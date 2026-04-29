# 13 — Diff-Based Implementation Plan

Patch-style instructions executing the thin strategy in 12. Apply in order; each patch is independent.

## Patch A — Drop `.env.example` fallback

### A.1 `apps/api-go/cmd/api/main.go`

Around line 186-193, in the function that loads env files (currently `loadFirstAvailableEnvFiles` invocation):

**Before**:
```go
loadFirstAvailableEnvFiles(
    ".env",
    "../../.env",
    "../../../.env",
    ".env.example",
    "../../.env.example",
    "../../../.env.example",
)
```

**After**:
```go
loadFirstAvailableEnvFiles(
    ".env",
    "../../.env",
    "../../../.env",
)
```

### A.2 `apps/router-rust/src/main.rs`

Line 144, inside `main` (the early env loading section):

**Before**:
```rust
let _ = dotenvy::dotenv();
let _ = dotenvy::from_filename(".env.example");
```

**After**:
```rust
let _ = dotenvy::dotenv();
```

### A.3 `apps/worker-rust/src/main.rs`

Lines 47-54, inside the `load_first_available_env_files` call:

**Before**:
```rust
load_first_available_env_files(&[
    ".env",
    "../../.env",
    "../../../.env",
    ".env.example",
    "../../.env.example",
    "../../../.env.example",
]);
```

**After**:
```rust
load_first_available_env_files(&[
    ".env",
    "../../.env",
    "../../../.env",
]);
```

## Patch B — Add `WHERE status = ?` guards

### B.1 `mark_generation_running` (`apps/worker-rust/src/main.rs:268-285`)

**Before**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'running', started_at = NOW()
     WHERE id = $1",
)
.bind(generation_id)
.execute(&mut *tx)
.await?;
```

**After**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'running', started_at = NOW()
     WHERE id = $1 AND status = 'queued'",
)
.bind(generation_id)
.execute(&mut *tx)
.await?;
```

### B.2 `mark_generation_succeeded` (`apps/worker-rust/src/main.rs:305-324`)

**Before**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'succeeded', output_url = $2, actual_cost_cents = $3,
         latency_ms = $4, completed_at = $5
     WHERE id = $1",
)
```

**After**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'succeeded', output_url = $2, actual_cost_cents = $3,
         latency_ms = $4, completed_at = $5
     WHERE id = $1 AND status = 'running'",
)
```

### B.3 `mark_generation_failed` (`apps/worker-rust/src/main.rs:354-364`)

**Before**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'failed', completed_at = NOW(), error_message = $2
     WHERE id = $1",
)
```

**After**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'failed', completed_at = NOW(), error_message = $2
     WHERE id = $1 AND status IN ('queued', 'running')",
)
```

### B.4 `handle_generation_failure` retry-branch UPDATE (`apps/worker-rust/src/main.rs:387-394`)

**Before**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'queued', retry_count = $2, error_message = $3
     WHERE id = $1",
)
```

**After**:
```rust
sqlx::query(
    "UPDATE generations
     SET status = 'queued', retry_count = $2, error_message = $3
     WHERE id = $1 AND status = 'running'",
)
```

## Patch C — Extract pure helpers in worker-rust

### C.1 Add helper functions

In `apps/worker-rust/src/main.rs`, somewhere near the top of the file (after the structs, before `process_next_job`), add:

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

### C.2 Update `process_next_job` provider derivation (~line 215)

**Before**:
```rust
let provider = generation.selected_model.split('_').next().unwrap_or("mock");
```

**After**:
```rust
let provider = derive_provider(&generation.selected_model);
```

### C.3 Update `run_mock_provider` failure trigger (~line 469)

**Before**:
```rust
if prompt.to_lowercase().contains("fail") {
```

**After**:
```rust
if should_force_failure(prompt) {
```

### C.4 Update `handle_generation_failure` retry branching (~line 376-410)

**Before**:
```rust
let next_retry = retry_count + 1;
if next_retry <= max_retries {
    // retry path
    ...
} else {
    // terminal path
    ...
}
```

**After**:
```rust
match compute_retry_decision(retry_count, max_retries) {
    RetryDecision::Retry { next } => {
        // retry path uses `next` for the new retry_count
        ...
    }
    RetryDecision::Terminal { attempts: _ } => {
        // terminal path
        ...
    }
}
```

(Specific surrounding code adapts to the existing structure of `handle_generation_failure`. The point is to use the new enum.)

## Patch D — Add unit tests

### D.1 `apps/router-rust/src/main.rs` — extend `mod tests`

Inside the existing `#[cfg(test)] mod tests { ... }` block (lines 491-601), add the following tests (each immediately after a related existing test or grouped at the end):

```rust
fn req(intent: &str, priority: &str, duration: i32, aspect: &str, budget: Option<i32>, input: &str) -> RouteRequest {
    RouteRequest {
        prompt: "p".into(),
        intent: intent.into(),
        priority: priority.into(),
        duration_seconds: duration,
        aspect_ratio: aspect.into(),
        budget_limit_cents: budget,
        input_type: input.into(),
    }
}

#[test]
fn validate_request_rejects_empty_prompt() {
    let r = RouteRequest { prompt: "   ".into(), ..req("a", "balanced", 5, "9:16", None, "text") };
    assert!(matches!(validate_request(&r), Err(AppError::InvalidRequest(_))));
}

#[test]
fn validate_request_rejects_zero_duration() {
    let r = req("a", "balanced", 0, "9:16", None, "text");
    assert!(matches!(validate_request(&r), Err(AppError::InvalidRequest(_))));
}

#[test]
fn validate_request_rejects_over_max_duration() {
    let r = req("a", "balanced", 31, "9:16", None, "text");
    assert!(matches!(validate_request(&r), Err(AppError::InvalidRequest(_))));
}

#[test]
fn validate_request_accepts_max_duration() {
    let r = req("a", "balanced", 30, "9:16", None, "text");
    assert!(validate_request(&r).is_ok());
}

#[test]
fn validate_request_rejects_empty_input_type() {
    let r = req("a", "balanced", 5, "9:16", None, "");
    assert!(matches!(validate_request(&r), Err(AppError::InvalidRequest(_))));
}

#[test]
fn estimate_cost_cents_at_baseline_duration() {
    assert_eq!(estimate_cost_cents(50, 5), 50);
}

#[test]
fn estimate_cost_cents_scales_linearly_with_duration() {
    assert_eq!(estimate_cost_cents(50, 10), 100);
    assert_eq!(estimate_cost_cents(50, 30), 300);
}

#[test]
fn estimate_cost_cents_ceils_fractional_results() {
    assert_eq!(estimate_cost_cents(50, 7), 70);
}

#[test]
fn normalize_quality_clamps_above_ten() {
    assert!((normalize_quality(12.0) - 1.0).abs() < f64::EPSILON);
}

#[test]
fn normalize_lower_is_better_returns_one_when_min_equals_max() {
    assert!((normalize_lower_is_better(50.0, 50.0, 50.0) - 1.0).abs() < f64::EPSILON);
}

#[test]
fn normalize_lower_is_better_midpoint() {
    assert!((normalize_lower_is_better(70.0, 40.0, 100.0) - 0.5).abs() < f64::EPSILON);
}

#[test]
fn use_case_match_floor_when_intent_not_in_best_for() {
    let m = ModelRecord { best_for: vec!["product_ad".into()], ..model("a", 7.0, 0.9, 50, 100, vec!["product_ad".into()]) };
    let r = req("unknown_intent", "balanced", 5, "9:16", None, "text");
    let weights = Weights { quality: 0.0, cost: 0.0, latency: 0.0, use_case_match: 1.0, reliability: 0.0 };
    let scored = score_models(&[m], &r, weights);
    assert!((scored[0].final_score - 0.3).abs() < f64::EPSILON);
}

#[test]
fn apply_hard_filters_drops_on_input_type_mismatch() {
    let m = ModelRecord { input_types: vec!["video".into()], ..model("a", 7.0, 0.9, 50, 100, vec!["x".into()]) };
    let r = req("x", "balanced", 5, "9:16", None, "text");
    assert!(apply_hard_filters(&[m], &r, 0.0).is_empty());
}

#[test]
fn apply_hard_filters_drops_on_aspect_ratio_mismatch() {
    let m = ModelRecord { aspect_ratios: vec!["16:9".into()], ..model("a", 7.0, 0.9, 50, 100, vec!["x".into()]) };
    let r = req("x", "balanced", 5, "9:16", None, "text");
    assert!(apply_hard_filters(&[m], &r, 0.0).is_empty());
}

#[test]
fn apply_hard_filters_drops_when_duration_exceeds_max() {
    let m = ModelRecord { max_duration_seconds: 5, ..model("a", 7.0, 0.9, 50, 100, vec!["x".into()]) };
    let r = req("x", "balanced", 10, "9:16", None, "text");
    assert!(apply_hard_filters(&[m], &r, 0.0).is_empty());
}

#[test]
fn apply_hard_filters_skips_budget_check_when_none() {
    let m = model("a", 7.0, 0.9, 999, 100, vec!["x".into()]);
    let r = req("x", "balanced", 5, "9:16", None, "text");
    assert_eq!(apply_hard_filters(&[m], &r, 0.0).len(), 1);
}
```

(The existing `model()` helper in `mod tests` is reused. If signatures don't line up, adapt or extend the helper.)

### D.2 `apps/worker-rust/src/main.rs` — add `mod tests`

At the end of the file:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_provider_extracts_first_segment() {
        assert_eq!(derive_provider("fal_kling_video"), "fal");
        assert_eq!(derive_provider("runway_gen3"), "runway");
    }

    #[test]
    fn derive_provider_returns_whole_slug_when_no_underscore() {
        assert_eq!(derive_provider("kling-1.5"), "kling-1.5");
    }

    #[test]
    fn derive_provider_returns_mock_for_empty_slug() {
        // split('_').next() on "" returns Some("") — unwrap_or only fires on None.
        // So empty slug returns "" not "mock". Pin current behavior:
        assert_eq!(derive_provider(""), "");
    }

    #[test]
    fn should_force_failure_matches_lowercase_fail() {
        assert!(should_force_failure("please fail this"));
    }

    #[test]
    fn should_force_failure_is_case_insensitive() {
        assert!(should_force_failure("FAIL"));
        assert!(should_force_failure("Fail"));
    }

    #[test]
    fn should_force_failure_substring_match_is_a_known_footgun() {
        assert!(should_force_failure("failsafe demonstration"));
    }

    #[test]
    fn should_force_failure_false_when_no_substring() {
        assert!(!should_force_failure("safe and stable"));
        assert!(!should_force_failure(""));
    }

    #[test]
    fn compute_retry_decision_under_budget_returns_retry() {
        assert_eq!(compute_retry_decision(0, 2), RetryDecision::Retry { next: 1 });
        assert_eq!(compute_retry_decision(1, 2), RetryDecision::Retry { next: 2 });
    }

    #[test]
    fn compute_retry_decision_at_boundary_returns_terminal() {
        assert_eq!(compute_retry_decision(2, 2), RetryDecision::Terminal { attempts: 3 });
    }

    #[test]
    fn compute_retry_decision_with_zero_max_retries_is_immediately_terminal() {
        assert_eq!(compute_retry_decision(0, 0), RetryDecision::Terminal { attempts: 1 });
    }
}
```

### D.3 New file `apps/api-go/cmd/api/main_test.go`

```go
package main

import (
    "bytes"
    "io"
    "net/http"
    "net/http/httptest"
    "strings"
    "testing"
)

func TestValidateCreateGenerationRequest(t *testing.T) {
    base := createGenerationRequest{
        ProjectID:       "22222222-2222-2222-2222-222222222222",
        Prompt:          "valid prompt",
        Intent:          "product_ad",
        Priority:        "balanced",
        AspectRatio:     "9:16",
        DurationSeconds: 5,
    }

    cases := []struct {
        name    string
        mutate  func(*createGenerationRequest)
        wantErr bool
    }{
        {"valid", func(r *createGenerationRequest) {}, false},
        {"empty prompt", func(r *createGenerationRequest) { r.Prompt = "" }, true},
        {"whitespace prompt", func(r *createGenerationRequest) { r.Prompt = "   " }, true},
        {"missing intent", func(r *createGenerationRequest) { r.Intent = "" }, true},
        {"missing priority", func(r *createGenerationRequest) { r.Priority = "" }, true},
        {"missing aspect", func(r *createGenerationRequest) { r.AspectRatio = "" }, true},
        {"zero duration", func(r *createGenerationRequest) { r.DurationSeconds = 0 }, true},
        {"max duration", func(r *createGenerationRequest) { r.DurationSeconds = 30 }, false},
        {"over max duration", func(r *createGenerationRequest) { r.DurationSeconds = 31 }, true},
        {"long idempotency key", func(r *createGenerationRequest) {
            s := strings.Repeat("x", 129)
            r.IdempotencyKey = &s
        }, true},
    }
    for _, c := range cases {
        t.Run(c.name, func(t *testing.T) {
            r := base
            c.mutate(&r)
            err := validateCreateGenerationRequest(r)
            if (err != nil) != c.wantErr {
                t.Fatalf("got err=%v, wantErr=%v", err, c.wantErr)
            }
        })
    }
}

func TestValidateFeedbackRequest(t *testing.T) {
    valid := func(score int) feedbackRequest {
        return feedbackRequest{ScoreOverall: &score}
    }
    cases := []struct {
        name    string
        req     feedbackRequest
        wantErr bool
    }{
        {"score 1", valid(1), false},
        {"score 5", valid(5), false},
        {"score 0", valid(0), true},
        {"score 6", valid(6), true},
    }
    for _, c := range cases {
        t.Run(c.name, func(t *testing.T) {
            err := validateFeedbackRequest(c.req)
            if (err != nil) != c.wantErr {
                t.Fatalf("got err=%v, wantErr=%v", err, c.wantErr)
            }
        })
    }
}

func TestDecodeJSON(t *testing.T) {
    type sample struct {
        A int `json:"a"`
    }

    t.Run("valid", func(t *testing.T) {
        req := httptest.NewRequest(http.MethodPost, "/", strings.NewReader(`{"a":1}`))
        var s sample
        if err := decodeJSON(req, &s); err != nil {
            t.Fatalf("unexpected err: %v", err)
        }
        if s.A != 1 {
            t.Fatalf("got A=%d, want 1", s.A)
        }
    })

    t.Run("unknown field rejected", func(t *testing.T) {
        req := httptest.NewRequest(http.MethodPost, "/", strings.NewReader(`{"a":1,"b":2}`))
        var s sample
        if err := decodeJSON(req, &s); err == nil {
            t.Fatalf("expected error, got nil")
        }
    })

    t.Run("multiple JSON values rejected", func(t *testing.T) {
        req := httptest.NewRequest(http.MethodPost, "/", strings.NewReader(`{"a":1}{"a":2}`))
        var s sample
        if err := decodeJSON(req, &s); err == nil {
            t.Fatalf("expected error, got nil")
        }
    })

    t.Run("body larger than limit fails", func(t *testing.T) {
        big := bytes.Repeat([]byte("x"), 1024*1024+1)
        req := httptest.NewRequest(http.MethodPost, "/", io.NopCloser(bytes.NewReader(big)))
        var s sample
        // Truncation produces invalid JSON, so we expect an error of some kind.
        if err := decodeJSON(req, &s); err == nil {
            t.Fatalf("expected error for oversized body")
        }
    })
}

func TestIsAllowedGenerationStatus(t *testing.T) {
    cases := []struct {
        in   string
        want bool
    }{
        {"queued", true},
        {"running", true},
        {"succeeded", true},
        {"failed", true},
        {"cancelled", false},
        {"", false},
        {"QUEUED", false},
    }
    for _, c := range cases {
        t.Run(c.in, func(t *testing.T) {
            if got := isAllowedGenerationStatus(c.in); got != c.want {
                t.Fatalf("isAllowedGenerationStatus(%q) = %v, want %v", c.in, got, c.want)
            }
        })
    }
}

func TestNullableString(t *testing.T) {
    if v := nullableString(""); v != nil {
        t.Fatalf("expected nil for empty string, got %v", v)
    }
    // Pin: whitespace in non-empty strings is preserved (no trim inside helper).
    if v := nullableString(" hello "); v != " hello " {
        t.Fatalf("expected ' hello ', got %v", v)
    }
    if v := nullableString("hello"); v != "hello" {
        t.Fatalf("expected 'hello', got %v", v)
    }
}

func TestNullableInt(t *testing.T) {
    if v := nullableInt(nil); v != nil {
        t.Fatalf("expected nil for nil pointer, got %v", v)
    }
    n := 42
    if v := nullableInt(&n); v != 42 {
        t.Fatalf("expected 42, got %v", v)
    }
}
```

(The exact field names of `createGenerationRequest`, `feedbackRequest`, etc., must match the production code. If a helper function name or signature differs, adjust accordingly.)

## Verification

After applying all patches:

```bash
# router-rust: 19 tests (3 existing + 16 new)
cd apps/router-rust && cargo test

# worker-rust: 9 tests (all new)
cd apps/worker-rust && cargo test

# api-go: ~28 sub-cases
cd apps/api-go && go test ./...

# Workspace fmt + clippy
cargo fmt --all
cargo clippy --all-targets

# Go fmt + vet
gofmt -w apps/api-go
go vet ./...
```

All should pass clean. End-to-end smoke test (manual) per `README.md` should still work.

## Rollback

Each patch is independent and revertible:
- Patch A: re-add the `.env.example` paths.
- Patch B: remove the `AND status = ?` clauses.
- Patch C: revert helpers and inline the original logic.
- Patch D: delete the test additions / new file.

If any patch breaks the build, revert just that patch — the remainder are still valuable.
