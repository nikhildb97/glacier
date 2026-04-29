# 06 — Control Flow Extraction

## Loops & control structures inventory

This system has **three runtime control loops**, all in different languages and styles:

### Loop A — `api-go` HTTP server (request-response)
**File**: `apps/api-go/cmd/api/main.go:226-275`
**Type**: HTTP request loop (chi-based, accept-then-handle)
**Status**: indirectly looped via `http.Server.ListenAndServe` (not an explicit `for` in user code)

### Loop B — `router-rust` HTTP server (request-response)
**File**: `apps/router-rust/src/main.rs:166-181`
**Type**: HTTP request loop (axum/tokio)
**Status**: implicit via `axum::serve(...).await`

### Loop C — `worker-rust` poll-process loop (long-running consumer)
**File**: `apps/worker-rust/src/main.rs:151-172` (the loop body) and `133-172` (the runner)
**Type**: blocking-pop polling loop with retry-on-error
**Status**: explicit `loop { ... }` — the only explicit infinite loop in the codebase

There are also several smaller bounded structures worth noting:

- **`apps/router-rust/src/main.rs:360-419`** — `score_models` iterates over models with `.iter().map(...)` (bounded by eligible-model count).
- **`apps/router-rust/src/main.rs:338-358`** — `apply_hard_filters` chained `.filter()` calls (bounded by model count).
- **`apps/api-go/cmd/api/main.go:945-994`** — `listGenerations` rows iteration (bounded by `limit`, default 20, max 100).
- **`apps/api-go/cmd/api/main.go:1009-1041`** — `getGenerationStatusHistory` rows iteration (bounded by event count per generation).
- **`apps/worker-rust/src/main.rs:174-252`** — `process_next_job` is **not a loop** — it's a single function called once per outer-loop iteration. The "loop" is in Loop C.

Of these, **Loop C is the only loop with non-trivial control flow** (multiple branches, retry, requeue, terminal conditions). Loops A and B are framework-driven request loops with negligible custom control flow.

## Loop C — worker-rust poll-process loop

This is the heart of the system's async behavior and the only loop with meaningful logic to extract.

### What it does (3-bullet summary)

- Continuously **polls Redis** (`BRPOP generation_jobs`, 2s timeout) for new generation jobs.
- For each popped payload: **fetches the generation row, validates terminal state, marks running, runs the mock provider, marks succeeded** — or, on failure, **handles retry / terminal failure**.
- On *any* error in an iteration, **logs and sleeps `poll_interval_ms`** (default 500ms), then loops. Never exits.

### Simplified pseudocode

```
loop forever:
    try:
        payload_or_none = BRPOP(queue_name, timeout=2s)
        if payload_or_none is None:                    # timeout, no job
            continue                                    # → next iteration immediately

        process_job(payload_or_none)                    # see below
    catch any error:
        log("worker iteration failed", error)
        sleep(poll_interval_ms)
        # → next iteration


process_job(payload_str):
    job = parse_json(payload_str)                       # bail on parse failure (drops job)
    generation_id = parse_uuid(job.generation_id)       # bail on parse failure (drops job)

    gen = fetch_generation(generation_id)
    if gen is None:                                      # row deleted/missing
        warn; return

    if gen.status in {"succeeded", "failed"}:            # TERMINAL-STATE GUARD
        return                                           # → drop, do not re-process

    if gen.status == "queued":
        mark_running(generation_id)                      # tx: UPDATE + INSERT event

    provider = derive_provider(gen.selected_model)       # split('_').next()
    started_at = now()
    result = run_mock_provider(...)                      # 1.2s sleep + INSERT/UPDATE provider_requests

    if result is Ok:
        mark_succeeded(...)                              # tx: UPDATE generation + INSERT event
    else:
        handle_failure(...)                              # see below


handle_failure(generation_id, retry_count, max_retries, error_msg):
    next_retry = retry_count + 1
    if next_retry <= max_retries:
        # Retry path
        tx:
            UPDATE generations SET status='queued', retry_count=next_retry, error_message=err
            INSERT INTO generation_status_events (status='queued', message='Retry scheduled')
        commit
        RPUSH(queue_name, original_payload)              # IMPORTANT: original payload, not new
    else:
        # Terminal failure path
        tx:
            UPDATE generations SET status='failed', completed_at=now(), error_message=err
            INSERT INTO generation_status_events (status='failed', message=err)
        commit
```

