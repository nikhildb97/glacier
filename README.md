# glacier

Video model routing and mock generation orchestration platform with adaptive reward-based routing.

## What this project does

Glacier accepts a generation request, routes it to the best video model, queues the job, and
processes it with a worker that updates lifecycle status. The router uses a contextual bandit
policy (UCB / ε-greedy / Thompson Sampling) on top of a reward prediction model to select
models — not LLM-assisted judgment. Free-text feedback comments are parsed with deterministic
keyword rules to extract RLHF signals; the optimizer is the Rust router using reward
prediction and bandit policy, not any language model.

## Architecture overview

```
Client → api-go (:8080) → router-rust (:8081) → PostgreSQL
              ↓
     generation_outbox (Postgres) → Redis list (generation_jobs)
              ↓
         worker-rust → PostgreSQL
```

Phase 2: a standalone Next.js frontend (`apps/web`) runs a VC demo with no backend calls —
all routing logic is client-side against static mock data.

## System design

```mermaid
flowchart LR
    U[Client / cURL] --> API[api-go :8080]

    API -->|POST /route| R[router-rust :8081]
    R --> DB[(PostgreSQL)]

    API --> DB
    API --> Q[(Redis: generation_jobs)]

    W[worker-rust :8082] --> Q
    W --> DB

    DB --> T1[generations]
    DB --> T2[routing_decisions]
    DB --> T3[routing_events]
    DB --> T4[routing_feedback]
    DB --> T5[model_performance_snapshots]
    DB --> T6[model_registry + routing_policies]

    API -->|GET /v1/generations*| U
    API -->|POST /v1/routing/recommend| U
    U -->|POST /v1/routing/feedback| API
```

## Repo layout

```
apps/
  api-go/          Go generation and routing API
  router-rust/     Rust routing engine with adaptive bandit logic
  worker-rust/     Rust queue worker, lifecycle transitions
  web/             Next.js Phase 2 frontend (VC demo, no backend)
db/
  migrations/      Numbered SQL migrations (001–011)
  seeds/           Seed data and adaptive history generator
  scripts/         Offline snapshot computation and replay tools
docs/
  contracts/       API contracts (generation, router, adaptive routing)
```

---

## Adaptive Routing MVP

> **Important:** Glacier's optimizer is the Rust router (`apps/router-rust`). It uses a
> reward prediction model and a contextual bandit policy to select the model for each request.
> LLM/semantic parsing may assist feature extraction in a later phase, but the current
> implementation uses only deterministic keyword rules for RLHF comment parsing — no LLM
> API calls are made during routing or feedback processing.

### How it works

Every `/route` call runs this pipeline:

1. **Feature extraction** — extract use case, aspect ratio, input type, budget from the
   request prompt and fields.
2. **Hard filtering** — remove models that fail input type, aspect ratio, max duration, or
   reliability floor constraints.
3. **Static weighted scoring** — score each candidate:
   `quality × w_q + cost × w_c + latency × w_l + use_case_match × w_u + reliability × w_r`
4. **Reward prediction** — augment the static score with:
   - Use-case match bonus/penalty (`+0.08` / `−0.05`)
   - Reliability adjustment: `(reliability − 0.85) × 0.20`
   - Cost penalty: `−(cost_cents / 500) × 0.10`, max `−0.10`
   - Latency penalty: `−(latency_ms / 60_000) × 0.10`, max `−0.10`
   - Historical blend: `min(sample_count / 50, 0.50) × (avg_reward − base_score)`
5. **Uncertainty estimation** — base `0.20` plus:
   - `+0.30` for no/sparse historical data (scales down to 0 at 10 samples)
   - `+0.10` for unknown/missing use case
   - `+0.20 × (1 − success_rate)` for provider errors
   - `+0.20 × drift_score` for detected drift
   - Clamped to `[0, 0.95]`
