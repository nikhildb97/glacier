# Glacier Pitch Flow — `glacier` CLI as the visible RLHF loop

Audience: pitch prep, sales engineering, founder rehearsal. Not engineers.
For the operator walkthrough see `docs/GLACIER_CLI.md`. For the closed-loop
narrative anchor see `apps/web/src/app/rlhf-demo/page.tsx`. This document maps
the eight working CLI commands onto the VC story so the demo can be performed
without a frontend and without paid infrastructure.

## 1. The one-paragraph story

A user types a prompt. Glacier recommends the right video model for *this*
prompt and *this* use case — not the most expensive one, not the trendiest one,
the one its prior feedback says will land. The model generates. The user
reacts ("loved it", "off-brand", thumbs-down). Glacier scores the reaction,
folds it into the per-`(model, use_case)` priors, and the next recommendation
on the next prompt is sharper. That is the loop the audience sees in the
`/rlhf-demo` UI. The `glacier` CLI is the same loop in textual form: same
priors, same bandit, same reward composite, same drift math. It exists so the
loop can run on a laptop with SQLite, no Postgres, no Redis, no paid APIs —
which is the only way to perform the demo on a flight or in a Zoom room with
a flaky connection.

## 2. The eight-command demo arc

Run in this order. Each block is what the operator says + does at that step.

### `glacier init`

- **Investor sees**: A single line, `ok: glacier ready`. The operator says
  "Empty database, empty artifact tree — we are starting from zero."
- **Under the hood**: Applies the SQLite migration that creates `prompts`,
  `mock_runs`, `feedback`, `model_priors`, `recommendations`, and seeds the
  5-model video catalog.
- **Why it matters**: Anchors the "no infrastructure" claim. The whole demo
  fits in one SQLite file at `state/glacier.db`.

### `glacier import-prompts --from data/glacier/prompts-smoke.jsonl`

- **Investor sees**: 12 prompts loaded, bucketed across five use cases:
  product_ad, cinematic, social_reel, talking_head, character_animation.
- **Under the hood**: Reads the JSONL fixture, sha256s each prompt to get a
  stable `prompt_id`, infers `use_case` if missing using the same string
  heuristics as the Phase 1 router.
- **Why it matters**: This is the input side of the user-facing flow. In
  production these rows arrive from the web UI. The CLI demo shows the same
  contract works without a frontend.

### `glacier generate-mock-runs --all-prompts`

- **Investor sees**: 60 generations land in seconds — 12 prompts times 5 models.
- **Under the hood**: A Python worker deterministically samples cost, latency,
  quality, and reliability per `(prompt_id, model_id)` from the seeded model
  catalog. The Rust launcher tails the worker's `events.jsonl` and writes rows.
- **Why it matters**: Lets us run the loop deterministically without paid
  provider calls. The same launcher contract drives the real `apps/worker-rust`
  in Phase 1 — only the provider implementation changes.

### `glacier ingest-feedback --from data/glacier/feedback-smoke.jsonl`

- **Investor sees**: 30 hand-written human reactions loaded — "loved it",
  "off-brand", "perfect cinematic look", and so on.
- **Under the hood**: Deterministic keyword parser ported byte-for-byte from
  `apps/api-go/cmd/api/routing_feedback.go`. No LLM, no API call. Same parser
  the production backend uses.
- **Why it matters**: This is the RLHF signal. Frame it as "this is what
  human preference looks like as data" — the same shape the product UI's
  thumbs-up / thumbs-down / comment-box produces.

### `glacier score-rewards`

- **Investor sees**: 30 rewards computed, each in `[0, 1]`.
- **Under the hood**: `reward = 0.60 * rlhf + 0.20 * (1 - latency_norm) + 0.20
  * (1 - cost_norm)`. Per-use-case min-max normalization with clamps.
- **Why it matters**: Says out loud what "good" means. Human preference is the
  majority weight, but cost and speed matter too. This is the only place the
  product opinion shows up in math.

### `glacier update-routing-stats --simulated-now 2026-05-21T18:00:00Z`

- **Investor sees**: Per-`(model, use_case)` priors are written — average
  reward, sample count, plus a drift score comparing the last hour to the
  hour before that.
- **Under the hood**: Pure Rust + SQL UPSERT. Drift logic ported from
  `apps/router-rust/src/drift.rs`.