### Branches and termination conditions

#### Outer loop (`run_worker`, lines 151-172)

| Branch | Condition | Effect | Why |
|---|---|---|---|
| **B1** | `BRPOP` returns `None` (2s timeout, no job) | continue immediately | Shouldn't sleep — timeout is the throttle. |
| **B2** | `BRPOP` returns `Err` (Redis disconnect, etc.) | log error, sleep `poll_interval`, continue | Backoff before retry. |
| **B3** | `process_next_job` returns `Ok(())` | continue immediately | Pop next job. |
| **B4** | `process_next_job` returns `Err(...)` | log error, sleep `poll_interval`, continue | Backoff. **Job is already gone from Redis** — error means partial DB write or downstream issue. |

**Termination**: none in code. Loop runs until process is killed. `tokio::select!` in `main` (line 132) races the worker against the health server; whichever returns first kills both, but neither returns under normal operation.

#### Inner job processor (`process_next_job`, lines 174-252)

| Branch | Condition | Effect |
|---|---|---|
| **I1** | `serde_json::from_str` fails | warn log, return Ok (drops job permanently) |
| **I2** | `Uuid::parse_str(generation_id)` fails | warn log, return Ok (drops job) |
| **I3** | `fetch_generation` returns `None` | warn log, return Ok |
| **I4** | `gen.status in ("succeeded", "failed")` | info log "skipping terminal", return Ok |
| **I5** | `gen.status == "queued"` | call `mark_generation_running`; DB error → return Err (caught by outer) |
| **I6** | `gen.status == "running"` (worker crashed mid-run) | skip the `mark_running` step, proceed to provider call. **No event row written** for the implicit re-attempt. |
| **I7** | `run_mock_provider` returns `Ok(response)` | call `mark_generation_succeeded` |
| **I8** | `run_mock_provider` returns `Err(e)` | call `handle_generation_failure(e, retry_count, max_retries)` |

**Termination**: every code path returns `Ok` or `Err`; the function always terminates per call.

#### Retry decision (`handle_generation_failure`, lines 372-410)

| Branch | Condition | Effect | Boundary |
|---|---|---|---|
| **R1** | `retry_count + 1 <= max_retries` | UPDATE status=`queued`, INSERT event, RPUSH original payload | inclusive `<=` — `max_retries=2` allows attempts 1, 2, 3 (initial + 2 retries) |
| **R2** | `retry_count + 1 > max_retries` | UPDATE status=`failed`, INSERT event, **no requeue** | terminal |
| **R3** (sub) | `requeue_job` (RPUSH) returns Err | propagated up to outer loop; **DB tx already committed** | Generation stuck in `queued`, not in queue |

#### Mock provider (`run_mock_provider`, lines 446-526)

| Branch | Condition | Effect |
|---|---|---|
| **P1** | `prompt.to_lowercase().contains("fail")` | UPDATE provider_requests SET status='failed', `bail!` with error message |
| **P2** | otherwise | sleep 1200ms, UPDATE provider_requests SET status='completed', return Ok with `output_url` |

#### Provider derivation (`process_next_job`, line 215)

```rust
let provider = generation.selected_model.split('_').next().unwrap_or("mock");
```

| Branch | Condition | Effect |
|---|---|---|
| **D1** | slug contains `_` (e.g., `runway_gen3`) | provider = `runway` |
| **D2** | slug has no `_` (e.g., `kling-1.5`) | provider = entire slug — **subtle bug surface** for analytics |
| **D3** | slug is empty string | provider = `mock` (the `unwrap_or` fallback) |

### Hidden control-flow risks

