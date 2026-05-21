# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Repo shape

This repo holds **two coexisting products** in one tree:

- **Phase 1 backend** — a video-generation orchestration platform: `apps/api-go` (Go, chi/pgx/go-redis), `apps/router-rust` (Rust Axum + sqlx), `apps/worker-rust` (Rust Axum + sqlx + Redis), Postgres + Redis. Real services, real DB, real queue.
- **Phase 2 frontend** — `apps/web` (Next.js 16 + React 19 + TS, Vercel-deployable). A standalone VC demo with **no backend calls** — all routing logic runs client-side against static mock data.

Treat the two halves as independent unless the user says otherwise. `AGENTS.md` is the source of truth for Phase 2 product focus and rules; the current product priority is the Phase 2 demo. Do not introduce backend dependencies, paid APIs, or real model calls into `apps/web`.

The Rust workspace at the repo root (`Cargo.toml`) only includes the two Rust crates — Go and the web app are independent.

## Big-picture flow (Phase 1)

```
Client → api-go (:8080) → router-rust (:8081) → Postgres
              ↓
     generation_outbox (Postgres) → Redis list (generation_jobs)
              ↓
         worker-rust (:8082) → Postgres
```

The router is the **optimizer**. Every `/route` call runs: feature extraction → hard filters → static weighted score → reward prediction adjustments → uncertainty estimation → bandit selection (UCB / ε-greedy / Thompson / static) → drift-adjusted exploration → deterministic explanation string. See README "Adaptive Routing MVP" for the full formulas and env-var tuning knobs (`GLACIER_ROUTING_POLICY`, `GLACIER_EPSILON`, `GLACIER_UCB_BETA`, `GLACIER_DRIFT_RHO`, etc.).

**RLHF comment parsing is deterministic keyword matching — there are no LLM/external API calls anywhere in routing or feedback.** Do not introduce one without explicit ask.

The feedback loop closes via `POST /v1/routing/feedback` → writes `routing_feedback`, updates `routing_events.reward`, and `model_performance_snapshots` is recomputed by `db/scripts/compute_model_performance_snapshots.sql` (run via `make snapshots-local`). Next `/route` call reads fresh `avg_reward` and drift from the DB.

Reliable enqueue uses the outbox pattern: `api-go` writes to `generation_outbox` in the same tx as `generations`, then pushes to Redis; if the Redis push fails, the worker's outbox pump retries every `OUTBOX_POLL_INTERVAL_SECONDS` (default 3s). API still returns `201 queued` on Redis failure.

## Commands

**Local dev (no Docker)** — assumes Postgres 16 + Redis 7 running, `glacier` role/db created:

```bash
make migrate-local              # applies all 11 numbered migrations + seeds model_registry & routing_policies
make seed-history N=200         # optional: synthetic routing_events + routing_feedback for the reward/drift pipeline
make snapshots-local            # optional: aggregate feedback into model_performance_snapshots (WINDOW_HOURS=24 default)

# Run each in its own terminal:
cd apps/router-rust && cargo run     # :8081
cd apps/api-go      && go run ./cmd/api    # :8080
cd apps/worker-rust && cargo run     # :8082
cd apps/web         && npm run dev   # :3000
```

**Docker**: `make up` / `make migrate` / `make logs` / `make down`.

**Tests**:

```bash
cargo test --workspace                          # both Rust crates
cargo test -p router-rust reward                # filter by name within a crate
cargo fmt --check                               # Rust format check

cd apps/api-go && go test ./...
cd apps/api-go && go test -run TestComputeRoutingReward ./cmd/api    # single test

cd apps/web && npm run lint     # tsc --noEmit (this is the "lint")
cd apps/web && npm run build    # full Next build (Vercel parity)
```

**Health**: `curl :8080/health`, `:8081/health`, `:8082/health`.

## Conventions and constraints

- **Migrations are append-only and numbered** (`db/migrations/NNN_*.sql`). Each must be idempotent (`IF NOT EXISTS`). Never edit an applied migration in place — add a new numbered one.
- **Wire format is snake_case JSON; IDs are UUIDs.** Keep `docs/contracts/*.md` in sync with any public request/response field change (`generation-api.md`, `router-api.md`, `adaptive-routing-api.md`).
- **Generation idempotency**: same `idempotency_key` returns the original row without re-routing. Preserve this behavior.
- **Status transitions** are tracked in `generation_status_events` — preserve valid transitions when touching lifecycle code in `api-go` or `worker-rust`.
- **Formatters**: `gofmt` for Go, `cargo fmt` for Rust. Frontend uses TS strict mode (`npm run lint` is `tsc --noEmit`).
- `.env` is gitignored; `.env.example` is tracked. Don't commit secrets.

## Gotchas

- **Mock failure trigger in worker**: a prompt containing the substring `fail` (case-insensitive) forces a provider failure. `failsafe` also triggers it — use `safe-fail` or similar if you need a passing prompt with that word.
- **Adaptive routing defaults ON**: `GLACIER_ADAPTIVE_ROUTING_ENABLED=true` by default. To revert to pre-adaptive behavior (hard filters → static weighted sum → tie-break), set it to `false` or set `GLACIER_ROUTING_POLICY=static`. In static mode the `adaptive` block is absent from the `/route` response.
- **Policy fallback is `ucb`, not `static`**: an unknown `GLACIER_ROUTING_POLICY` value falls back to `ucb`. Use `static`/`none` explicitly to disable bandit selection.
- **Redis queue inspection**: `redis-cli LLEN generation_jobs`.
- **Drift windows are wall-clock 1h "recent" vs hours 1–2 ago "baseline"** over `routing_feedback`. Without recent feedback rows, drift will be near zero — seed history (`make seed-history`) before testing drift-driven exploration changes.
