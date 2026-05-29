# Glacier Prompts JSONL Contract (Stage 1, local-first)

Wire format for `glacier import-prompts --from <path>`. The CLI is the only
writer to `state/glacier.db`; this file is the source of truth for what a
prompts JSONL row must look like.

## Row format

One JSON object per line. UTF-8. LF line endings.

| Field | Required | Type | Notes |
|---|---|---|---|
| `prompt` | yes | string | Non-empty after trim. Carries the user-facing video prompt. |
| `use_case` | no | string | One of `product_ad`, `cinematic`, `social_reel`, `talking_head`, `character_animation`, `general`. Inferred from `prompt` when absent or `null`. |
| `features` | no | object | Free-form JSON object. Stored verbatim as JSON text in `prompts.features`. |

Unknown fields are ignored, not errored. Empty lines are skipped.

## ID generation

`prompts.id = lowercase_hex(sha256(prompt.trim()))`

Stable across runs and machines. Two rows with the same trimmed prompt text
collapse to one row — this is the idempotency anchor.

## Idempotency

`INSERT OR IGNORE` on the `prompts` table. Re-importing the same file is a
no-op: the second run reports `imported 0, skipped N (duplicates)` and exits
`0`. `source` and `imported_at` reflect the **first** import.

## Lineage fields

| SQLite column | Populated from |
|---|---|
| `source` | The `--from` path string. |
| `imported_at` | RFC3339 UTC timestamp at import time. |

These are write-once (set by the first successful insert) and never updated
on re-import.

## Validation (strict-by-default)

Any of the following fails the whole command non-zero and aborts before any
remaining rows are processed:

- Line is not valid JSON.
- `prompt` field is missing.
- `prompt` field is not a string.
- `prompt` field is blank after trim.
- `use_case` is present but not a string.
- `features` is present but not an object.

Error messages always include the 1-indexed line number. There is no
`--lax` flag in Stage 1 — bad files block training.

## Example row

```json
{"prompt": "A 9:16 product ad for sneakers under 15 seconds", "use_case": "product_ad", "features": {"aspect_ratio": "9:16", "duration_seconds": 15}}
```

Minimal valid row:

```json
{"prompt": "Cinematic drone footage over a mountain landscape"}
```

The minimal row's `use_case` will be inferred as `cinematic` by the
deterministic keyword heuristic in `rlhf-cli-rust/src/glacier/use_case_heuristic.rs`.
