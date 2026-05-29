# Glacier RLHF MVP — Routing Report

## Executive Summary

> WARNING: MOCK DATA — every number below is sampled from a hand-curated local seed dataset. There are no real provider benchmarks and no real video generation. Treat this report as a structural demo of the routing loop, not as a production performance claim.

Glacier is a video-model routing layer with an RLHF-style feedback loop. Given a prompt, it picks the best model from a multi-provider catalog, then collects user and operator feedback on the resulting clip and updates its routing priors so the next request lands on a better model. The pitch surface is the visible UI to backend to next-recommendation loop, not the internal training pipeline.

The closed loop wired up in this MVP is: prompt arrives, the recommender ranks candidate models against per-use-case priors and a cost-mode preference, a (mock) generation runs, user feedback and operator feedback land in the local JSONL/SQLite store, the v2 scorer collapses the 8-axis feedback into a composite reward, and the routing-stats aggregator rolls scored runs into per-(model, use_case) buckets the recommender reads on the next call. Every stage is local, deterministic, and zero-cost.

Current state of the seed dataset: 50 canonical prompts, 135 mock generation runs, 68 user feedback rows, 45 operator feedback rows, 135 v2-scored runs (when the scorer has been run against the seed). The live SQLite snapshot under `state/glacier.db` currently holds 12 prompts, 60 mock_runs, and 30 feedback rows from previous CLI invocations. The smoke harness (`make glacier-smoke`) exercises the v1 SQLite path end-to-end; the v2 JSONL pipeline (`score-rewards`, `update-routing-stats`, `recommend --stats`) runs separately against the seed fixtures.

## Architecture Summary

The control plane is a single Rust binary, `glacier` (built from `rlhf-cli-rust`), exposing 18 subcommands covering the full local loop: `init`, `import-prompts`, `generate-mock-runs`, `ingest-feedback`, `ingest-user-feedback`, `ingest-operator-feedback`, `score-rewards`, `update-routing-stats`, `recommend`, `list-models`, `list-prompts`, `list-feedback`, `feedback-summary`, `report`, `status`, `validate`, `seed-demo-data`, and (new in this commit) `dashboard`. The binary is the only writer to `state/glacier.db`.

Heavy lifting outside the SQL plane is delegated to Python workers under `workers/python/`: `score_rewards.py` (v2 8-axis composite reward), `aggregate_routing_stats.py` (v2 deterministic prior aggregator), `dashboard.py` (Streamlit demo dashboard, new), and `generate_report.py` (this script). The training-side `rlhf/workers/` tree (SFT, DPO, reward-model, eval, Streamlit labeler/dashboard on `:8502`) is a separate surface and is not touched by the routing demo.

The data layer is split intentionally. SQLite at `state/glacier.db` is the live, mutable state used by the v1 demo path: `prompts`, `mock_runs`, `feedback`, `model_priors`, `recommendations`. JSONL under `data/glacier/` is the canonical, version-able contract layer: `seed/` is the curated demo dataset, and `example-*.jsonl` files under `prompts/`, `models/`, `runs/`, `feedback/`, `rewards/`, `routing/`, `reports/`, `evals/`, `experiments/` are golden examples for every typed schema.

The v1 path (SQLite + UCB1 + drift) is what `make glacier-smoke` exercises — bandit-style routing over `model_priors` with one shared `__base__` bootstrap catalog. The v2 path is JSONL-only and runs out-of-band of SQLite: it computes the 8-axis weighted reward, aggregates per-(model, use_case) routing stats, and ranks candidates against an explicit `cost-mode` (cheapest / balanced / premium). The recommend CLI auto-switches between them based on whether `--stats <jsonl>` is supplied. The smoke harness pins the v1 path; v2 is invoked explicitly from the dashboard and from the example-recommendations section of this report.

The wire format between layers is locked down by 10 typed Rust structs under `rlhf-cli-rust/src/glacier/schemas/`: `video_prompt`, `provider_model`, `generation_run`, `feedback` (user + operator + base), `reward`, `routing` (`RoutingStats`), `recommendation` (`RecommendationResult` + `CandidateRank`), `eval`, and `experiment`. Every JSONL emitted or consumed by the workers validates against these via the `Validate` trait — schema drift is caught at the CLI boundary, not at runtime in the Python workers.

## Model Performance Table

| Rank | Model ID | Name | Provider | Avg Reward | Total Runs | Avg Cost ($) | Avg Latency (s) | Reliability | Quality Tier |
|------|----------|------|----------|-----------:|-----------:|-------------:|----------------:|------------:|--------------|
| 1 | `fal_kling_video` | Kling Video 1 | — | 0.568 | 7 | 72.00 | 90.0 | 0.94 | — |
| 2 | `replicate_animatrix` | Animatrix Stylized | — | 0.535 | 5 | 65.00 | 110.0 | 0.82 | — |
| 3 | `fal_fast_reel` | Fast Reel Gen | — | 0.469 | 7 | 79.00 | 60.0 | 0.88 | — |
| 4 | `runpod_wan_budget` | Wan Worker Budget | — | 0.425 | 6 | 41.00 | 165.0 | 0.86 | — |
| 5 | `replicate_veo_lite` | Veo Lite | — | 0.398 | 5 | 98.00 | 125.0 | 0.90 | — |

## Top Use Cases

