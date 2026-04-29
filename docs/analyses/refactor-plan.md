# Glacier — 20-Step Refactor Plan

A sequenced plan to address every issue surfaced in `docs/analyses/01-15`. Each step is a single PR. Steps are ordered by dependency, risk, and value: foundation first, then surgical fixes, then operational hardening.

## Reading guide

- **Steps 1–6**: foundation — CI, tests, surgical fixes. Zero or near-zero risk.
- **Steps 7–10**: schema & validation — locks down hidden contracts at the DB layer.
- **Steps 11–13**: concurrency & reliability — graceful shutdown, atomic writes, reaper.
- **Steps 14–17**: observability & resilience — tracing, health checks, retries.
- **Steps 18–20**: integration tests, routing transparency, docs.

Every step lists the analyses it addresses, files touched, acceptance criteria, and risks. Estimated total effort: **~6–8 weeks of focused work**, but each step ships independently.

---

## Step 1 — Add CI pipeline

**Goal**: every PR runs `cargo fmt`, `cargo clippy`, `cargo test`, `gofmt`, `go vet`, `go test`. Without this, none of the test additions in later steps have meaning.

**Addresses**: 04 (no automated regression catch), 08 (Phase 5 deferred item).

**Files**:
- `.github/workflows/ci.yml` (new)
- Possibly `.github/dependabot.yml` (new, optional)

**Acceptance**:
- PRs to `main` run a `ci` job that fails on any of: rust fmt diff, clippy warnings (`-D warnings`), failing rust tests, gofmt diff, vet errors, failing go tests.
- Workflow runs in <5 min on the existing 3 unit tests.
- Status check is required before merge (configure in GitHub branch protection — separate from this PR).

**Risk**: low. CI failures may block legitimate merges if linters are too strict; start with `-D warnings` for clippy and downgrade only if needed.

**Effort**: ~2 hrs.

---

## Step 2 — Pure-function test coverage

**Goal**: lock down all existing pure-function behavior across the 3 services. ~80 tests, all <50ms each, no DB or HTTP.

**Addresses**: 02 (gaps not covered by tests), 04 (high-ROI test additions), 08 (Phase 1), 09 (function-level breakdown), 11 (Tier 1 edge cases), 12 (thin strategy), 13 (Patch D).

**Files**:
- `apps/router-rust/src/main.rs` — extend `mod tests` (~+200 lines, 16 new tests).
- `apps/worker-rust/src/main.rs` — new `mod tests` (~+120 lines, 9 new tests).
- `apps/api-go/cmd/api/main_test.go` (new file, ~+280 lines, ~28 sub-cases).

**Acceptance**:
- `cargo test -p router-rust` reports 19 passing tests (3 existing + 16 new).
- `cargo test -p worker-rust` reports 9 passing tests.
- `go test ./...` in api-go covers `validateCreateGenerationRequest`, `validateFeedbackRequest`, `decodeJSON`, `isAllowedGenerationStatus`, `nullableString`, `nullableInt`.
- Existing 3 router tests still pass identically.

**Depends on**: Step 1 (so the new tests are run by CI).

**Risk**: very low — tests only.

**Effort**: ~2–3 hrs.

---

## Step 3 — Extract pure helpers in worker-rust (refactor)

**Goal**: extract three pure functions to make the worker testable without spinning up Redis/Postgres.

**Addresses**: 09 (function-level test priority), 12, 13 (Patch C).

**Files**:
- `apps/worker-rust/src/main.rs`:
  - Add `derive_provider(&str) -> &str`
  - Add `should_force_failure(&str) -> bool`
  - Add `RetryDecision` enum + `compute_retry_decision(i32, i32) -> RetryDecision`
  - Update 3 call sites to use the new helpers.

**Acceptance**:
- Unit tests in Step 2 (D.2) cover all three helpers.
- End-to-end smoke test from `README.md` still works manually.
- `cargo clippy --all-targets` clean.

