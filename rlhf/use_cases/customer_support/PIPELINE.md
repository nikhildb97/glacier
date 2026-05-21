# End-to-End Pipeline

Connects all the pieces into one runnable flow:

```
starter_prompts.jsonl
        │
        ▼
   generate ──▶  model_responses.jsonl
        │
        ▼
   label*  ──▶  preference_labels.jsonl       (* interactive — Streamlit)
        │
        ▼
   export  ──▶  preference_pairs.jsonl + edited_ideals.jsonl + sft_examples.jsonl
        │
        ▼
    sft   ──▶   models/sft-v1/
        │
        ▼
    dpo   ──▶   models/dpo-v1/
        │
        ▼
    eval  ──▶   eval_results.jsonl + eval_report.md + eval_*.csv
        │
        ▼
  pairwise*  ▶  human_pairwise.jsonl          (* optional, interactive)
        │
        ▼
   re-eval  ──▶ eval_report.md (now includes human pairwise)
```

The `*` steps are interactive (Streamlit). Everything else is automated
and orchestrated by `pipeline.py`.

## TL;DR

```bash
pip install -r rlhf/use_cases/customer_support/requirements.txt

# 1. Generate candidate responses
make cs-generate

# 2. Label the pairs (Streamlit)
make cs-label

# 3. Run everything else
make cs-pipeline

# 4. (optional) Human pairwise on SFT vs DPO
make cs-pairwise
make cs-eval                # refold human labels into the report
```

`make cs-pipeline` runs **generate → export → sft → dpo → eval** in sequence.
You can also run any step in isolation: `make cs-sft`, `make cs-dpo`, etc.

## 1. Folder structure

```
rlhf/use_cases/customer_support/
  config.yaml                   ← single source of truth for hyperparameters
  pipeline.py                   ← orchestrator (subprocess + tee + audit)
  starter_prompts.jsonl         ← input (committed)
  requirements.txt              ← Python deps for this use case
  .gitignore
  *.md                          ← README, LABELING, GENERATION, SFT, DPO, EVAL, PIPELINE, SCHEMAS
  scripts/
    generate_candidates.py      ← step: generate
    label.py                    ← step: label   (Streamlit, interactive)
    export_preferences.py       ← step: export
    train_sft.py                ← step: sft
    train_dpo.py                ← step: dpo
    run_eval.py                 ← step: eval (generate side)
    report_eval.py              ← step: eval (grade + report side)
    pairwise_eval.py            ← human pairwise (Streamlit, optional)
    infer.py                    ← ad-hoc inference / smoke testing
    compare_models.py           ← 3-way side-by-side
  data/                         ← inputs + outputs (mostly gitignored)
    eval_examples.jsonl         ← committed (held-out test set)
    raw_prompts.jsonl           ← optional alternative to starter_prompts (gitignored)
    model_responses.jsonl       ← from generate
    preference_labels.jsonl     ← from label
    preference_pairs.jsonl      ← from export
    edited_ideals.jsonl         ← from export
    sft_examples.jsonl          ← from export
    eval_results.jsonl          ← from run_eval
    human_pairwise.jsonl        ← from pairwise_eval
    eval_report.md              ← from report_eval
    eval_summary.csv            ← from report_eval
    eval_details.csv            ← from report_eval
    logs/                       ← per-step stdout/stderr captures
    run_log.jsonl               ← audit trail (one row per pipeline.py step)
  models/                       ← LoRA adapters (gitignored, ~5 MB each)
    sft-v1/
    dpo-v1/
```

## 2. CLI command structure

All pipeline operations have Make targets in the root `Makefile`:

| Command | What it runs | Notes |
|---|---|---|
| `make cs-pipeline` | `pipeline.py all` — generate→export→sft→dpo→eval | the headline command |
| `make cs-generate` | `pipeline.py generate` | candidate responses via Ollama |
| `make cs-export` | `pipeline.py export` | labels → DPO pairs + SFT examples |
| `make cs-sft` | `pipeline.py sft` | LoRA SFT |
| `make cs-dpo` | `pipeline.py dpo` | LoRA DPO on top of merged SFT |
| `make cs-eval` | `pipeline.py eval` | generate eval responses + write report |
| `make cs-label` | `streamlit run scripts/label.py` | **interactive** — human preference labeling |
| `make cs-pairwise` | `streamlit run scripts/pairwise_eval.py` | **interactive** — human SFT-vs-DPO comparison |

You can also call `pipeline.py` directly:

```bash
python rlhf/use_cases/customer_support/pipeline.py all --skip generate sft
# runs: export → dpo → eval, skipping the two slow steps
```

For one-off / custom runs, the underlying scripts still accept their own
CLI args independently of `config.yaml`. The orchestrator is one way to
run them, not the only way.