| Use Case | Sample Count | Best Model | Avg Reward | Runner-Up |
|----------|-------------:|------------|-----------:|-----------|
| app_demo | 15 | `oss_animatediff_lite` | 0.662 | `vega_cinema_premium` |
| brand_campaign | 11 | `runway_gen3_style` | 0.763 | `vega_cinema_premium` |
| cinematic_scene | 16 | `luma_dream_style` | 0.828 | `runway_gen3_style` |
| creator_short | 11 | `pika_creator_style` | 0.758 | `kling_motion_style` |
| educational_explainer | 15 | `runway_gen3_style` | 0.818 | `oss_animatediff_lite` |
| music_video | 10 | `pika_creator_style` | 0.725 | `kling_motion_style` |
| product_ad | 15 | `runway_gen3_style` | 0.790 | `kling_motion_style` |
| real_estate_video | 16 | `luma_dream_style` | 0.741 | `runway_gen3_style` |
| social_media_ad | 11 | `pika_creator_style` | 0.701 | `kling_motion_style` |
| stock_footage | 15 | `oss_animatediff_lite` | 0.736 | `luma_dream_style` |

## Reward Scoring Formula

The MVP ships two formulas in parallel. The v1 formula is what the Go API + the v1 score-rewards CLI compute; the v2 formula is the 8-axis composite the new `workers/python/score_rewards.py` worker emits.

**v1 (3-axis, legacy compatibility):**

```
reward = 0.60 * rlhf_score + 0.20 * (1 - latency_norm) + 0.20 * (1 - cost_norm)
```

**v2 (8-axis, current):**

```
total_reward = 0.25 * user_satisfaction
             + 0.20 * prompt_adherence
             + 0.15 * visual_quality
             + 0.10 * motion_quality
             + 0.10 * cost_efficiency
             + 0.10 * latency
             + 0.05 * reliability
             + 0.05 * safety
```

Per-axis source priority: operator label first, user label second, derived telemetry third. Operator scores override user scores when both exist for a (run, axis). Derived axes (cost_efficiency, latency, reliability) are computed from the run telemetry against the model's catalog baselines, never from feedback. The output schema includes a `breakdown` block with the contributing source per axis and an `explanation` string of the form `[8-axis composite] user=0.72 adh=0.68 vis=0.81 mot=0.74 cost=0.55 lat=0.62 rel=0.88 safety=0.95 -> 0.7134` so any downstream consumer can audit a score without re-running the formula.

Important: this is a deterministic heuristic, not a learned reward model. The roadmap is to replace it with a Bradley-Terry style scorer trained on the pairwise preferences already captured in `user_feedback.jsonl::{preferred_model_id, rejected_model_id}`. Today's "reward" is a useful aggregation function, not a learned signal.

## Example Recommendations

### `Create a cinematic product ad for a luxury watch`

- Chosen: `kling_motion_style`
- Fallback: `runway_gen3_style`
- Confidence: 0.04
- Expected cost: $72.48
- Expected latency: 82.2s
- Tradeoffs:
  - + avg_reward 0.73 on 4 samples
  - + expected cost ~72

### `9:16 dance reel of a street performer at golden hour, 8 seconds`

- Chosen: `luma_dream_style`
- Fallback: `oss_animatediff_lite`
- Confidence: 0.07
- Expected cost: $70.00
- Expected latency: 65.5s
- Tradeoffs:
  - + avg_reward 0.83 on 5 samples
  - + expected cost ~70

### `60-second walkthrough tour of a modern beachfront home`

- Chosen: `oss_animatediff_lite`
- Fallback: `runway_gen3_style`
- Confidence: 0.23
- Expected cost: $17.80
- Expected latency: 35.5s
- Tradeoffs:
  - + avg_reward 0.76 on 5 samples
  - + expected cost ~18

### `Educational explainer animation of how photosynthesis works`

- Chosen: `oss_animatediff_lite`
- Fallback: `pika_creator_style`
- Confidence: 0.08
- Expected cost: $18.00
- Expected latency: 35.0s
- Tradeoffs:
  - + avg_reward 0.50 on 1 samples
  - + expected cost ~18

### `Quick TikTok cooking hack: 15-second pasta carbonara`

- Chosen: `pika_creator_style`
- Fallback: `oss_animatediff_lite`
- Confidence: 0.09
- Expected cost: $56.17
- Expected latency: 39.1s
- Tradeoffs:
  - + avg_reward 0.68 on 3 samples
  - + expected cost ~56

## Limitations

- All model cost/latency/quality/reliability numbers are sampled from a hand-curated seed catalog. They are NOT real provider benchmarks.
- No real video generation happens. Every run produces a placeholder `mock://...` URL.
- The reward formula is a deterministic heuristic, not a learned reward model. Replace with a learned model later.
- Use-case and intent classifiers are keyword rule sets, not trained classifiers. A real deployment would replace these with a small model.
- "Before/after routing improvement" compares scored vs unscored runs, not a true A/B test.
- The dashboard reads from SQLite + JSONL; running the v2 pipeline before opening the dashboard gives the richest view.

## Next Steps

- Replace the keyword use-case and intent classifiers with small learned models (a multi-class classifier on prompt embeddings is the obvious first step).
- Replace the deterministic 8-axis reward heuristic with a learned reward model trained on the labeled feedback. The seed data already carries the pairwise signal (`preferred_model_id` / `rejected_model_id`) needed for DPO; from there a Bradley-Terry scorer can replace the static weights.
- Run a real online learning loop against real video providers behind a feature flag. The current `mock://` worker is the swap-out point; the SQLite + JSONL contracts do not change.
- Wire the dashboard's recommend panel into the existing `apps/web` Next.js demo so the visible UI → backend → recommendation loop is the pitch story rather than a CLI demo.
- Add an experiment-tracking surface that pins (seed, cost_mode, formula version) tuples so "before/after routing improvement" becomes a real A/B comparison rather than the scored-vs-unscored proxy used today.


---
_Generated 2026-05-29T08:29:59Z by workers/python/generate_report.py from db=state/glacier.db, seed=data/glacier/seed, scores=/tmp/glacier-v2-scores.jsonl, stats=/tmp/glacier-v2-stats.jsonl_