**Depends on**: Step 2 (the tests for these helpers).

**Risk**: low — refactor is mechanical and equivalence-preserving.

**Effort**: ~1 hr.

---

## Step 4 — Drop `.env.example` fallback

**Goal**: stop loading `.env.example` at startup. Production runs with `.env` only; missing values fail loudly.

**Addresses**: 01 (risky-areas list), 04 (config drift surface), 10 (env contract), 13 (Patch A).

**Files**:
- `apps/api-go/cmd/api/main.go` — remove 3 fallback paths from `loadFirstAvailableEnvFiles`.
- `apps/router-rust/src/main.rs` — remove `dotenvy::from_filename(".env.example")`.
- `apps/worker-rust/src/main.rs` — remove 3 fallback paths from `load_first_available_env_files`.

**Acceptance**:
- Services started without a `.env` file fail with a clear message about the missing required env var.
- `make up` and the README's local-dev flow still work (because they require `cp .env.example .env`).

**Depends on**: none (independent).

**Risk**: low. Devs without a local `.env` file will see startup errors — that's the intended behavior.

**Effort**: ~15 min.

---

## Step 5 — Add `WHERE status = ?` guards to worker UPDATEs

**Goal**: eliminate the multi-worker race where two workers concurrently flip `queued → running` on the same generation.

**Addresses**: 04 (top-1 bug surface), 05 (single-writer invariant violations), 11 (C1 edge cases), 12, 13 (Patch B).

**Files**:
- `apps/worker-rust/src/main.rs`:
  - `mark_generation_running` — add `AND status = 'queued'`.
  - `mark_generation_succeeded` — add `AND status = 'running'`.
  - `mark_generation_failed` — add `AND status IN ('queued', 'running')`.
  - `handle_generation_failure` retry-branch UPDATE — add `AND status = 'running'`.
- Also: check `query_result.rows_affected()` for `mark_generation_running`; if 0, skip the subsequent `INSERT generation_status_events` (no event without state change). This addresses one of the issues raised in 15 (R-O follow-up).

**Acceptance**:
- New unit tests do not regress.
- Manual test: spin up 2 worker processes, push a duplicate payload, verify only one `running` event is recorded.
- Existing happy-path smoke test still passes.

**Depends on**: Step 2 (helper tests give confidence in the retry math).

**Risk**: low. UPDATE WHERE clauses can only narrow the affected set.

**Effort**: ~1 hr (including the rows_affected check and an integration-style smoke test).

---

## Step 6 — Tighten validation

**Goal**: close the validation gaps that turn legitimate inputs into silent footguns.

**Addresses**: 04 (idempotency edge cases), 09 (function-level), 10 (idempotency contract), 11 (B1, B2 edge cases).

**Files**:
- `apps/api-go/cmd/api/main.go`:
  - `validateCreateGenerationRequest` — reject empty `idempotency_key` (when provided), enforce `prompt` length ≤ 8000 chars (or another sensible cap), enforce non-blank `intent`/`priority`/`aspect_ratio` after `TrimSpace`.
  - `validateFeedbackRequest` — require `score_overall` to be present (currently optional in code).
- `apps/api-go/cmd/api/main_test.go` — add 4–6 sub-cases for new validation rules.

**Acceptance**:
- POST with `idempotency_key=""` returns 400.
- POST with prompt of 10 KB returns 400 (or appropriate limit).
- New tests pass.
- Existing tests in Step 2 still pass with adjusted expectations where applicable.

**Depends on**: Step 2 (validation test scaffolding exists).

**Risk**: low–medium. Existing clients sending `idempotency_key=""` would break. Mitigation: deploy alongside a one-line README note + log warnings for one release before hard-failing.

**Effort**: ~1 hr.

---

## Step 7 — DB CHECK constraints (migration 002)

**Goal**: promote app-level invariants to DB-enforced constraints. Schema becomes the second line of defense.

**Addresses**: 05 (state-related risks), 10 (operational invariants), 11 (D2 timeline integrity).