6. **Bandit selection** — pick the arm using the active policy:
   - **UCB** (default): `score = predicted_reward + β × uncertainty`
   - **ε-greedy**: exploit argmax with probability `1 − ε`, explore uniformly with `ε`
   - **Thompson Sampling**: draw from a Beta posterior per arm
   - **Static** (off): use raw weighted score, no bandit
7. **Drift-adjusted exploration** — effective ε/β is raised when drift is detected:
   `effective_ε = clip(base_ε + ρ × drift_score, ε_min, ε_max)`
8. **Operator explanation** — deterministic text summary of why the model was chosen,
   including runner-up comparison, tradeoffs, and risk flags.

### Reward formula (api-go feedback endpoint)

When `POST /v1/routing/feedback` is called with observed outcomes, the composite reward is:

```
total_reward = 0.60 × rlhf_component + 0.20 × latency_component + 0.20 × cost_component

rlhf_component     = rlhf_score | user_satisfaction | comment_sentiment_signal | 0.50
latency_component  = 1 − clamp(latency_ms / 60_000, 0, 1)          [0.70 if unknown]
cost_component     = 1 − clamp(actual_cost_usd / 5.00, 0, 1)       [0.70 if unknown]
```

Hard caps: `provider_error=true` → `rlhf_component ≤ 0.10`;
`query_success=false` → `rlhf_component ≤ 0.20`.

### Bandit policies

| `GLACIER_ROUTING_POLICY` value | Policy | Notes |
|---|---|---|
| `ucb` (default) | Upper Confidence Bound | `final_score = reward + β × uncertainty` |
| `epsilon_greedy` | ε-greedy | Explore random arm with probability ε |
| `thompson_sampling` | Thompson Sampling | Draw from Beta posterior per arm |
| `static` / `none` | Static weighted | No bandit; raw weighted score only |

Unknown values fall back to `ucb`.

### Drift detection

Drift is computed every request by comparing a 1-hour "recent" window to a 1-hour
"baseline" window (hours 1–2 ago) over `routing_feedback` rows:

- **Scalar drift**: normalised absolute difference for RLHF score, latency p95, error rate,
  success rate, cost
- **Distribution drift**: total variation distance for use-case mix and model-selection mix

A `drift_score > DRIFT_THRESHOLD (0.15)` raises the exploration parameters (ε / β) to
recover faster from distribution shift. The drift breakdown is attached to every response
in `adaptive_metadata.drift`.

### Feedback loop

```
POST /v1/routing/recommend  →  routing_events row written
        ↓
   generation runs (worker)
        ↓
POST /v1/routing/feedback   →  routing_feedback row written
                               routing_events.rlhf + .reward updated
                               model_performance_snapshots updated (via script)
        ↓
   next /route call reads fresh avg_reward, drift from DB
```

RLHF comment parsing is deterministic keyword matching — no external API calls.
Comments are parsed into `parsed_features` (sentiment, topics, issue flags) and the
`computedReward` scalar is written back to `routing_events.reward` for the next routing
decision's historical performance blend.

---

## Database schema and migrations

Migrations are applied in order from `db/migrations/`. Each file is idempotent
(`CREATE TABLE IF NOT EXISTS`, `ADD COLUMN IF NOT EXISTS`).

| Migration | What it adds |
|---|---|
| `001_init.sql` | Core tables: `generations`, `routing_decisions`, `generation_status_events`, `provider_requests`, `generation_feedback`, `model_registry`, `routing_policies` |
| `002` | `started_at` on `generations` |
| `003` | Feedback dedup constraint |
| `004` | Status events index |
| `005` | `generation_outbox` (outbox pattern for Redis enqueue) |
| `006` | `policy_used` on `routing_decisions` |
| `007` | Cost/latency baseline columns on `model_registry` |
| `008` | `routing_events` table — one row per `/route` call |
| `009` | `routing_feedback` table — RLHF signals + computed reward |
| `010` | `model_performance_snapshots` — periodic aggregated stats |
| `011` | Adaptive metadata columns on `routing_decisions` |