- **No graceful shutdown**: `tokio::select!` in `main` races infinite tasks; SIGINT is not caught. Mid-tx interruption is possible at any await point inside `process_next_job`.
- **`run_mock_provider` is the longest await** in the loop body (1.2s sleep). A signal during this window leaves `provider_requests.status='running'` orphaned (never updated to completed/failed).
- **B4 swallows errors silently** beyond a log line. A persistent DB outage means infinite warn logs and zero progress, with no health-check signal.
- **I6 (`status='running'` on entry)** has no event written for the re-execution attempt. The audit log misses a transition.
- **R3 (requeue RPUSH fails after DB commit)**: status row says `queued`, retry_count incremented, but **not in the queue**. The generation is stranded. No reaper.
- **D1 vs D2 inconsistency**: same fundamental concept ("provider"), two semantics depending on slug shape. There's no schema constraint that slugs must contain `_`.

## Loops A and B — HTTP request handlers (brief)

These are framework-driven request loops with no custom looping logic. The "control flow" worth noting:

### Loop A — api-go (`Run` method, lines 248-275)

```
http.ListenAndServe(addr, chi_router):
    while not shutdown:
        accept_connection()
        spawn_handler():
            route_request()  # chi dispatches to handler
            handler_returns()
            close_or_keep_alive()
```

The interesting handler is `createGeneration` (298-381) which is essentially a **linear pipeline**, not a loop:

```
validate → check_project → idempotency_lookup
  → if hit: return existing
  → call_router (HTTP)
  → tx { insert_gen, insert_event, insert_routing_decision }
       ↘ on 23505 (idempotency race): rollback, re-fetch winner, return
  → RPUSH job
       ↘ on RPUSH failure: markGenerationFailed (separate tx)
  → return 201
```

No loops. Branching only on idempotency hit, idempotency race, and enqueue-fail.

### Loop B — router-rust (`route_handler`, lines 188-251)

Linear too:

```
validate → load_policy (DB)
            ↘ on missing: try 'balanced' fallback
              ↘ on missing balanced: 500 error
       → load_active_models (DB)
       → apply_hard_filters
            ↘ if empty: 422 NoRoutableModel
       → score_models
       → return JSON with selected, fallback, candidates
```

No loops other than implicit iteration in `apply_hard_filters` and `score_models` (both bounded).

## Implementation insights

### What you can safely refactor without breaking control flow

- **Loop A and B**: framework-driven; replacing chi with another router or axum with a different async runtime wouldn't change the user-visible flow. The branches in `createGeneration` and `route_handler` are linear and easy to reason about.
- **`score_models` and `apply_hard_filters`**: bounded iterations; safe to parallelize or refactor to streaming if model counts grow large.

### What the existing 3 router tests **don't** cover (control-flow-wise)

- The fallback to `'balanced'` policy in `load_policy`.
- The 422 path in `route_handler` (empty filtered set).
- HTTP error mapping in `AppError::IntoResponse`.

### What cannot be refactored without test scaffolding

- **Loop C's retry/requeue logic**: untested. Any change to `handle_generation_failure` or `process_next_job` is high-risk.
- **`run_mock_provider`'s `fail` keyword behavior**: untested but called out in `AGENTS.md` as intentional. Removing it requires care.
- **The terminal-state guard in `process_next_job`**: untested. It's the only thing protecting against duplicate execution.

### Highest-leverage tests to add (control-flow specific)

1. **Worker retry boundary**: `retry_count = max_retries` → terminal failure; `retry_count = max_retries - 1` → retry once more.
2. **Worker terminal-state guard**: pre-set `generations.status = 'succeeded'`, push a job, ensure worker drops it without writing any new events.
3. **Worker invalid-payload drop**: push garbage JSON → ensure no panic, no DB writes, loop continues.
4. **Worker provider derivation**: slug `runway_gen3` → provider=`runway`; slug `kling-1.5` → provider=`kling-1.5` (document current behavior as a contract).
5. **Router policy fallback**: request priority `unknown` → router returns result based on `'balanced'` weights.
6. **Router empty-eligible-set**: budget=1 with all models > 1 → 422 with the documented error message.

These six tests cover ~80% of the meaningful control-flow branches not currently tested. The remaining 20% (HTTP-level error mapping, request-handler error paths) are best covered by integration tests against a running service.
