# Glacier CLI — local-first video-routing RLHF loop

Local-first video-routing RLHF loop. Runs end-to-end on a laptop with no
Postgres, no Redis, no paid APIs.

This document is the cold-start walkthrough for the `glacier` binary
(`rlhf-cli-rust/src/bin/glacier.rs`). For the LLM-training control-plane CLI
(`rlhf` binary), see `docs/RLHF_CLI_DEMO.md`. The two binaries live in the same
crate but address different products — do not conflate.

## Architecture, in 30 seconds

- One Rust binary (`target/debug/glacier`) and two Python workers under
  `rlhf/workers/glacier/` (`mock_gen.py`, `score.py`).
- One SQLite file at `state/glacier.db`. Schema in `rlhf-cli-rust/src/db.rs::apply_migrations`.
- Five new tables: `prompts`, `mock_runs`, `feedback`, `model_priors`, `recommendations`.
- Per-run artifacts under `artifacts/glacier/runs/<ulid>/` (events.jsonl tail
  + worker stdout).
- Reports under `artifacts/glacier/reports/`.
- Only the Rust side writes to SQLite. Workers append JSON-per-line events;
  the Rust launcher tails them. Same contract as the `rlhf` binary.

## The 8-command flow

```bash
# 0. Build (one-time)
cargo build -p rlhf-cli-rust --bin glacier

# 1. Create schema + artifacts tree (idempotent)
target/debug/glacier init

# 2. Import the 12-prompt smoke fixture
target/debug/glacier import-prompts --from data/glacier/prompts-smoke.jsonl

# 3. Fan each prompt across the 5-model catalog (12 × 5 = 60 deterministic mock runs)
target/debug/glacier generate-mock-runs --all-prompts

# 4. Ingest 30 hand-crafted feedback rows referencing the mock_runs
target/debug/glacier ingest-feedback --from data/glacier/feedback-smoke.jsonl

# 5. Compose rewards: 0.60·rlhf + 0.20·(1-latency_norm) + 0.20·(1-cost_norm)
target/debug/glacier score-rewards

# 6. Roll mock_runs into per-(model, use_case) priors with 1h-recent / 1-2h-baseline drift
target/debug/glacier update-routing-stats --simulated-now 2026-05-21T18:00:00Z

# 7. Recommend: UCB + drift-boosted exploration, persists a row in `recommendations`
target/debug/glacier recommend \
    "A 9:16 product ad for sneakers under 15 seconds, dramatic lighting" \
    --use-case product_ad \
    --simulated-now 2026-05-21T18:00:00Z

# 8. Reports
target/debug/glacier report leaderboard
target/debug/glacier report html --out artifacts/glacier/reports/smoke.html
```

Re-running any step is a no-op against an already-populated DB. The
`(prompt_id, model_id)` UNIQUE on `mock_runs`, the `(run_id, source)` UNIQUE on
`feedback`, and the UPSERT on `model_priors` are what keep the loop idempotent.

## Tuning knobs

Two env vars steer the bandit and are read at every `recommend`:

| Var | Default | Meaning |
| --- | ---: | --- |
| `GLACIER_UCB_BETA`   | `0.25` | UCB1 exploration weight. Larger → favors under-explored models. |
| `GLACIER_DRIFT_RHO`  | `0.20` | Drift-driven exploration boost: `effective_beta = β · (1 + ρ · drift_score)`. |

**Why the smoke script pins β = 0.10.** With the default β = 0.25 and the
smoke fixture, the `product_ad` recommendation picks `replicate_animatrix`
over `fal_kling_video`: Animatrix has only one observation, so the UCB1
exploration bonus dominates the avg-reward gap. That is the correct math, not
a bug — it is the bandit doing exactly what it should given a thin prior. For
the demo we want the *intuitive* answer ("Kling for product ads"), so the
smoke script pins `GLACIER_UCB_BETA=0.10` to dampen exploration until Kling
wins on average reward.

If you want the full-exploration behavior, drop the env override and run the
`recommend` call directly:

```bash
unset GLACIER_UCB_BETA
target/debug/glacier recommend \
    "A 9:16 product ad for sneakers under 15 seconds, dramatic lighting" \
    --use-case product_ad --simulated-now 2026-05-21T18:00:00Z
```

You will see `chosen: replicate_animatrix`. That is the real RLHF story: under
uncertainty, the bandit chases information, not point estimates.

## The smoke harness ties it together

```bash
make glacier-smoke              # idempotent: runs against the current state/glacier.db
make glacier-smoke-clean        # wipes state/glacier.db* + artifacts/glacier/runs first
```

`scripts/glacier_smoke.sh`:

1. Exports `GLACIER_UCB_BETA=0.10`, `GLACIER_DRIFT_RHO=0.20`,
   `SIM_NOW=2026-05-21T18:00:00Z` so the run is deterministic.
2. Builds the binary if missing.
3. Runs the 8-command loop.
4. Asserts row counts via `sqlite3`: 12 prompts, 60 mock_runs, 30 scored, 30
   feedback, ≥ 28 priors, ≥ 5 recommendations.
5. For each of the 5 named use cases, diffs `glacier recommend` stdout against
   `data/glacier/golden/<use_case>.txt`. Any drift is a hard fail.
6. Writes `artifacts/glacier/reports/smoke.html` and asserts the file is non-empty.

The script exits 0 with `smoke OK: ...` on success and non-zero with the
failing assertion on the first regression.

## Contracts

The two JSONL formats consumed by `import-prompts` and `ingest-feedback` are
specified in:

- `docs/contracts/glacier-prompts.md` — prompts fixture schema.
- `docs/contracts/glacier-feedback.md` — feedback fixture schema (run_id,
  rlhf_comment, optional rating/latency/cost overrides).

## Source map (where to look)

- `rlhf-cli-rust/src/bin/glacier.rs` — clap parser + dispatch.
- `rlhf-cli-rust/src/glacier/` — one file per subcommand
  (`init.rs`, `import_prompts.rs`, `generate_mock_runs.rs`, `ingest_feedback.rs`,
  `feedback_parser.rs`, `score_rewards.rs`, `update_routing_stats.rs`,
  `recommend.rs`, `report.rs`).
- `rlhf/workers/glacier/mock_gen.py` — deterministic per-`(prompt_id, model_id)`
  hash → seeded `(cost, latency, quality, reliability)` sample, fan across the
  5-model catalog. Emits `em.metric("mock_run", ...)` events.
- `rlhf/workers/glacier/score.py` — joins `feedback × mock_runs`, computes the
  reward composite, emits `em.metric("reward", ...)` events.
- `state/glacier.db` — single source of truth. Only the Rust binary writes.
- `db/migrations/*.sql` — Phase 1 Postgres migrations; the SQLite schema lives
  in `rlhf-cli-rust/src/db.rs::apply_migrations` (idempotent
  `CREATE TABLE IF NOT EXISTS`).

## Cross-references

- Phase 1 backend (Postgres + Redis + api-go + router-rust + worker-rust): see
  `CLAUDE.md` "Big-picture flow (Phase 1)" and `docs/contracts/router-api.md`.
  Glacier ports the same UCB + drift logic from `apps/router-rust/src/{reward,drift,explain}.rs`
  and the same reward composite from `apps/api-go/cmd/api/routing_feedback.go`.
- Phase 2 frontend (`apps/web`): self-contained, client-side mock data. Not
  wired to this CLI yet (out of scope per the original plan).
- LLM-training CLI (`rlhf` binary, customer_support pipeline): see
  `docs/RLHF_CLI_DEMO.md`. Different product, different DB tables, same crate.