**Files**:
- `db/migrations/002_status_check.sql` (new):
  - `ALTER TABLE generations ADD CONSTRAINT chk_status CHECK (status IN ('queued','running','succeeded','failed'));`
  - `ALTER TABLE generations ADD CONSTRAINT chk_terminal_completed_at CHECK ((status IN ('succeeded','failed')) = (completed_at IS NOT NULL));`
  - `ALTER TABLE provider_requests ADD CONSTRAINT chk_pr_status CHECK (status IN ('running','completed','failed'));`
  - `ALTER TABLE provider_requests ADD CONSTRAINT chk_pr_terminal_completed_at CHECK ((status IN ('completed','failed')) = (completed_at IS NOT NULL));`
  - Same for `generation_status_events.status`.

**Acceptance**:
- Migration applies cleanly to a fresh DB and to an existing DB with seed data.
- Existing services pass smoke test after migration.
- A test that tries to write `status='cancelled'` directly in psql fails with a constraint error.

**Depends on**: Step 5 (atomicity fixes ensure existing rows satisfy the new CHECK on `completed_at`).

**Risk**: medium. Existing prod data must satisfy the new constraints. Pre-migration: run a SELECT to find any non-conforming rows; clean them up first.

**Effort**: ~1.5 hrs (including pre-flight data check).

---

## Step 8 — Generation feedback dedup (migration 003)

**Goal**: stop accepting unbounded duplicate feedback rows for the same generation+user.

**Addresses**: 05 (duplicated state), 10 (operational invariants), 11 (B6.5).

**Files**:
- `db/migrations/003_feedback_dedup.sql`:
  - Pre-migration: detect duplicates and merge or delete them (via a one-time DELETE keeping the latest by `created_at`).
  - `CREATE UNIQUE INDEX idx_feedback_user_generation ON generation_feedback (generation_id, user_id);`
- `apps/api-go/cmd/api/main.go`:
  - `submitFeedback` — switch from `INSERT` to `INSERT ... ON CONFLICT (generation_id, user_id) DO UPDATE SET ...` (upsert semantics).
- Update `docs/contracts/generation-api.md` to document the upsert behavior.

**Acceptance**:
- Migration applies cleanly with no duplicate-violation errors.
- Two POSTs of `/feedback` for the same generation result in one row, with the second's values winning.
- New unit test for the SQL upsert.

**Depends on**: Step 1, Step 6.

**Risk**: medium. Behavior change for existing API consumers. Coordinate via the contract doc + a release note.

**Effort**: ~2 hrs.

---

## Step 9 — Status events ordering & message constants

**Goal**: timeline endpoint always returns deterministic order; event messages are centralized.

**Addresses**: 04 (point 4 in failure surfaces), 05 (timeline corruption), 10 (status events contract), 11 (D2 cases).

**Files**:
- `apps/api-go/cmd/api/main.go`:
  - `getGenerationStatusHistory` — change ORDER BY to `created_at ASC, id ASC` for deterministic tie-break.
  - Extract event-message string constants (`MsgGenerationQueued`, `MsgGenerationRunning`, etc.) — used by api-go.
- `apps/worker-rust/src/main.rs`:
  - Extract event-message constants — must mirror api-go's strings exactly.
- `db/migrations/004_event_index.sql` (optional): `CREATE INDEX ON generation_status_events (generation_id, created_at, id);`.

**Acceptance**:
- Timeline endpoint returns events in stable order even when `created_at` ties.
- Event messages are defined in exactly two places (one per service); a shared YAML or markdown doc could be the third source of truth, but for now string equality is pinned by tests.
- New test: write 3 events with the same `created_at` (forced via `pg_advisory_lock` trick or a frozen-time test fixture); verify order matches insert order.

**Depends on**: Step 1.

**Risk**: low.

**Effort**: ~1.5 hrs.

---

## Step 10 — Atomic `provider_requests` lifecycle

