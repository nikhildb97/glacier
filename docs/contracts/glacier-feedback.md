# `glacier ingest-feedback` JSONL contract

`glacier ingest-feedback --from <path>` reads a JSONL of feedback rows,
deterministically parses each `rlhf_comment` into a sentiment + quality signal,
and writes rows into the `feedback` table in `state/glacier.db`.

This step persists raw rows + the parsed `rlhf_score` primitive. The composite
reward formula
(`0.60·rlhf_score + 0.20·(1 - latency_norm) + 0.20·(1 - cost_norm)`) is computed
in Step 6 (`glacier score-rewards`), not here.

## Wire format

One JSON object per line. Empty lines are skipped. Unknown fields are ignored.

| Field          | Type      | Required | Notes                                               |
| -------------- | --------- | -------- | --------------------------------------------------- |
| `run_id`       | string    | yes      | Must exist in `mock_runs.run_id`.                   |
| `source`       | string    | yes      | Fixture label, e.g. `"smoke"`, `"cli"`, `"web"`.    |
| `rlhf_comment` | string    | one of\* | Free-text user comment.                             |
| `rating`       | integer   | one of\* | 1..=5 star rating.                                  |
| `created_at`   | string    | no       | ISO 8601 UTC. Defaults to wall-clock now if absent. |

\* At least one of `rlhf_comment` (non-empty) or `rating` must be present.

## Scoring semantics

- The comment is lower-cased, then matched against the deterministic
  positive/negative keyword tables ported byte-for-byte from
  `apps/api-go/cmd/api/routing_feedback.go`.
- Sentiment is one of `positive`, `negative`, `mixed`, `neutral`.
- `feedback.rlhf_score` is the quality signal in `[0.0, 1.0]`:
  - positive: `min(1.0, 0.65 + 0.05 · posCount)`
  - negative: `max(0.0, 0.35 - 0.05 · negCount)`
  - mixed: `clamp(0.50 + 0.05 · (posCount - negCount), 0, 1)`
  - neutral / empty comment / no comment: `NULL` (no score stored)
- The Step 6 composite reward consumes `rlhf_score` along with the
  per-(model, prompt) `latency_ms` and `cost_usd` columns in `mock_runs`.

## Error rules

- Strict-by-default. Any malformed row fails the whole command non-zero with
  the offending line number in the message.
- Specific rejections:
  - missing `run_id` or `source`
  - `run_id` not found in `mock_runs`
  - `rating` outside `1..=5`
  - both `rlhf_comment` and `rating` absent
- Idempotent on the schema-level `UNIQUE(run_id, source)`. Re-running with the
  same fixture is a no-op (`0 new, N skipped duplicates`).

## Example row

```jsonl
{"run_id":"01KSRY6WJT6W2QYMJR219HB4RD","source":"smoke","rlhf_comment":"loved it, perfect match for the brand","rating":5,"created_at":"2026-05-21T17:55:00Z"}
```

Parses to: sentiment `positive`, `rlhf_score ≈ 0.80` (3 positive hits:
`perfect`, `love`, `loved`... → `0.65 + 3·0.05`).

## Determinism

No LLM or external API calls. The keyword tables, sentiment classifier, and
quality-signal formula match the Go implementation in
`apps/api-go/cmd/api/routing_feedback.go` to within ≈1e-3 (only difference is
float math rounding; iteration follows keyword-list order on both sides).