---

## API endpoints

### Generation API (`api-go`, `:8080`)

| Method | Path | Description |
|---|---|---|
| `POST` | `/v1/generations` | Create generation; calls router, enqueues job |
| `GET` | `/v1/generations` | List generations (`?status=&limit=`) |
| `GET` | `/v1/generations/status` | Grouped status counts |
| `GET` | `/v1/generations/{id}` | Single generation with events |
| `POST` | `/v1/generations/{id}/feedback` | Submit 1–5 star quality scores |
| `POST` | `/v1/routing/recommend` | Get a model recommendation without creating a generation |
| `POST` | `/v1/routing/feedback` | Submit RLHF outcome signals; computes and stores reward |
| `GET` | `/health` | Health check |

### Router API (`router-rust`, `:8081`)

| Method | Path | Description |
|---|---|---|
| `POST` | `/route` | Select model for a request (called by api-go) |
| `GET` | `/health` | Health check |

Full schemas: `docs/contracts/generation-api.md`, `docs/contracts/router-api.md`,
`docs/contracts/adaptive-routing-api.md`.

---

## Environment variables

Copy the example file and adjust as needed:

```bash
cp .env.example .env
```

### Core

| Variable | Default | Service | Description |
|---|---|---|---|
| `DATABASE_URL` | — | all | Postgres connection string |
| `REDIS_ADDR` | `localhost:6379` | api-go, worker-rust | Redis host:port |
| `REDIS_PASSWORD` | — | api-go, worker-rust | Redis AUTH password |
| `API_PORT` | `8080` | api-go | Listen port |
| `ROUTER_PORT` | `8081` | router-rust | Listen port |
| `WORKER_PORT` | `8082` | worker-rust | Health listen port |
| `ROUTER_URL` | `http://localhost:8081` | api-go | Router base URL |
| `ROUTER_TIMEOUT_MS` | `5000` | api-go | Per-request router timeout |
| `GENERATION_QUEUE_NAME` | `generation_jobs` | api-go, worker-rust | Redis list name |
| `RELIABILITY_FLOOR` | `0.75` | router-rust | Min reliability to pass hard filter |
| `DEMO_USER_ID` | `11111111-…` | api-go | Fixed user UUID for demo mode |

### Worker

| Variable | Default | Description |
|---|---|---|
| `WORKER_MAX_RETRIES` | `2` | Max provider retries before marking `failed` |
| `WORKER_POLL_INTERVAL_MS` | `500` | Redis BRPOP timeout |
| `REAPER_INTERVAL_SECONDS` | `60` | How often the reaper checks for stuck jobs |
| `RUNNING_TIMEOUT_SECONDS` | `300` | Max time a job may stay `running` |
| `OUTBOX_POLL_INTERVAL_SECONDS` | `3` | Outbox pump cadence |
| `MOCK_OUTPUT_BASE_URL` | `https://example.com/mock` | Prefix for mock video URLs |

### Adaptive routing (router-rust)

| Variable | Default | Range | Description |
|---|---|---|---|
| `GLACIER_ADAPTIVE_ROUTING_ENABLED` | `true` | `true`/`false` | Master switch for adaptive routing |
| `GLACIER_ROUTING_POLICY` | `ucb` | `ucb`, `epsilon_greedy`, `thompson_sampling`, `static` | Bandit policy to use |
| `GLACIER_EPSILON` | `0.10` | 0–1 | Base exploration rate for ε-greedy |
| `GLACIER_UCB_BETA` | `0.25` | ≥ 0 | UCB exploration weight (β) |
| `GLACIER_BETA_MIN` | `0.02` | ≥ 0 | Minimum effective β after drift adjustment |
| `GLACIER_BETA_MAX` | `1.50` | ≥ 0 | Maximum effective β after drift adjustment |
| `GLACIER_EPSILON_MIN` | `0.01` | 0–1 | Minimum effective ε after drift adjustment |
| `GLACIER_EPSILON_MAX` | `0.40` | 0–1 | Maximum effective ε after drift adjustment |
| `GLACIER_DRIFT_RHO` | `0.20` | 0–1 | How strongly drift raises ε/β (`effective = base + ρ × drift_score`) |