**Goal**: provider_requests INSERT and UPDATE happen in the same transaction as the generation status update, eliminating orphaned `running` rows on crash.

**Addresses**: 04 (top-1 bug surface), 05 (stale state risks), 11 (C5.3, C5.4).

**Files**:
- `apps/worker-rust/src/main.rs`:
  - `run_mock_provider` — restructure to defer the INSERT until completion (i.e., open the tx, execute provider work, INSERT-then-UPDATE-then-status-update inside one tx). Alternative: write a single INSERT with terminal status at the end.
  - Update `mark_generation_succeeded` and `mark_generation_failed` to accept a `provider_request` payload and write both rows together.

**Acceptance**:
- Killing the worker mid-`run_mock_provider` leaves no `provider_requests.status='running'` rows older than the generation's start time.
- New integration test (lives until Step 19): start a job, send SIGKILL during the 1.2s sleep, verify no orphaned PR rows.
- All existing tests pass.

**Depends on**: Step 5, Step 7 (CHECK constraint helps verify correctness).

**Risk**: medium. Restructuring the provider call path is non-trivial. Keep changes localized to the worker.

**Effort**: ~3 hrs.

---

## Step 11 — Graceful shutdown across all 3 services

**Goal**: SIGINT and SIGTERM trigger a clean drain. In-flight requests complete (within a deadline); workers finish the current job before exiting.

**Addresses**: 04 (no graceful shutdown), 05 (interrupted-tx risks), 06 (control-flow), 11 (C6.5).

**Files**:
- `apps/api-go/cmd/api/main.go`:
  - Use `signal.NotifyContext(ctx, os.Interrupt, syscall.SIGTERM)`; pass through to `http.Server.Shutdown(ctx)` with a 30s deadline.
- `apps/router-rust/src/main.rs`:
  - axum supports `with_graceful_shutdown(...)`. Wire to a signal future.
- `apps/worker-rust/src/main.rs`:
  - Replace the `tokio::select!` over two infinite tasks with a select that includes a shutdown channel; on signal, finish the current job and return Ok from the loop. Shutdown deadline 60s (longer because of the 1.2s mock sleep + retries).

**Acceptance**:
- `kill -SIGTERM <pid>` on each service results in the process exiting within its deadline with `exit_code=0`.
- Worker that is mid-`run_mock_provider` finishes the provider call before exiting (or aborts and marks the generation `failed` if the deadline is exceeded).
- New manual test documented in `README.md`.

**Depends on**: Step 10 (atomic provider_requests means a graceful shutdown leaves no orphans).

**Risk**: medium. Graceful-shutdown bugs are subtle; a stuck shutdown can be worse than a hard kill.

**Effort**: ~3 hrs.

---

## Step 12 — Reaper job for stuck `running` rows

**Goal**: any `generations.status='running'` row older than `RUNNING_TIMEOUT_SECONDS` (default 300) is auto-transitioned to `failed`. Same for orphaned `provider_requests`.

**Addresses**: 05 (stale state), 04 (worker race aftermath), 11 (D2.5).

**Files**:
- `apps/worker-rust/src/main.rs`:
  - Add a second tokio task: `run_reaper(...)` that runs every `REAPER_INTERVAL_SECONDS` (default 60).
  - Reaper SQL: `UPDATE generations SET status='failed', error_message='timed out', completed_at=NOW() WHERE status='running' AND started_at < NOW() - INTERVAL '$X seconds' RETURNING id;`. Insert event row for each.
  - Same logic for `provider_requests` orphaned `running` rows.
- `apps/worker-rust/Cargo.toml` — no new deps (uses existing sqlx).
- Document new env vars in `.env.example` and `AGENTS.md`.

**Acceptance**:
- New env vars: `RUNNING_TIMEOUT_SECONDS`, `REAPER_INTERVAL_SECONDS`.
- A test inserts a `running` row with `started_at = now() - 10 minutes`; reaper transitions it to `failed` within one interval.
- Reaper logs how many rows it transitioned per run.

