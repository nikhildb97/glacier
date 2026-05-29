# Glacier Schemas

Canonical Rust types for Glacier's video-routing RLHF pipeline; JSONL is the wire format, SQLite is the runtime mirror.

## Scope

These structs live under `rlhf-cli-rust/src/glacier/schemas/` and form the
contract for every JSONL record the Glacier control plane reads or writes.
They are distinct from `rlhf-cli-rust/src/schemas.rs`, which is the dataset-row
registry for the unrelated `rlhf` training binary.

## The 10 schemas

| Schema                 | Purpose                                                                 |
|------------------------|-------------------------------------------------------------------------|
| `VideoPrompt`          | An imported user prompt with extracted features and use-case tag.       |
| `ProviderModel`        | A routable video-generation model: cost, latency, quality, reliability. |
| `GenerationRun`        | One (prompt, model) execution with cost / latency / quality outcome.    |
| `UserFeedback`         | End-user rating + free-text comment attached to a generation run.       |
| `OperatorFeedback`     | Internal reviewer rating + RLHF comment for the same run shape.         |
| `RewardScore`          | Numeric reward computed from feedback (composite of rlhf, latency, cost). |
| `RoutingStats`         | Per-(model, use_case) priors: avg reward, count, variance, drift.       |
| `RecommendationResult` | Chosen + fallback model for a prompt, with confidence and explanation.  |
| `EvalCase`             | One prompt / expected-routing-decision pair for offline evaluation.     |
| `ExperimentMetadata`   | Header for a labeled batch of runs: name, git commit, config snapshot.  |

## Conventions

- IDs use the suffix `*_id` and are bare strings on the wire (`PromptId`,
  `RunId`, ... are `#[serde(transparent)]` newtypes in Rust).
- Every struct carries a `schema_version` field; the default is the value of
  `CURRENT_SCHEMA_VERSION` (currently `"v1"`). Additive changes keep the
  version; wire-incompatible changes bump it.
- Timestamps are ISO-8601 UTC with millisecond precision via
  `schemas::iso_now()`, matching `rlhf/workers/common.py::iso_now`.
- JSON keys are `snake_case`. Optional fields use `Option<T>` plus
  `#[serde(skip_serializing_if = "Option::is_none")]` so absent fields round
  trip as absent rather than `null`.
- Validation is per-struct via the `Validate` trait. The error vector is
  ordered top-to-bottom by struct field; non-empty error vectors are a hard
  block for ingest and training.

## SQLite mirror

| Schema                 | Live SQLite table (from `db.rs::SCHEMA_GLACIER`) |
|------------------------|--------------------------------------------------|
| `VideoPrompt`          | `prompts`                                        |
| `ProviderModel`        | `model_priors` (base rows where `use_case='__base__'`) |
| `GenerationRun`        | `mock_runs`                                      |
| `UserFeedback`         | `feedback`                                       |
| `OperatorFeedback`     | `feedback`                                       |
| `RewardScore`          | `mock_runs.reward` (column on the run)           |
| `RoutingStats`         | `model_priors`                                   |
| `RecommendationResult` | `recommendations`                                |
| `EvalCase`             | (new -- no live table yet)                       |
| `ExperimentMetadata`   | (new -- no live table yet)                       |

## Relationship to runtime state

These schemas are contracts for export, import, and audit; they become the
canonical wire types for Glacier JSONL. The existing SQLite tables in
`db.rs::SCHEMA_GLACIER` remain authoritative for runtime state, and the
existing handlers (`import_prompts.rs`, `ingest_feedback.rs`,
`generate_mock_runs.rs`, etc.) keep their ad-hoc per-handler types until a
follow-up refactor migrates them onto the canonical schema structs. New code
should prefer the schema types; older code may be left in place until the
follow-up.