### Disabling adaptive routing

Set `GLACIER_ADAPTIVE_ROUTING_ENABLED=false` in the router-rust environment. The router
falls back to `static_weighted_score` (identical to the pre-adaptive behaviour): hard
filters → weighted sum → tie-break by reliability, cost, latency, slug. No bandit,
no uncertainty, no drift — the `adaptive` block is absent from the `/route` response.

To use static routing without setting the flag, set `GLACIER_ROUTING_POLICY=static`.

---

## Prerequisites

- PostgreSQL 16+
- Redis 7+
- Go 1.22+
- Rust toolchain (`cargo`)

macOS (Homebrew):

```bash
brew install postgresql@16 redis go rustup-init
rustup-init -y
source "$HOME/.cargo/env"
```

---

## Setup (local, no Docker)

**Start services:**

```bash
brew services start postgresql@16
brew services start redis
```

**Create role and database:**

```bash
psql -d postgres -c "CREATE ROLE glacier WITH LOGIN PASSWORD 'glacier';" || true
psql -d postgres -c "CREATE DATABASE glacier OWNER glacier;" || true
```

**Apply all migrations and seed:**

```bash
make migrate-local
```

This applies all 11 migrations (`001`–`011`) and seeds `model_registry` and
`routing_policies`.

**Seed adaptive history (optional):**

Generates synthetic `routing_events` + `routing_feedback` rows so the reward/drift
pipeline has data to read:

```bash
make seed-history N=200          # default N=80
```

**Compute performance snapshots (optional):**

Aggregates feedback into `model_performance_snapshots` for the router's historical
performance blend:

```bash
make snapshots-local             # last 24h by default
make snapshots-local WINDOW_HOURS=48
```

---

## Setup with Docker

```bash
make up
make migrate
make logs
```

---

## Run services locally

Run each in a separate terminal from the repo root.

**Router:**

```bash
cd apps/router-rust
cargo run
```

**API:**

```bash
cd apps/api-go
go run ./cmd/api
```

**Worker:**

```bash
cd apps/worker-rust
cargo run
```

**Frontend demo (Phase 2):**

```bash
cd apps/web
npm install
npm run dev        # http://localhost:3000
```

---

## Health checks

```bash
curl -s http://localhost:8081/health   # router-rust
curl -s http://localhost:8080/health   # api-go
curl -s http://localhost:8082/health   # worker-rust
```

---

## End-to-end demo

**Create a generation:**

```bash
curl -s -X POST http://localhost:8080/v1/generations \
  -H "Content-Type: application/json" \
  -d '{
    "project_id":"22222222-2222-2222-2222-222222222222",
    "prompt":"Cinematic product shot of a black sneaker in rain, slow motion",
    "intent":"product_ad",
    "priority":"balanced",
    "duration_seconds":5,
    "aspect_ratio":"9:16",
    "budget_limit_cents":150,
    "idempotency_key":"demo-e2e-1"
  }'
```

**Get a model recommendation without creating a generation:**

```bash
curl -s -X POST http://localhost:8080/v1/routing/recommend \
  -H "Content-Type: application/json" \
  -d '{
    "prompt":"Cinematic product shot of a black sneaker in rain",
    "use_case":"product_ad",
    "duration_seconds":5,
    "aspect_ratio":"9:16",
    "input_type":"text"
  }'
```

**Submit routing feedback (RLHF):**