**Depends on**: Step 11 (graceful shutdown ensures the reaper task stops cleanly).

**Risk**: medium. Aggressive timeouts can fail legitimate long-running jobs; default to 5 min and document the knob.

**Effort**: ~3 hrs.

---

## Step 13 — Outbox pattern for queue producer

**Goal**: eliminate the gap where api-go commits a generation but the subsequent RPUSH fails, leaving the generation `queued` and unrunnable.

**Addresses**: 04 (point 2 in failure surfaces), 05 (state risk #1 in cross-service), 11 (D-series, B4.10).

**Files**:
- `db/migrations/005_outbox.sql`:
  - `CREATE TABLE generation_outbox (id UUID PRIMARY KEY DEFAULT gen_random_uuid(), generation_id UUID NOT NULL, payload JSONB NOT NULL, created_at TIMESTAMPTZ DEFAULT NOW(), enqueued_at TIMESTAMPTZ);`
- `apps/api-go/cmd/api/main.go`:
  - `insertGeneration` tx — also INSERT into `generation_outbox` (atomic with everything else).
  - `enqueueGeneration` — after RPUSH, UPDATE outbox row's `enqueued_at`.
  - Remove `markGenerationFailed` from the enqueue-failure path; replace with logging the outbox stays unprocessed.
- `apps/worker-rust/src/main.rs`:
  - Add a third task: `run_outbox_pump` that polls `generation_outbox WHERE enqueued_at IS NULL` every few seconds, RPUSHes, and updates `enqueued_at`.

**Acceptance**:
- Test: stop Redis, POST a generation, verify the row exists in DB with status `queued` AND a row exists in `generation_outbox` with `enqueued_at IS NULL`.
- Restart Redis: outbox pump enqueues the job; worker processes it normally.

**Depends on**: Step 11 (graceful shutdown of the outbox pump task).

**Risk**: medium-high. New table, new flow, new failure modes (e.g., outbox pump stalls). Keep tx boundaries clean.

**Effort**: ~5 hrs.

---

## Step 14 — Retry/backoff and circuit breaker for router HTTP

**Goal**: api-go's call to router-rust handles transient failures with exponential backoff and short-circuits on persistent failures.

**Addresses**: 04 (api-go top failure), 14 (point 1 cascade), 11 (B4.6).

**Files**:
- `apps/api-go/cmd/api/main.go`:
  - Add a small retry loop in `callRouter` (max 2 retries, exponential backoff: 100ms, 400ms). Only retry on 5xx and timeout errors; never retry on 4xx.
  - Add a simple circuit breaker (rolling failure rate over the last 60s; if > 50%, fail-fast with 503 for 30s).
- `apps/api-go/go.mod` — optionally add `github.com/sony/gobreaker` for the breaker. (No new deps for retry — implement inline.)

**Acceptance**:
- Mock router returning 503 once, then 200 → request succeeds (retried).
- Mock router returning 503 always → request fails after backoff with a clear 502.
- Circuit-breaker test: 10 consecutive failures trigger fail-fast for 30s.

**Depends on**: Step 1 (CI to lint), Step 19 (integration tests can verify multi-call scenarios; defer real verification).

**Risk**: medium. Retry on the wrong errors (e.g., 422 "no eligible models") would amplify load.

**Effort**: ~3 hrs.

---

## Step 15 — Health endpoints check downstream connectivity

**Goal**: `/health` returns 503 when downstream deps are unhealthy. Useful for orchestrators (k8s, ECS, etc.).

**Addresses**: 04 (point 1 in failure surfaces), 14 (observability gap).

**Files**:
- `apps/api-go/cmd/api/main.go` — `/health` pings DB (`SELECT 1`) and Redis (PING). Return JSON: `{"status": "ok|degraded", "checks": {"db": "...", "redis": "..."}}`.
- `apps/router-rust/src/main.rs` — `/health` pings DB.
- `apps/worker-rust/src/main.rs` — `/health` pings DB and Redis.
- Health checks have a 1s timeout; never block.

**Acceptance**:
- Stopping Postgres → `/health` on all 3 services returns 503.
- Stopping Redis → `/health` on api-go and worker-rust returns 503.
- All checks pass when everything is up.

**Depends on**: Step 1.

**Risk**: low. Health-check failures must not block requests; use isolated short-lived connections, not the main pool.

**Effort**: ~2 hrs.

---

## Step 16 — Structured tracing with OpenTelemetry

**Goal**: every request from api-go propagates a trace ID through router-rust and into worker-rust via the queue payload. Traces visible in any OTLP-compatible backend.

**Addresses**: 14 (no distributed tracing), 04 (lack of telemetry on policy fallback).

**Files**:
- `apps/api-go/cmd/api/main.go` — add `go.opentelemetry.io/otel` packages; instrument chi handlers; add B3/W3C propagation via `otelhttp` for the router HTTP client.
- `apps/router-rust/src/main.rs` — add `opentelemetry`, `tracing-opentelemetry` crates; instrument axum handlers; extract span from request headers.
- `apps/worker-rust/src/main.rs` — add same crates; extract trace context from `JobPayload.trace_context` field; instrument each `process_next_job` call.
- `JobPayload` schema — add `trace_context: Option<HashMap<String, String>>` field.
- `.env.example` — add `OTEL_EXPORTER_OTLP_ENDPOINT`, `OTEL_SERVICE_NAME` (per service).

**Acceptance**:
- Single end-to-end trace visible across all 3 services for one POST request, including the queue hop.
- Spans have meaningful names (e.g., `api.create_generation`, `router.score_models`, `worker.run_mock_provider`).
- Disabling OTEL via env is supported (no-op exporter).

**Depends on**: Step 1.

**Risk**: medium. New dependency surface; misconfigured OTEL can spam stdout or block on exporter.

**Effort**: ~5 hrs.

---

## Step 17 — Routing transparency (policy fallback + score breakdown)

**Goal**: when the router falls back to `'balanced'`, this is visible in logs, in the response, and in `routing_decisions`. Score breakdown is structured, not a free-text string.

**Addresses**: 04 (router scoring opaque), 06 (silent fallback), 10 (routing & policy contract), 17 (recommended in 14).

**Files**:
- `apps/router-rust/src/main.rs`:
  - `load_policy` — emit a `tracing::info!` when fallback fires.
  - `RouteResponse` — add `policy_used: String` field (the actual policy name applied).
  - `build_reason` — produce a structured `ScoreBreakdown` JSON in addition to the human string.
- `apps/api-go/cmd/api/main.go`:
  - `routerResponse` — mirror the `policy_used` field; pass through to API response.
  - `routing_decisions.policy_used` — new column (migration 006).
- `db/migrations/006_routing_policy_used.sql` (new): `ALTER TABLE routing_decisions ADD COLUMN policy_used TEXT;`.

**Acceptance**:
- POST with `priority="unknown"` → response includes `"policy_used": "balanced"`.
- DB row in `routing_decisions` has `policy_used = 'balanced'`.
- Log line shows the fallback at `info` level.

**Depends on**: Step 16 (traces are most useful with this metadata).

**Risk**: low. Schema change is additive.

**Effort**: ~2 hrs.

---

## Step 18 — Cost & latency baseline alignment

**Goal**: cost calculation correctly handles models with non-5s baselines; latency scales with duration where appropriate; single-eligible-model edge case produces sensible scores.

**Addresses**: 04 (router scoring failures), 10 (cost scaling contract).

**Files**:
- `db/migrations/007_model_baselines.sql` — add `cost_baseline_seconds INT NOT NULL DEFAULT 5` and `latency_scales_with_duration BOOLEAN NOT NULL DEFAULT FALSE` to `model_registry`.
- `apps/router-rust/src/main.rs`:
  - Update `estimate_cost_cents` to accept the per-model baseline.
  - Add `estimate_latency_seconds(model, duration)` that scales when the flag is set.
  - Update `score_models` to use both.
  - Update unit tests in Step 2 to cover the new behaviors.
- `db/seeds/001_seed.sql` — annotate seed models with their actual baselines (or leave default 5s).
- `docs/contracts/router-api.md` — document the new fields.

**Acceptance**:
- A model with `cost_baseline_seconds=10, avg_cost_cents=200` for a 5s request returns cost=100 (not 200).
- A model with `latency_scales_with_duration=true` returns scaled latency in scoring.
- Tests cover both new behaviors.

**Depends on**: Step 7 (CHECK constraint setup), Step 17 (migration order).

**Risk**: medium. Routing math change affects model selection; review with stakeholders.

**Effort**: ~3 hrs.

---

## Step 19 — Integration test infrastructure

**Goal**: spin up Postgres + Redis containers; run all 3 services in-process; execute end-to-end scenarios.

**Addresses**: 02 (cross-service contracts untested), 04 (integration ROI), 08 (Phase 3+4), 11 (D-series, all of C1, B4-B6 unverified).

**Files**:
- `apps/api-go/go.mod` — add `github.com/testcontainers/testcontainers-go`.
- `apps/api-go/tests/integration_test.go` (new) — test harness with container fixtures.
- `apps/router-rust/tests/integration.rs` (new) — uses `sqlx::test`.
- `apps/worker-rust/tests/integration.rs` (new) — uses `sqlx::test` + redis container.
- 6 critical scenarios:
  1. Happy path POST → succeeded.
  2. Idempotency: same key, two POSTs → one generation.
  3. Forced failure (`fail` prompt) → retries → terminal failed.
  4. Terminal-state guard: pre-set `succeeded`, push job → no DB writes.
  5. Enqueue failure: stop Redis, POST → generation in outbox, no orphans.
  6. Router policy fallback: priority=unknown → response indicates `'balanced'`.

**Acceptance**:
- `go test -tags=integration ./...` and `cargo test --features=integration` both run all 6 scenarios.
- CI runs integration tests on every PR (separate job, may be slower).

**Depends on**: Steps 5, 6, 7, 13, 17 (so integration tests have stable behavior to verify).

**Risk**: medium. Test flakiness from container startup; use shared containers per package where possible.

**Effort**: ~8 hrs (the bulk is fixture plumbing).

---

## Step 20 — Documentation refresh + AGENTS.md update

**Goal**: every change above is reflected in the docs. The contract docs are the single source of truth for any consumer.

**Addresses**: 01, 10, 14 (cross-service contracts), all behavioral changes from Steps 6, 8, 13, 17, 18.

**Files**:
- `AGENTS.md` — add sections for: outbox pattern, reaper job, graceful shutdown, OTEL, validation rules, status state machine.
- `docs/contracts/generation-api.md` — update for: feedback upsert, idempotency_key non-empty rule, `policy_used` field, error response examples.
- `docs/contracts/router-api.md` — update for: `policy_used` field, new model_registry fields, score breakdown structure.
- `docs/analyses/refactor-plan.md` (this file) — mark each step's status as `done` or `deferred` with PR links.
- `docs/analyses/README.md` — add a closing section indicating which analyses have been resolved by this refactor.
- New: `docs/operations.md` — runbook for: SIGTERM behavior, reaper tuning, outbox health, common failure scenarios.

**Acceptance**:
- All public-facing JSON shapes are documented.
- All env vars introduced in Steps 1–19 are listed in `.env.example` and `AGENTS.md`.
- `docs/operations.md` includes 5+ runbook scenarios with verbatim commands.

**Depends on**: Steps 1–19 (this is the closeout).

**Risk**: low. Doc-only.

**Effort**: ~3 hrs.

---

## Summary

| Step | Theme | Effort | Risk | Depends on |
|---|---|---:|---|---|
| 1 | CI pipeline | 2h | low | — |
| 2 | Pure-function tests | 3h | very low | 1 |
| 3 | Worker helpers refactor | 1h | low | 2 |
| 4 | Drop `.env.example` fallback | 0.25h | low | — |
| 5 | Worker UPDATE WHERE guards | 1h | low | 2 |
| 6 | Tighten validation | 1h | low–med | 2 |
| 7 | DB CHECK constraints | 1.5h | medium | 5 |
| 8 | Feedback dedup migration | 2h | medium | 1, 6 |
| 9 | Status events ordering | 1.5h | low | 1 |
| 10 | Atomic provider_requests | 3h | medium | 5, 7 |
| 11 | Graceful shutdown | 3h | medium | 10 |
| 12 | Reaper job | 3h | medium | 11 |
| 13 | Outbox pattern | 5h | med–high | 11 |
| 14 | Retry/backoff/circuit breaker | 3h | medium | 1, 19 |
| 15 | Health endpoints downstream checks | 2h | low | 1 |
| 16 | OpenTelemetry tracing | 5h | medium | 1 |
| 17 | Routing transparency | 2h | low | 16 |
| 18 | Cost & latency baselines | 3h | medium | 7, 17 |
| 19 | Integration tests | 8h | medium | 5, 6, 7, 13, 17 |
| 20 | Docs refresh | 3h | low | 1–19 |

**Total estimated effort**: ~52 hours of focused work, or about 6–8 calendar weeks at 1–2 PRs per week.

## Sequencing recommendation

If you can only do one PR a week:

- **Weeks 1–2**: Steps 1–6. Foundation locked in; no behavior change beyond the surgical fixes.
- **Weeks 3–4**: Steps 7–10. Schema and concurrency hardening.
- **Weeks 5–6**: Steps 11–13. Operational reliability (shutdown, reaper, outbox).
- **Week 7**: Steps 14–15. Resilience and health.
- **Week 8**: Steps 16–17. Observability.
- **Week 9**: Step 18. Routing math improvements.
- **Week 10**: Step 19. Integration tests (longest single PR; can be split if needed).
- **Week 11**: Step 20. Documentation closeout.

If parallelizable (multiple devs):

- Track A (foundation): 1 → 2 → 3 → 5 → 6 → 7 → 10
- Track B (ops/observability): 4 → 11 → 12 → 13 → 14 → 15 → 16 → 17
- Track C (long pole): 18 → 19 → 20

Steps 1, 2, 4 unblock everything else and should be PR #1.

## Issue traceability

To verify nothing from the analyses was dropped, here's a mapping from each analysis to the step(s) that address its findings:

| Analysis | Addressed by steps |
|---|---|
| 01 — system deconstruction | (informational; 20 reflects the outcome) |
| 02 — test-driven reverse engineering | 2, 3, 19 |
| 03 — minimal execution path | 2 |
| 04 — bug surface identification | 5, 6, 9, 10, 11, 12, 13, 14 |
| 05 — state ownership map | 5, 7, 9, 10, 11, 12, 13 |
| 06 — control flow extraction | 11, 12, 17 |
| 07 — deterministic vs non-deterministic boundaries | 2, 19 |
| 08 — implementation priority plan | (overall blueprint; 1–20 implements it) |
| 09 — function-level breakdown | 2, 3, 6 |
| 10 — hidden contracts extraction | 6, 7, 8, 9, 13, 17, 18, 20 |
| 11 — edge case enumeration | 2, 6, 19 |
| 12 — thin implementation strategy | 2, 3, 4, 5 |
| 13 — diff-based implementation plan | 2, 3, 4, 5 |
| 14 — integration map | 11, 14, 15, 16, 19 |
| 15 — reviewer simulation | (reviewer feedback applied to step 5 and step 2) |

Every issue surfaced in the 15 analyses is owned by at least one step in this plan.
