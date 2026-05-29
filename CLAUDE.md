# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Repo shape

This repo holds **three coexisting layers** in one tree:

- **Phase 1 backend** — a video-generation orchestration platform: `apps/api-go` (Go, chi/pgx/go-redis), `apps/router-rust` (Rust Axum + sqlx), `apps/worker-rust` (Rust Axum + sqlx + Redis), Postgres + Redis. Real services, real DB, real queue.
- **Phase 2 frontend** — `apps/web` (Next.js 16 + React 19 + TS, Vercel-deployable). A standalone VC demo with **no backend calls** — all routing logic runs client-side against static mock data.
- **RLHF Python layer** — `rlhf/` (FastAPI + PyTorch, CPU-only) is a reward-model service the Rust router calls per `/route` decision to blend a learned `predicted_reward` into its bandit score. `rlhf/use_cases/customer_support/` is a separate end-to-end SFT + DPO pipeline for a small open LLM — unrelated to video routing, shares only the venv.
- **RLHF control plane** — `rlhf-cli-rust/` is a Rust workspace member producing the `rlhf` binary; `rlhf/workers/` is the standardized Python worker layer it drives. SQLite at `state/glacier.db` is the single source of truth for runs/jobs/metrics; per-run artifacts live under `artifacts/runs/<ulid>/`. This is the local-first, $0-budget infra layer — see `docs/RLHF_CLI_DEMO.md` for the cold-start walk-through.

Treat the layers as independent unless the user says otherwise. `AGENTS.md` is the source of truth for Phase 2 product focus and rules; the current product priority is the Phase 2 demo. Do not introduce backend dependencies, paid APIs, or real model calls into `apps/web`.

For the VC narrative, the **RLHF story is the visible UI→backend→next-recommendation loop, not internal training**. The training pipeline in `rlhf/` is real, but pitch and demo work should emphasize the closed feedback loop in the product, not the model internals.

The Rust workspace at the repo root (`Cargo.toml`) only includes the two Rust crates — Go, the web app, and the Python layer are independent.

## Big-picture flow (Phase 1)

```
Client → api-go (:8080) → router-rust (:8081) → Postgres
                              ↓ (per /route)
                          rlhf server (:8090, FastAPI) → reward_head.pkl
              ↓
     generation_outbox (Postgres) → Redis list (generation_jobs)
              ↓
         worker-rust (:8082) → Postgres
```