```bash
# Use the request_id from the routing_events row (logged or returned by /recommend)
curl -s -X POST http://localhost:8080/v1/routing/feedback \
  -H "Content-Type: application/json" \
  -d '{
    "request_id":"<request_id>",
    "rlhf_score":0.85,
    "rlhf_label":"thumbs_up",
    "rlhf_comment":"Great cinematic quality, smooth motion",
    "latency_ms":72000,
    "actual_cost_usd":1.42,
    "provider_error":false
  }'
```

**List and inspect generations:**

```bash
curl -s "http://localhost:8080/v1/generations?status=succeeded&limit=20"
curl -s http://localhost:8080/v1/generations/<generation_id>
curl -s http://localhost:8080/v1/generations/status
```

**Submit generation-level feedback (quality scores):**

```bash
curl -s -X POST http://localhost:8080/v1/generations/<generation_id>/feedback \
  -H "Content-Type: application/json" \
  -d '{
    "visual_quality_score":5,
    "prompt_following_score":4,
    "motion_score":4,
    "usefulness_score":5,
    "would_use_again":true,
    "text_feedback":"Great output, slight darkness in background"
  }'
```

---

## Running tests

**Rust (router + worker):**

```bash
cargo test --workspace                          # all tests
cargo test -p router-rust                       # router only
cargo test -p router-rust reward                # tests matching "reward"
cargo test -p router-rust drift                 # drift module tests
cargo fmt --check                               # format check
```

**Go (api-go):**

```bash
cd apps/api-go
go test ./...                                   # all tests
go test -run TestComputeRoutingReward ./cmd/api # single test by name
go test -run TestValidateCreateGeneration ./cmd/api
```

**Frontend (type check):**

```bash
cd apps/web
npm run lint      # tsc --noEmit
npm run build     # full production build
```

---

## Gotchas

- **Mock failure trigger**: if the prompt contains `fail` (case-insensitive), the worker
  forces a provider failure. `failsafe` also triggers this — use `safe-fail` or similar
  if you need both words.
- **Idempotency**: the same `idempotency_key` returns the original generation row without
  calling the router again.
- **Adaptive routing defaults on**: `GLACIER_ADAPTIVE_ROUTING_ENABLED` defaults to `true`.
  Set it to `false` to revert to static weighted-score routing.
- **Queue visibility**: `redis-cli LLEN generation_jobs`
- **Outbox safety**: if Redis push fails during generation creation, the API still returns
  `201 queued`; the worker's outbox pump retries every 3 seconds.
- **Policy fallback**: an unknown `GLACIER_ROUTING_POLICY` value falls back to `ucb`, not
  `static`. Use `static` or `none` explicitly to disable bandit selection.

---

## API contracts

- Generation API: `docs/contracts/generation-api.md`
- Router API: `docs/contracts/router-api.md`
- Adaptive routing (recommend + feedback + schemas): `docs/contracts/adaptive-routing-api.md`

---

## Glacier RLHF Routing MVP

A local-first, $0-budget prototype of the closed feedback loop that picks the
best video-generation model per prompt and gets better as users give thumbs and
ratings. The CLI binary lives at `target/debug/glacier` (built from
`rlhf-cli-rust/`) and the workers it drives live in `workers/python/`. SQLite
plus JSONL on the local filesystem are the only storage layers.

### What this MVP does

Glacier closes a five-stage loop: a prompt comes in, the router scores the
hand-curated catalog of model archetypes against the prompt's use case and the
operator's cost mode, the chosen model produces a mock generation, the user (and
later an operator) leaves feedback, that feedback rolls into a composite reward,
and the reward updates the per-(model, use_case) routing priors that the next
recommendation reads.

Two routing paths coexist in the same binary. The **v1** path is SQLite-backed,
uses UCB1 with a drift window, and runs end-to-end without any input flags. It
is the regression gate (`make glacier-smoke`). The **v2** path is JSONL-backed,
computes an 8-axis composite reward, and ranks models with a cost-mode aware
score (`premium` vs `cheapest`). v2 is the demo-canonical path: every demo
target below threads JSONL through `score-rewards` then `update-routing-stats`
then `recommend`. The v1 SQLite path stays wired up so the smoke harness keeps
catching regressions in the legacy code path while the demo flows through v2.