- **Why it matters**: This is the "learning" step. The system's belief about
  each model updates. Drift is the early-warning signal: if a model's recent
  reward is diverging from its baseline, the bandit is told to explore around
  it harder.

### `glacier recommend "<prompt>" --use-case <name> --simulated-now ...`

- **Investor sees**: For each use case, a chosen model, a fallback, a
  confidence number, and a human-readable explanation. With β = 0.10 on the
  smoke fixture:
  - product_ad → Kling Video 1
  - cinematic → Kling Video 1
  - social_reel → Fast Reel Gen
  - talking_head → Animatrix Stylized
  - character_animation → Wan Worker Budget
- **Under the hood**: UCB1 with a drift-driven exploration boost. Hard filter
  drops any model with reliability under 0.75. The chosen model, fallback,
  and explanation are persisted into `recommendations` for audit.
- **Why it matters**: This is the payoff. Different use cases prefer
  different models — the system learned that from feedback, nobody hand-coded
  it. The fallback + confidence + explanation is what makes this defensible
  to an operator, not a black box.

### `glacier report leaderboard` and `glacier report html --out ...`

- **Investor sees**: A markdown leaderboard on stdout, plus a standalone HTML
  file under `artifacts/glacier/reports/`. Columns: model, use_case, avg
  reward, sample count, drift score, recent mean.
- **Under the hood**: One SELECT, rendered through `pulldown-cmark`.
- **Why it matters**: Closes the demo on something a non-technical viewer can
  read. "Here is what the system believes today. Tomorrow it will believe
  something different, because more feedback will have arrived."

## 3. The "Glacier is learning" arc — β tuning

This is the strongest 60 seconds of the demo. Two `recommend` calls on the
same prompt, same `--use-case product_ad`, same `--simulated-now`. Only the
exploration weight changes.

```bash
GLACIER_UCB_BETA=0.25 target/debug/glacier recommend \
  "A 9:16 product ad for sneakers under 15 seconds" \
  --use-case product_ad --simulated-now 2026-05-21T18:00:00Z
# chosen: replicate_animatrix
```

```bash
GLACIER_UCB_BETA=0.10 target/debug/glacier recommend \
  "A 9:16 product ad for sneakers under 15 seconds" \
  --use-case product_ad --simulated-now 2026-05-21T18:00:00Z
# chosen: fal_kling_video  (Kling Video 1)
```

What to say out loud:

- "At β = 0.25 — the textbook UCB1 default — the system picks Animatrix
  Stylized. Animatrix has only one observation in this use case, so the
  exploration bonus dominates. The bandit is correctly choosing to learn
  about an under-sampled option rather than exploit a thin estimate."
- "At β = 0.10 — what we run in production once a use case has converged —
  the system picks Kling Video 1, which has the highest average reward on
  product ads. This is the exploit phase."
- "This is RLHF working in real time. The bandit picks exploration when it
  doesn't know, exploitation when it does. With more feedback the exploration
  term shrinks naturally as `sqrt(ln N / count)` collapses — no β tuning
  needed in steady state."

This is the moment that earns the word "learning" rather than "routing".

## 4. Talking points and likely objections

- **"How is this different from a router?"** A router routes — fixed rules,
  hand-tuned weights. Glacier *learns* which routing decision to make per use
  case from observed human feedback. The router is the action; the learned
  priors are the policy.

- **"What is the model registry size?"** Five models today (Kling Video 1,
  Veo Lite, Wan Worker Budget, Fast Reel Gen, Animatrix Stylized). Designed
  to grow. Adding a model is one INSERT into `model_priors` plus a base-rate
  row; the bandit's exploration term handles cold-start automatically.

- **"Why mock outputs in the demo?"** Investor demo, not production. Mocks
  let the entire loop run deterministically on a laptop with no paid APIs and
  no network. The same loop drives real providers in Phase 1 (`apps/api-go`
  + `apps/router-rust` + `apps/worker-rust`); the CLI deliberately reuses the
  same reward composite, the same drift math, and the same UCB selection so
  what you see here is what runs there.