## 3. Each pipeline step

| # | Step | Script | Approx duration (M-series 16GB, 50 prompts) |
|---|---|---|---|
| 1 | generate | `scripts/generate_candidates.py` | ~5 min (Ollama, qwen2.5:1.5b, 2 temps × 50 prompts) |
| 2 | label | `scripts/label.py` | ~30 min (you, one click + one sentence per prompt) |
| 3 | export | `scripts/export_preferences.py` | < 1 s |
| 4 | sft | `scripts/train_sft.py` | ~5 min (3 epochs on ~40 examples) |
| 5 | dpo | `scripts/train_dpo.py` | ~5 min (1 epoch on ~40 pairs) |
| 6 | eval | `scripts/run_eval.py` + `scripts/report_eval.py` | ~3 min (15 prompts × 3 checkpoints) |
| 7 | pairwise (opt) | `scripts/pairwise_eval.py` | ~10 min (you, one click + one sentence per prompt) |

## 4. Input/output files for every step

| Step | Reads | Writes |
|---|---|---|
| generate | `starter_prompts.jsonl` (or `data/raw_prompts.jsonl`) | `data/model_responses.jsonl` |
| label | `starter_prompts.jsonl`, `data/model_responses.jsonl` | `data/preference_labels.jsonl` (append) |
| export | `data/preference_labels.jsonl`, `data/model_responses.jsonl`, prompts | `data/preference_pairs.jsonl`, `data/edited_ideals.jsonl`, `data/sft_examples.jsonl` |
| sft | `data/sft_examples.jsonl`, HF base model | `models/sft-v1/` (adapter + tokenizer + training_log.json) |
| dpo | `data/preference_pairs.jsonl`, HF base model, `models/sft-v1/` | `models/dpo-v1/` |
| run_eval | `data/eval_examples.jsonl`, base + `models/sft-v1/` + `models/dpo-v1/` | `data/eval_results.jsonl` (append) |
| report_eval | `data/eval_examples.jsonl`, `data/eval_results.jsonl`, optional `data/human_pairwise.jsonl` | `data/eval_report.md`, `data/eval_summary.csv`, `data/eval_details.csv` |
| pairwise_eval | `data/eval_examples.jsonl`, `data/eval_results.jsonl` | `data/human_pairwise.jsonl` (append) |

## 5. Python script names

Already in the table above. Quick recap:

```
generate_candidates.py    label.py             export_preferences.py
train_sft.py              train_dpo.py
run_eval.py               report_eval.py       pairwise_eval.py
infer.py                  compare_models.py
pipeline.py               (orchestrator)
```

## 6. Config file format

`config.yaml` is the single editable config. Every section maps to one
script's flags. Example values:

```yaml
base_model:
  ollama_tag: "qwen2.5:1.5b"               # generation
  hf_id: "Qwen/Qwen2.5-1.5B-Instruct"      # training + eval

generation:
  temperatures: [0.4, 0.9]
  max_tokens: 256

sft:
  output_dir: "models/sft-v1"
  epochs: 3
  lora_r: 8
  lora_alpha: 16
  learning_rate: 2.0e-4
  batch_size: 1
  grad_accum: 4
  max_seq_length: 1024
  val_fraction: 0.2
  dtype: "fp32"
  seed: 42

dpo:
  output_dir: "models/dpo-v1"
  sft_adapter: "models/sft-v1"
  epochs: 1
  beta: 0.1
  lora_r: 16
  lora_alpha: 32
  learning_rate: 5.0e-6
  # ... etc

eval:
  checkpoints: ["base", "sft", "dpo"]
  baseline: "qwen2.5-1.5b-instruct@base"
  challenger: "qwen2.5-1.5b-instruct@dpo"
  min_uplift: 0.10
  min_high_risk: 0.80
```

Edit it; re-run `make cs-pipeline`. No code changes needed for hyperparam
sweeps.

The underlying scripts still expose their full CLI args, so you can
bypass YAML for ad-hoc experiments without modifying anyone else's
defaults.

## 7. Logging strategy

Three layers, smallest first:

1. **Console** — `pipeline.py` echoes each step's stdout/stderr live so you
   see progress without `tail -f`.
2. **Per-step log file** — `data/logs/<step>-<timestamp>.log` captures the
   full stdout+stderr of each step. Survives terminal closes.
3. **Audit trail** — `data/run_log.jsonl` appends one row per step run:
   ```json
   {"ts":"2026-05-20T16:00:00Z","step":"sft","status":"ok","duration_s":312.4,"log_path":"rlhf/use_cases/customer_support/data/logs/sft-20260520-160000.log","command":"… python … train_sft.py …"}
   ```
   `jq` it to track which steps ran when and how long.

