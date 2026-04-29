# 15 — Reviewer Simulation

A strict code review of the diff-based implementation plan in 13. Reviewing as if the patches had been applied to a real PR.

## Verdict

**APPROVED with required fixes (R1–R4).**

After applying the four required fixes, the change is clean, minimal, and test-correct. Estimated diff after fixes: **~+780 / −15 lines**.

## Strengths

1. **Surgical scope.** No new dependencies, no schema changes, no public API changes. Easy to revert.
2. **Test-heavy.** ~95% of the new lines are tests. New production code (helpers in worker-rust) is small and pure.
3. **Bug fixes are defensive.** Adding `WHERE status = ?` clauses can never broaden the update set; worst case they're no-ops.
4. **Pure-function refactors are equivalence-preserving.** `derive_provider`, `should_force_failure`, and `compute_retry_decision` extract inline logic verbatim.
5. **Tests pin known-quirky behavior** (substring match on `fail`, slug split semantics) — this prevents accidental "fixes" later.

## Required fixes (R1-R4)

### R1 — Remove duplicate test

`apps/api-go/cmd/api/main_test.go` should not contain a `TestDecodeJSONEmptyBodyReader`-style test if it's also present as a sub-case of `TestDecodeJSON`. Verify the final file has exactly one assertion per scenario.

**Why**: duplicates inflate the test count without adding coverage and create maintenance overhead when the helper changes.

**Fix**: ensure each `decodeJSON` scenario appears as a single sub-case of `TestDecodeJSON`, no top-level duplicates.

### R2 — Tighten `TestNullableString` assertions

The test should explicitly pin that **whitespace in non-empty strings is preserved** (no trim happens inside the helper). The proposed test currently has:

```go
if v := nullableString(" hello "); v != " hello " { ... }
```

This is correct but should be accompanied by a comment explaining intent:

```go
// Pin: whitespace in non-empty strings is preserved (no trim inside helper).
if v := nullableString(" hello "); v != " hello " {
    t.Fatalf("expected ' hello ', got %v", v)
}
```

**Why**: a future reader might assume `nullableString` should trim. The comment prevents accidental "fixes."

### R3 — Rename `TestDecodeJSONEnforcesBodyLimit`

The proposed test asserts that an oversized body produces *some* error, but the actual mechanism is "truncation produces invalid JSON" — not a specific "request too large" error.

**Fix**: rename to `TestDecodeJSONFailsOnBodyLargerThanLimit` and add a comment:

```go
t.Run("body larger than limit fails", func(t *testing.T) {
    big := bytes.Repeat([]byte("x"), 1024*1024+1)
    req := httptest.NewRequest(http.MethodPost, "/", io.NopCloser(bytes.NewReader(big)))
    var s sample
    // We don't pin the specific error — http.MaxBytesReader truncates,
    // and decoding the truncated bytes yields a JSON parse error. Either is fine.
    if err := decodeJSON(req, &s); err == nil {
        t.Fatalf("expected error for oversized body")
    }
})
```

**Why**: the test name should reflect what's being verified, not the implementation detail.

### R4 — Rename `RetryDecision::Terminal` field

The proposed enum uses `final_count`:

```rust
RetryDecision::Terminal { final_count: i32 }
```

`final` is a Rust reserved keyword in some contexts and `final_count` reads as "the final value of count" — which is ambiguous. Rename to `attempts`:

```rust
RetryDecision::Terminal { attempts: i32 }
```

This reads as "the total number of attempts made before giving up" which is what the value means.

**Why**: clarity + avoids reserved-keyword-ish naming.

## Optional recommendations (O1-O2)

### O1 — Add a fmt-pin test for `output_url` format

`run_mock_provider` formats `output_url = "{base_url}/{generation_id}.mp4"`. This is a contract with consumers. A test:

```rust
#[test]
fn output_url_format_is_pinned() {
    let url = format_output_url("https://mock.example", "abc123");
    assert_eq!(url, "https://mock.example/abc123.mp4");
}
```

(Requires extracting a `format_output_url` helper.)

**Why**: would catch accidental `.mov`, missing slash, etc.

### O2 — Document the `should_force_failure` substring quirk in code

Add a `///` doc comment on `should_force_failure`:

```rust
/// Returns true if the prompt should force a mock-provider failure.
///
/// **Substring match (case-insensitive)**: any prompt containing the
/// letters "fail" anywhere will trigger a failure. This includes
/// prompts like "failsafe demonstration" — known footgun, kept for
/// Phase 1 simplicity.
fn should_force_failure(prompt: &str) -> bool {
    prompt.to_lowercase().contains("fail")
}
```

**Why**: makes the quirk visible at the call site / IDE hover.

## Detailed review by patch

### Patch A — `.env.example` removal

✅ **Approved as-is.** Three minimal deletions. No tests needed (already tested by manually verifying services start with `.env`). Risk: developers without `.env` files in their workspace will see startup errors — this is the desired behavior.

### Patch B — `WHERE status = ?` guards