The router is the **optimizer**. Every `/route` call runs: feature extraction → hard filters → static weighted score → reward prediction adjustments (blended with the rlhf server's `predicted_reward` when reachable) → uncertainty estimation → bandit selection (UCB / ε-greedy / Thompson / static) → drift-adjusted exploration → deterministic explanation string. See README "Adaptive Routing MVP" for the full formulas and env-var tuning knobs (`GLACIER_ROUTING_POLICY`, `GLACIER_EPSILON`, `GLACIER_UCB_BETA`, `GLACIER_DRIFT_RHO`, etc.).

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

**Docker**:

```bash
make docker-up          # builds + starts rlhf-worker, rlhf-reward (:8090), rlhf-dashboard (:8502)
make docker-logs        # tail -f all services
make docker-down        # stop everything
make docker-shell       # bash inside the same image with all mounts (for ad-hoc CLI)
make docker-run-task TASK="eval run --config configs/experiments/eval-smoke.yaml"

# Phase 1 stack (Postgres + Redis + Go API + Rust router):
docker compose --profile phase1 up
# Optional Ollama backend (alongside the MVP):
docker compose --profile gen up

# Legacy direct compose targets:
make up | make migrate | make logs | make down   # equivalent to --profile phase1
```

**RLHF control plane** (Rust CLI + Python workers, SQLite-backed):

```bash
make cli-build          # builds target/debug/rlhf
make cli-init           # creates state/glacier.db + artifacts/ tree
make cli-smoke          # heuristic eval end-to-end (no heavy deps required)

target/debug/rlhf data   { ingest | split | list | show | bump | label | status
                          | import-responses | import-labels | export }
target/debug/rlhf train  { sft | dpo | reward }   --config <yaml>  [--queue --lane …]
target/debug/rlhf eval   { run | report }
target/debug/rlhf serve  { reward | online | dashboard }  # uvicorn / online_update / streamlit
target/debug/rlhf run    { list | show | logs | cancel | retry | resume | gc }
target/debug/rlhf model  { tag | list | show | approve | reject | deploy | rollback | retire }
target/debug/rlhf report { leaderboard | run | html }
target/debug/rlhf experiment { list | show | compare | summary | failures }
target/debug/rlhf worker --lane gpu0               # long-lived job runner
./scripts/backup.sh                                # sqlite hot-copy + restic
```

The CLI is the *only* writer to SQLite. Python workers communicate by appending
events to `<artifact_dir>/events.jsonl`; the CLI tails into `events` + `metrics`
tables. See `docs/RLHF_CLI_DEMO.md` for the full walk-through.

**RLHF reward-model service** (FastAPI on :8090, called by router-rust per `/route`):

```bash
# One-time: python3 -m venv rlhf/.venv && source rlhf/.venv/bin/activate
#           pip install --index-url https://download.pytorch.org/whl/cpu torch
#           pip install -r rlhf/requirements.txt

make rlhf-bootstrap     # gen synthetic prefs + train reward_head.pkl (one-time)
make rlhf-serve         # uvicorn rlhf.server:app --port 8090 — router calls /score
make rlhf-online        # long-lived: polls routing_feedback, SGD step, /reload server
make rlhf-eval          # holdout accuracy + use-case top-1 hit rate
```

**Customer-support SFT + DPO pipeline** (`rlhf/use_cases/customer_support/`, orchestrated via `pipeline.py` + `config.yaml`, shares the `rlhf/.venv`):

```bash
make cs-pipeline        # end-to-end: generate → export → sft → dpo → eval
make cs-generate        # generate candidate responses from starter prompts
make cs-label           # streamlit labeler — pick chosen/rejected per prompt
make cs-export          # turn labels into SFT/DPO jsonl
make cs-sft             # supervised fine-tune of a small open LLM (Qwen2.5-1.5B or similar)
make cs-dpo             # DPO from preference pairs
make cs-eval            # held-out eval
make cs-pairwise        # streamlit side-by-side eval viewer
```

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
- **rlhf server is optional at runtime**: if `:8090` is unreachable, the router falls back to its built-in reward-prediction adjustments. Don't add a hard dependency. The `rlhf-online` updater hot-reloads the FastAPI process via `POST /reload` — restarting the server manually drops the in-memory model state until the next reload.
- **Two distinct RLHF projects, do not conflate**: `rlhf/` is the video-routing reward head (sentence-transformer + tiny MLP, DPO loss over model-choice preferences). `rlhf/use_cases/customer_support/` is an SFT + DPO fine-tune of a small open LLM over text replies — different data shape, different model, different goals.
- **CLI/SQLite contract**: only `rlhf-cli-rust` writes to `state/glacier.db`. Python workers must not. They append JSON-per-line events to `<artifact_dir>/events.jsonl`; the Rust side tails them into `events` and `metrics` tables. Reserved event keys are `ts` and `kind` — payload keys may not collide.
- **Training workers degrade gracefully**: `rlhf/workers/{sft,dpo,reward}.py` lazy-import `torch/transformers/trl/peft/datasets`. If those aren't in `rlhf/.venv`, the worker emits an `end` event with `status=skipped` and exits 0 — the run row resolves cleanly and the lifecycle is testable without the heavy install. Don't make these imports top-level.
- **Run id is a ULID, never a UUID**: sortable, copy-pasteable, prefix-resolvable via `crate::cmd::run::resolve_id`. All `run show|logs|cancel|tag` commands accept short prefixes.
- **`run gc` only deletes untagged runs** and their parents-of-tagged are also protected. To make a run survive gc, `rlhf model tag <run_id> <name>` — that's the only stable promotion mechanism.
- **Responses + labels live in SQLite, not files.** `data import-responses` reads `{prompt_id, prompt, candidates:[{id, text, model_id?}]}` JSONL; `data import-labels` reads `{prompt_id, prompt, chosen, rejected}` and resolves chosen/rejected text → response ids by exact `(prompt_id, text)` match. Files become rows; queries use SQL. The Streamlit labeler still writes a JSONL — run `import-labels` after to make those queryable.
- **Uniqueness on responses** is `(prompt_id, candidate_id, model_id)`. Re-importing the same candidates file is idempotent; duplicates are skipped (count printed).
- **`data export` is the bridge from labels → training data.** It runs `workers/export.py` (no heavy deps), writes `sft.jsonl`, `dpo.jsonl`, and `eval.jsonl` into the run dir, and with `--register-as <prefix>` auto-registers them as `<prefix>-sft@v1`, `<prefix>-dpo@v1`, and `<prefix>-eval@v1` datasets. Use `source: jsonl` in the export config to bypass SQLite and read a labels JSONL directly.
- **Labels carry reviewer intent, not just preferences.** Each row records `chosen` + `rejected` (the pair), plus `reason` (free-text), `category` (failure taxonomy: hallucination, off_topic, refusal, tone, format, safety, instruction_follow, other), `ideal_response` (editable golden — overrides `chosen` for SFT export when set), and `usage` (`training` | `eval` | `skip`). Schema migrations are idempotent `ALTER TABLE ADD COLUMN` driven from `db.rs::apply_migrations` — safe to run on existing DBs.
- **`rlhf data label` is the Streamlit reviewer UI** (`rlhf/workers/label_app.py`). The labeler writes a JSONL; `rlhf data import-labels --from <path>` brings those rows (including all the new fields) into SQLite. `usage='skip'` rows are recorded so the labeler doesn't re-show them but are excluded from every export.
- **`datasets` is the canonical registry; the filesystem is just where rows point.** Every dataset row carries: `name`, `version`, `path`, `sha256`, `row_count`, `schema` (kind), `schema_version`, `split` (`train`/`val`/`test`/null), `source` (free-form upstream pointer), `notes`, `parent_name`+`parent_version` (lineage), `registered_at`. SQLite name+version is unique; re-ingest upserts.
- **`data ingest` validates against the schema registry.** Built-in schemas (`rlhf-cli-rust/src/schemas.rs`): `prompt`, `prompt-response`, `candidates`, `pairwise`, `sft`, `eval`, `outputs`. `--validate strict` rejects on the first invalid row; `--validate lax` (default) prints a warning and continues. Unknown schemas are passed through in lax mode and rejected in strict mode — keep this back-compat for ad-hoc JSONL.
- **CSV inputs are auto-detected** (`.csv` / `.tsv`) and converted to JSONL during ingest. The recorded `sha256` is the canonical JSONL hash, not the original CSV — that's so the Python `verify_hash=True` path always matches.
- **`data split` registers train/val/test as datasets** with `split` populated and `parent_name`/`parent_version` pointing back at the source. Files stay in `data/splits/<name>-<version>/{train,val,test}.jsonl`; the registry rows point at those paths in-place (no copy).
- **`data show <name> [--version v]`** walks the lineage chain upward (up to 10 hops). `data bump <name>` prints the next `vN+1` for that name without modifying anything — pipe into `--version $(rlhf data bump foo)`.
- **Python workers read the registry via `rlhf/workers/datasets.py`.** `open_dataset(name_or_spec, version=None, verify_hash=True)` returns `list[dict]`; `lookup(...)` returns a `DatasetInfo` dataclass with path/sha/parent/split/source/notes. The Rust ingest and the Python hash use the same line-by-line + trailing `\n` convention, so `verify_hash=True` catches files that drifted under the registry.
- **Job state machine**: `queued → running → done|failed|cancelled`. Auto-retry from the daemon re-enqueues as a *new* run (status=queued) linked via `parent_run_id`, so the chain is always visible in `run show` and the leaderboard. `--max-retries N` on `train sft|dpo|reward --queue` and `eval run --queue` controls the retry budget; foreground (`--queue` absent) ignores it.
- **`rlhf run retry <id>` clones a run** (kind + config + spec + lane) and enqueues the new attempt with `parent_run_id` pointing back. `rlhf run resume <id>` does the same but only for `sft`/`dpo` (rejects others) — it appends `--resume-from <parent>/checkpoints` to the worker's args, replacing any pre-existing value. SFT/DPO workers pass this to `trainer.train(resume_from_checkpoint=…)`.
- **Reaper** runs on every `rlhf worker --lane <name>` poll: `running` jobs whose `last_heartbeat` is older than `--stale-after-seconds` (default 60) get marked `failed` with `note='REAPED: stale heartbeat'`. Catches daemon crashes that left jobs orphaned. Pass `--stale-after-seconds 0` to disable for tests.
- **Upgrade path beyond SQLite**: the queue is one transactional SELECT/UPDATE on `jobs` (`claim → run → reap`) and one heartbeat write per poll. If/when concurrency outgrows SQLite (≥ 2 daemons hammering, or jobs spanning machines), the swap is: replace `runs::enqueue` + `launcher::run_one_queued` with a Redis stream (RPOPLPUSH + heartbeat key) or Celery/Ray. Worker-script contract stays identical (`python -m rlhf.workers.<task> --run-id … --config … --artifact-dir … [extra …]`), so workers don't need to change.
- **Experiment tracking is built on joins, not a separate table.** A "training experiment" is a `runs` row with `kind in ('sft','dpo','reward')` plus its joins: `hyperparams` (auto-flattened from the snapshotted config at run create, dot-notation for nested keys), child `eval` runs via `parent_run_id`, `models.tag` via `models.run_id`, and `events` of `kind='failure'` for inspection. `rlhf experiment {list|show|compare|summary|failures}` is the read-only surface — no extra writer contract. Don't add an `experiments` table; the joins are the source of truth.
- **`runs.git_commit` is captured best-effort on `runs::create`** via `git rev-parse --short=12 HEAD` + a `-dirty` suffix when the working tree has uncommitted changes. None of this is fatal — if git isn't available or this isn't a checkout, the field stays NULL.
- **Workers record failure examples via `em.failure(prompt, output, reason, **meta)`** (Python). These land as `kind='failure'` events in the `events` table; query via `rlhf experiment failures <run_id>`. The eval worker already calls `em.failure(...)` on every incorrect heuristic prediction.
- **Data durability** (your "how to avoid losing results"): `scripts/backup.sh` does a SQLite `.backup` hot-copy into `state/backups/glacier_YYYYMMDD.db` (last 30 kept) and a `restic` snapshot of `artifacts/` + `data/` + `state/` when `RESTIC_REPOSITORY` is set. Wire into `launchd`/`cron` daily. The SQLite catalog + the run-scoped artifact dir is the unit of restore.
- **Model registry is `models` table + `artifacts/models/` symlinks.** `rlhf model tag <run_id> <tag>` auto-populates `model_type` (from `runs.kind`), `adapter_path` (the run's `checkpoints/` dir), and the per-tag symlink. Default state: `approval_status='unreviewed'`, `deployment_status='staged'`. Workflow: `tag → approve → deploy`. `deploy` requires `approval_status='approved'` and atomically rotates `artifacts/models/active` to point at the new tag's checkpoints via `rename(2)` on a temp symlink — readers always see one consistent target. Previous active becomes `retired` and is recorded as `rollback_parent` on the new active; one-step `rlhf model rollback` reverses it. `model show <tag>` walks lineage via `runs.parent_run_id` and lists child eval scores.
- **Approval / deployment state machines** (no other transitions allowed): `approval: unreviewed → approved | rejected`; `deployment: staged → active → retired`. `rlhf model deploy <tag>` and `rlhf model rollback` are the only commands that touch `deployment_status='active'`. Always exactly one or zero active rows.
- **Python registers via subprocess shell-out**, not direct SQLite writes — `from rlhf.workers.registry import register_model, approve_model, deploy_model`. Resolves the binary via `$RLHF_CLI`, then `target/debug/rlhf`, then `target/release/rlhf`, then `$PATH`. Non-zero exits raise `RuntimeError` — workers should let those propagate, never swallow them.
- **Streamlit dashboard at `rlhf serve dashboard` (`:8502`)** — read-only view over `state/glacier.db`. Five pages in `rlhf/workers/dashboard.py`: Leaderboard (eval table + accuracy-over-time), Experiments (pick up to 4 training runs, diff hyperparams + plot metric trajectories), Failures (browse `kind='failure'` events filtered by category/use_case + bar chart), Models (registry view with active model highlighted), Compare runs (join two evals' step events on `eval_id`, surface improved / worsened / regression cases), Export (one-click markdown or HTML download via shell-out to `rlhf report`). The dashboard **never writes** — for state changes use the CLI.
- **Metric-name conventions** the dashboard auto-renders: `holdout_accuracy`, `top1_hit_rate`, `policy_compliance`, `hallucination_score`, `win_rate`, `train_loss`, `eval_loss`. Future workers that emit any of these names get charted automatically — no dashboard change needed. Keep names lowercase + snake_case so the join on `metrics.name` is stable.
- **HTML report export**: `rlhf report html --kind leaderboard --last N [--out path]` and `--kind run --id <id>` use `pulldown-cmark` to render the same markdown the `report` subcommand emits. Inline CSS, no JS, single file. The dashboard Export page just shells out to this command and surfaces a download button.
- **Containerization** lives in `Dockerfile.rlhf` (multi-stage: `rust:1.78-bookworm` builds the `rlhf` binary; `python:3.11-slim-bookworm` runtime gets the binary plus a CPU torch wheel, `rlhf/requirements.txt`, `rlhf/use_cases/customer_support/requirements.txt`, streamlit, pandas, sqlite3). **One image, multiple services** in `docker-compose.yml`: `rlhf-worker` (daemon), `rlhf-reward` (FastAPI on :8090), `rlhf-dashboard` (Streamlit on :8502) — all share the same `glacier/rlhf:dev` image with different `command:`. The Phase 1 services (postgres/redis/router-rust/api-go/db-init) moved behind a `phase1` compose profile so `docker compose up` brings up the RLHF MVP only by default.
- **Volume strategy** (in compose): `state/` → named volume `rlhf_state` so SQLite survives `compose down`; `artifacts/`, `data/`, `configs/`, `rlhf/models/` are bind-mounted from the host for `ls`-friendly inspection; `~/.cache/huggingface` → named volume `hf_cache` so HF model downloads survive container life. The SQLite "only Rust writes" contract still holds inside the container — all services share `/app/state/glacier.db`, but only `rlhf-worker` and direct CLI invocations call `runs::create`/`enqueue`/etc.
- **GPU upgrade path** (single Dockerfile change): swap `python:3.11-slim-bookworm` for `nvidia/cuda:12.1.1-runtime-ubuntu22.04` + install Python 3.11, replace the CPU torch wheel (`--index-url …whl/cpu`) with the matching CUDA wheel (`--index-url …whl/cu121`), and add `deploy: { resources: { reservations: { devices: [{ driver: nvidia, count: all, capabilities: [gpu] }] } } }` to the worker service. No app code changes — the workers' `device_map='auto'`/MPS detection already covers it.
- **Common Docker gotchas (Rust + Python ML)**: (1) build cargo with a `--mount=type=cache` BuildKit cache or it recompiles every layer change; (2) install torch CPU/CUDA wheels via `--index-url` *separately* from other deps or they leak through to everything else; (3) on Apple Silicon, set `--platform linux/amd64` when building images destined for cloud x86_64 GPUs; (4) bind-mounted SQLite on macOS has spotty fsync — keep it in a *named* volume (`rlhf_state`) in compose, not a bind mount; (5) Streamlit needs `--server.headless true` in containers (already set in `serve dashboard`); (6) the build context gets huge fast — keep `.dockerignore` aggressive (excludes `target/`, `.venv`, `artifacts/runs/`, `data/raw/`, etc.).

## Source-file map (where to look first)

You can grep, but these are the entry points that don't show up by name in the README:

**`apps/router-rust/src/`** — every file owns one stage of the `/route` pipeline. `main.rs` is the Axum server + `/route` handler that wires the stages together. `features.rs` extracts use case / aspect ratio / input type / budget from the request. `reward.rs` is the static-weighted score + reward-prediction adjustments + (optional) blend with the rlhf server's `predicted_reward`. `drift.rs` computes the 1h-recent vs 1–2h-baseline drift score over `routing_feedback`. `explain.rs` renders the deterministic operator explanation string. `types.rs` is the shared request/response shapes. Bandit policy selection (UCB / ε-greedy / Thompson / static) lives in `main.rs` alongside the handler.

**`apps/api-go/cmd/api/`** — single package, four files. `main.go` is routes, handlers, validation, outbox write. `router_client.go` is the HTTP client for router-rust (`/route` with timeout + fallback). `routing_feedback.go` is `POST /v1/routing/feedback`: parses `rlhf_comment` deterministically, computes the `0.60·rlhf + 0.20·latency + 0.20·cost` composite, writes `routing_feedback`, updates `routing_events.reward`. `*_test.go` are the canonical tests for the reward formula and request validation.

**`apps/worker-rust/src/main.rs`** — one file: BRPOP loop on `generation_jobs`, status-event writer, mock provider with the `fail` substring trigger, reaper for stale `running` rows, outbox pump.

**`rlhf-cli-rust/src/`** — `main.rs` parses subcommands and dispatches into `cmd/<verb>.rs`. One file per CLI verb: `cmd/data.rs`, `cmd/train.rs`, `cmd/eval.rs`, `cmd/serve.rs`, `cmd/run.rs`, `cmd/model.rs`, `cmd/report.rs`, `cmd/experiment.rs`, `cmd/worker.rs`, `cmd/init.rs`. Shared infrastructure: `db.rs` (SQLite + migrations), `runs.rs` (run lifecycle, enqueue, claim, reap), `launcher.rs` (subprocess launch of Python workers + events.jsonl tail), `events.rs` (parse `<artifact_dir>/events.jsonl` into rows), `schemas.rs` (dataset schema registry), `paths.rs` (artifact dir layout).

**`rlhf/workers/`** — Python workers driven by the Rust CLI. One file per task: `sft.py`, `dpo.py`, `reward.py`, `eval.py`, `export.py`. `label_app.py` is the Streamlit reviewer. `dashboard.py` is the read-only Streamlit dashboard. `datasets.py` is `open_dataset(...)` / `lookup(...)` — the canonical Python read path against the dataset registry. `registry.py` is the subprocess shim that lets workers register/approve/deploy models via the Rust CLI. `common.py` is `EventEmitter` (`em.metric`, `em.failure`, `em.end(...)`) — the *only* sanctioned way for workers to write to `events.jsonl`.

**`rlhf/`** — the video-routing reward head service. `server.py` is FastAPI on :8090 (`/score`, `/reload`). `model.py` is the sentence-transformer + tiny MLP. `db.py` is the routing-feedback poll the `rlhf-online` updater uses. Note the directory shares a venv with `use_cases/customer_support/` but the two pipelines have nothing else in common.

**`rlhf/use_cases/customer_support/`** — orchestrated by `pipeline.py` against `config.yaml`. The per-stage docs (`GENERATION.md`, `LABELING.md`, `SFT.md`, `DPO.md`, `EVAL.md`, `SCHEMAS.md`, `PIPELINE.md`, `DEMO.md`) are the spec for that stage; read the relevant `.md` before changing the corresponding step.

**`configs/`** — `defaults.yaml` plus one experiment YAML per worker kind under `configs/experiments/`: `sft-v1.yaml`, `dpo-v1.yaml`, `reward-v1.yaml`, `export-v1.yaml`, `eval-smoke.yaml` (the heuristic eval used by `make cli-smoke`), `eval-fail.yaml` (used to exercise the failure-recording path). These are what `train …`/`eval …`/`data export …` consume via `--config`.

## Phase 2 frontend (`apps/web/`) — page layout

Next.js App Router under `src/app/`. Each route is a single `page.tsx`:

- `/` (`page.tsx`) — landing.
- `/ask-glacier` — primary "Ask Glacier" prompt → recommendation flow. (`/ask` also exists as a separate page; treat the unprefixed names as the older/duplicate variants.)
- `/model-intelligence` — Model Intelligence dashboard. (Sibling `/intelligence` route also exists.)
- `/model-battle` — side-by-side battle UI. (Sibling `/battle` route also exists.)
- `/leaderboard` — leaderboard view.
- `/rlhf-demo` — the visible UI→feedback→next-recommendation loop demo.
- `/api/glacier/...` — Next.js route handlers used by the client-side recommendation engine to stay self-contained on Vercel.

Logic and mock data live under `src/lib/`: `mock-data.ts` (deterministic catalog of models, scores, costs), `recommendation-engine.ts` + `recommendations.ts` (both present — confirm which a feature uses before editing), `api-client.ts` (talks to the local `/api/glacier/*` routes only — there are no calls to api-go, router-rust, or any external provider). UI primitives sit in `src/components/`.

**Duplicate route names** (`ask` vs `ask-glacier`, `intelligence` vs `model-intelligence`, `battle` vs `model-battle`) are real, not a typo — both trees ship today. Treat the long-form (`model-…`/`ask-glacier`) names as the demo-canonical ones per `AGENTS.md` "Required demo pages"; flag with the user before deleting either side.

**Demo-first constraints (from `AGENTS.md`)**: no calls to api-go, router-rust, real providers, or paid APIs. Mock-only, deterministic, Vercel-deployable. Don't refactor `apps/web` to talk to the Phase 1 backend unless the user asks.

## Project stage and emphasis

- **Stage 1 (local-first prototype) is complete.** Don't propose Postgres-as-default-for-RLHF, Redis, or k8s migrations for the `rlhf-cli-rust` / SQLite control plane unless the user explicitly opens a stage transition. The "Upgrade path beyond SQLite" gotcha above is a *future* swap, not a current task.
- **Shipped but unverified.** Several surfaces have been written end-to-end but not run end-to-end on a real workload. Before debugging a bug report, check whether the code path has *ever* been exercised — assume "shipped ≠ tested" and rerun the smoke (`make cli-smoke`, `cargo test --workspace`, `go test ./...`, `npm run lint`) on the affected surface first.
- **The RLHF pitch story is the closed UI→backend→next-recommendation loop, not the training internals.** When working on demo/pitch surfaces (`apps/web`, `/rlhf-demo`, scripted walkthroughs), keep the narrative on the *visible* feedback loop. The training pipeline in `rlhf/use_cases/customer_support/` is real but is not what the VC story leads with.

## Workflow rule for new work

Before implementing a new feature or fix, do a quick gap pass: grep the relevant app(s) for the symbol/route/table, read the existing handler or worker, and only then write the diff. The codebase has multiple half-overlapping layers (Phase 1 backend, Phase 2 demo, two RLHF projects, the Rust CLI control plane) — implementing without checking what already exists is the most common way to ship a duplicate or contradict a contract in `docs/contracts/`.