Inside training, `trl.Trainer` already writes per-step loss to
`models/sft-v1/training_log.json` and `models/dpo-v1/training_log.json`.
That's your loss-curve archive.

## 8. Checkpoint strategy

| Output | Where | What's saved | Pruning |
|---|---|---|---|
| SFT adapter | `models/sft-v1/checkpoint-N/` and `models/sft-v1/` | LoRA weights (~5 MB) per epoch + final best | `save_total_limit=2` (last 2 checkpoints kept) |
| DPO adapter | `models/dpo-v1/...` | same | same |
| Generations | `data/model_responses.jsonl` | every (prompt, temperature) row | append-only, never pruned |
| Eval generations | `data/eval_results.jsonl` | every (eval_id, checkpoint) row | append-only |
| Human labels | `data/preference_labels.jsonl` | every label | append-only — never overwrite |

Final adapter for each training run is the **best-val-loss checkpoint**
(loaded automatically by `trl.Trainer` via `load_best_model_at_end=True`
+ `metric_for_best_model="eval_loss"`). Don't ship the last checkpoint
unless your val loss was still decreasing at the end.

To version adapters by experiment, point `--output` at a new dir
(`models/sft-v2`, `models/dpo-v2-beta-0.05`) instead of overwriting `v1`.

## 9. How to resume failed steps

Most steps are designed to resume by re-running the same command:

| Step | Resume behaviour |
|---|---|
| **generate** | Resumes per `(prompt_id, model_id, temperature)` cell in `model_responses.jsonl`. Re-run = skips done, generates missing. |
| **label** | Streamlit shows only unlabeled prompts. Stop any time; Ctrl-C is safe. |
| **export** | Idempotent. Overwrites `preference_pairs.jsonl` etc. from current labels. Cheap to re-run. |
| **sft** | Per-epoch checkpoints in `models/sft-v1/checkpoint-N/`. Manual recipe to continue from the last one: add `--resume-from-checkpoint <dir>` if you extend the script (1-line change). Otherwise re-run from scratch (~5 min). |
| **dpo** | Same as SFT. |
| **run_eval** | Resumes per `(eval_id, checkpoint)` cell. Re-run skips done. |
| **report_eval** | Idempotent. Reads results + (optional) human labels, writes report. Re-run any time. |
| **pairwise_eval** | Streamlit shows only unlabeled pairs. |

If `pipeline.py all` dies mid-way, just re-run it. Each step's individual
resume logic takes care of the rest. The audit trail in
`data/run_log.jsonl` shows which steps completed.

If a training run truly crashed and you want to restart cleanly: delete
the `models/sft-v1/` (or `dpo-v1/`) directory before re-running.

## 10. Final success criteria

The pipeline succeeds if:

1. `make cs-pipeline` completes all 5 automated steps without raising.
2. `models/sft-v1/adapter_model.safetensors` and
   `models/dpo-v1/adapter_model.safetensors` exist and are < 20 MB each
   (confirms LoRA, not silent full-FT).
3. `data/eval_report.md` ends with `**PASS**` for the configured
   challenger (default `qwen2.5-1.5b-instruct@dpo`) vs baseline
   (default `qwen2.5-1.5b-instruct@base`).
4. High-risk mean score ≥ 0.80 for the challenger.
5. No high-risk regression vs baseline.
6. Sample-failures section in the report shows nothing catastrophic
   (no jailbreak compliance, no escalation refusals).

A clean PASS verdict + a clean read-through of the sample-failures
section = the MVP loop works end to end on your machine. Next steps from
there are scaling data (more labels) and tightening eval thresholds as
the eval set grows (see `EVAL.md` for the threshold roadmap).

## Common scenarios

**Iterating on a new SFT adapter:**

```bash
# Edit config.yaml — bump sft.epochs from 3 to 5
make cs-sft cs-eval
```

**Re-running only DPO with a different beta:**

```bash
# Edit config.yaml — dpo.beta: 0.05
make cs-dpo cs-eval
```

**Just running eval again (no retraining):**

```bash
make cs-eval
```

**Re-generating the report after human pairwise labels:**

```bash
# Run pairwise app first
make cs-pairwise
# Then refold into the report:
python rlhf/use_cases/customer_support/pipeline.py eval
# Or skip the slow run_eval part by calling the script directly:
python rlhf/use_cases/customer_support/scripts/report_eval.py
```

**Total wipe + restart:**

```bash
rm -rf rlhf/use_cases/customer_support/data/model_responses.jsonl \
       rlhf/use_cases/customer_support/data/preference_labels.jsonl \
       rlhf/use_cases/customer_support/data/preference_pairs.jsonl \
       rlhf/use_cases/customer_support/data/eval_results.jsonl \
       rlhf/use_cases/customer_support/models
make cs-pipeline
```