- **"What happens when a model is retired or a new one launches?"** Cold-start
  is the UCB1 exploration term — that is exactly what the β = 0.25 demo step
  showed. New model is one row in `model_priors`; the bandit will route a
  share of traffic to it until enough feedback accumulates to either promote
  or demote it. Retirement is a flag; the hard filter step drops it from
  consideration without touching history.

- **"Is the feedback parsing an LLM call?"** No. Deterministic keyword tables,
  same as the production Go service. No external API touches the routing path.

- **"What stops a noisy reviewer from poisoning the priors?"** Today, sample
  counts and the drift score — a single bad row cannot flip a converged
  prior. The product roadmap includes per-reviewer trust weighting; out of
  scope for this demo.

## 5. Quick-reference appendix

### Command map

| Command | Source file | Produces |
| --- | --- | --- |
| `init` | `rlhf-cli-rust/src/glacier/init.rs` | SQLite schema + artifact tree |
| `import-prompts` | `rlhf-cli-rust/src/glacier/import_prompts.rs` | rows in `prompts` |
| `generate-mock-runs` | `rlhf-cli-rust/src/glacier/generate_mock_runs.rs` + `rlhf/workers/glacier/mock_gen.py` | rows in `mock_runs`, `events.jsonl` |
| `ingest-feedback` | `rlhf-cli-rust/src/glacier/ingest_feedback.rs` + `feedback_parser.rs` | rows in `feedback` |
| `score-rewards` | `rlhf-cli-rust/src/glacier/score_rewards.rs` + `rlhf/workers/glacier/score.py` | `mock_runs.reward` populated |
| `update-routing-stats` | `rlhf-cli-rust/src/glacier/update_routing_stats.rs` | UPSERT into `model_priors` |
| `recommend` | `rlhf-cli-rust/src/glacier/recommend.rs` | row in `recommendations`, stdout |
| `report` | `rlhf-cli-rust/src/glacier/report.rs` | markdown stdout, HTML file |

### Where artifacts live

- `state/glacier.db` — single source of truth, SQLite.
- `artifacts/glacier/runs/<ulid>/events.jsonl` — per-run worker events.
- `artifacts/glacier/runs/<ulid>/worker.stdout` — worker stdout for debugging.
- `artifacts/glacier/reports/*.html` — standalone HTML leaderboards.
- `data/glacier/prompts-smoke.jsonl`, `data/glacier/feedback-smoke.jsonl` —
  the smoke fixtures the demo runs against.
- `data/glacier/golden/*.txt` — frozen `recommend` outputs the smoke harness
  diffs against.

### The 5-model catalog (seeded base rates)

| model_id | display name | base cost | base latency p50 | base quality | base reliability |
| --- | --- | ---: | ---: | ---: | ---: |
| `fal_kling_video` | Kling Video 1 | 72 | 90 s | 8.7 | 0.94 |
| `replicate_veo_lite` | Veo Lite | 98 | 125 s | 9.1 | 0.90 |
| `runpod_wan_budget` | Wan Worker Budget | 41 | 165 s | 7.4 | 0.86 |
| `fal_fast_reel` | Fast Reel Gen | 79 | 60 s | 8.0 | 0.88 |
| `replicate_animatrix` | Animatrix Stylized | 65 | 110 s | 8.3 | 0.82 |

Cost is in arbitrary credits, not USD — these are the catalog seed values,
not provider list prices. The model_id strings are what appears in the
`recommend` output and the `report leaderboard` rows.

### Tuning knobs (env vars, read at every `recommend`)

| Var | Default | Smoke value | Meaning |
| --- | ---: | ---: | --- |
| `GLACIER_UCB_BETA` | 0.25 | 0.10 | UCB1 exploration weight. Higher → more exploration. |
| `GLACIER_DRIFT_RHO` | 0.20 | 0.20 | Drift-driven exploration boost: `effective_beta = β * (1 + ρ * drift_score)`. |

### Pointers

- `docs/GLACIER_CLI.md` — operator walkthrough, smoke harness, source map.
- `docs/contracts/glacier-prompts.md` — prompt JSONL schema.
- `docs/contracts/glacier-feedback.md` — feedback JSONL schema.
- `scripts/glacier_smoke.sh` — the canonical end-to-end run; what CI runs.
- `Makefile` — `make glacier-smoke` (idempotent) and `make glacier-smoke-clean`
  (wipes state first).