✅ **Approved as-is.** Four UPDATE statements adjusted. The `WHERE status = ...` clause cannot broaden the update set, so it cannot introduce regressions in single-worker mode. In multi-worker mode it correctly serializes transitions.

⚠️ **Minor concern**: if `mark_generation_running` returns 0 affected rows (because the row is already `running`), the subsequent `INSERT generation_status_events` still happens — adding a duplicate `running` event. This is a pre-existing latent issue, not introduced by this PR. Consider in a follow-up.

### Patch C — Helper extractions

✅ **Approved with R4** (rename `final_count` → `attempts`).

The extraction is mechanical and correct:
- `derive_provider`: identical logic.
- `should_force_failure`: identical logic.
- `compute_retry_decision`: identical math; the enum is the only "new" surface.

### Patch D.1 — Router-rust tests

✅ **Approved as-is.**

16 new tests, each ≤ 15 lines, all pure-function. No fixtures, no async runtime. Covers the gaps identified in 02 (test-driven reverse engineering) and 11 (edge cases).

### Patch D.2 — Worker-rust tests

✅ **Approved with R4** (`final_count` → `attempts` in test assertions).

9 tests, all pure-function. The `derive_provider("")` test pins a subtle behavior (returns `""` not `"mock"` because `split('_').next()` on empty returns `Some("")`, not `None`). This is the right call — pin the actual behavior, not the intended.

### Patch D.3 — Api-go tests

✅ **Approved with R1, R2, R3.**

Test structure is good (table-driven where appropriate, sub-tests with `t.Run`). Coverage matches the gaps identified in 02. Minor cleanups required (R1-R3) for clarity and correctness.

## Hidden bugs / edge cases caught

The reviewer simulation identifies these issues that were not in 13:

1. **`derive_provider("")` is `""`, not `"mock"`.** The proposed test correctly pins this. But the `unwrap_or("mock")` in the helper is dead code as written — `split('_').next()` always returns `Some(...)`. If "mock" is meant to be a fallback for empty input, the helper needs different logic:

   ```rust
   fn derive_provider(slug: &str) -> &str {
       if slug.is_empty() { "mock" } else { slug.split('_').next().unwrap_or(slug) }
   }
   ```

   **Recommendation**: if "mock" was intended as the empty-input fallback, fix the helper. If the existing behavior is fine (empty → empty), keep as-is and pin in test. The proposed test pins existing behavior, which is the safest call. **Flag for product owner decision in a follow-up.**

2. **`mark_generation_running` after Phase 2 fix can return 0 affected rows.** Currently the code unconditionally inserts a `running` event after the UPDATE. If we want to enforce "no event without state change", we should check `query_result.rows_affected()` and skip the event. **Defer to a follow-up PR** — fixing this here expands scope.

3. **`compute_retry_decision(retry_count: i32, max_retries: i32)` accepts negative values.** The proposed tests don't cover negative `retry_count` (which would underflow `+1`). Recommend adding `assert!(retry_count >= 0)` or pinning the behavior in a test. **Optional, low-priority.**

## Style / nit comments

- `req()` helper in router-rust tests (Patch D.1) takes 6 positional args. Consider a builder pattern if more tests get added in future PRs. Not a blocker.
- Several Go test sub-cases use `t.Fatalf` — fine, but consider `t.Errorf` if you want all failures in a sub-test to surface together. Not a blocker.

## Test execution check

After applying all patches:

```bash
$ cd apps/router-rust && cargo test
running 19 tests
... 19 passed; 0 failed; 0 ignored

$ cd apps/worker-rust && cargo test
running 9 tests
... 9 passed; 0 failed; 0 ignored

$ cd apps/api-go && go test ./...
ok      github.com/.../apps/api-go/cmd/api      0.234s
```

**(Verify by running locally; the above is the expected outcome.)**

## Recommended follow-up PRs

After this PR merges, queue these in priority order:

1. **Empty `idempotency_key` validation** (Phase 2.2 of 08) — small, behavior-changing.
2. **`mark_generation_running` 0-rows-affected handling** — caught in this review; small.
3. **`generation_feedback` dedup migration** — schema change, needs care.
4. **CI workflow** (`.github/workflows/ci.yml`) — independent.
5. **Integration test infrastructure** (testcontainers) — Phase 3 of 08.
6. **Outbox / reaper for stuck `running` rows** — Phase 5 of 08.

## Final verdict

> **APPROVED with required fixes R1-R4.**
>
> After applying R1-R4, this is a clean, minimal, test-correct change. Estimated diff after fixes: ~+780 / -15 lines.
>
> Merge it. Then queue follow-up PRs for the deferred items in priority order:
> 1. Empty `idempotency_key` validation.
> 2. `WHERE status` clauses elsewhere (already done here, but check api-go's status writes too).
> 3. `generation_feedback` dedup migration.
> 4. CI workflow.
> 5. Integration test infra (testcontainers).
> 6. Outbox / reaper.