### What is mocked

- Video generation: every run writes a `mock://<model>/<prompt>.mp4` URL placeholder. No provider is called.
- Provider costs, latencies, quality, reliability: sampled from a hand-curated catalog of 6 model archetypes.
- User and operator feedback in the seed dataset: deterministic, hand-distributed across ratings, thumbs, tags, and approval flags.
- The reward "model" is a deterministic 8-axis weighted formula, not a learned reward head.
- Use-case and intent classifiers are keyword rule sets, not trained classifiers.

### What is not implemented yet

- Real provider integrations (Runway, Pika, Luma, Kling, OSS) — calls are not made.
- Online learning loop hitting real feedback events from real users.
- Learned reward model (DPO / Bradley-Terry over labeled pairs).
- Trained use-case and intent classifiers replacing the keyword rules.
- A persistent experiment tracker pinning (seed, cost_mode, formula version) tuples.
- Frontend integration: `apps/web/rlhf-demo` still uses client-side mocks, not the live `glacier recommend` JSON.

### How to run locally

Prereqs: Rust toolchain (`cargo`), Python 3.11. No Postgres, no Redis, no
Docker, no paid APIs.

One-shot setup plus full demo:

```
make setup
make demo
make dashboard       # then visit http://localhost:8501
```

Selective targets — each runs exactly one stage of the loop:

```
make seed            # just the seed
make validate        # just JSONL contract validation
make score           # just the v2 reward worker
make routing         # just the v2 aggregator
make recommend       # two example recommends (premium + cheapest)
make report          # regenerate data/reports/glacier_routing_report.md
make test            # all rust + python tests
```

### Expected output

After `make demo`, the seed dataset lands at `data/glacier/seed/` (50 prompts,
6 models, 135 mock runs, 113 feedback rows), the v2 composite rewards are
written to `/tmp/glacier-v2-scores.jsonl`, the per-(model, use_case) routing
priors are written to `/tmp/glacier-v2-stats.jsonl`, and a freshly-generated
markdown leaderboard lands at `data/reports/glacier_routing_report.md`. Two
`recommend` calls print a ranked top-3 with explanation strings — one for
premium mode, one for cheapest mode — demonstrating that the same routing prior
yields different picks under different cost modes.

**Test counts** (from the latest verifier run):

- Rust lib: 278/278 pass
- Python `workers.python.test_score_rewards`: 10/10 (reward worker)
- Python `workers.python.test_aggregate_routing_stats`: 17/17 (routing aggregator)
- Schema validation: 100+ tests (lives within the Rust lib count above; the canonical schemas at `rlhf-cli-rust/src/glacier/schemas/` each have validate + round-trip tests)
- CLI command dispatch: covered by the per-command unit test blocks in `rlhf-cli-rust/src/glacier/*.rs`
- Recommendation: 7 v2 tests in `rlhf-cli-rust/src/glacier/recommend.rs`
- Routing stats v2 aggregation: 17 Python tests in `workers/python/test_aggregate_routing_stats.py`

### How this maps to future RLHF/SFT/DPO work

- Replace keyword classifiers with small learned models.
- Replace the deterministic 8-axis heuristic with a learned reward model (DPO over labeled pairs, BT-style scoring).
- Wire a real online-learning loop against real video providers behind a feature flag.
- Connect the dashboard recommend panel into `apps/web/rlhf-demo`.
- Add experiment tracking that pins (seed, cost_mode, formula version) tuples for real A/B comparisons.

See `data/reports/glacier_routing_report.md` for the latest live report and `docs/GLACIER_PITCH_FLOW.md` for the demo narrative.
