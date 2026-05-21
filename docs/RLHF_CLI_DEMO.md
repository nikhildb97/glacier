# Glacier RLHF CLI — 5-minute cold-start demo

This is the path from a fresh clone to a closed feedback loop. Every command runs from the repo root.

```bash
make cli-build          # builds target/debug/rlhf
target/debug/rlhf init  # creates state/glacier.db + the artifacts/ tree
```

## 1. Register and split a dataset (~10 s)

```bash
target/debug/rlhf data ingest \
    --from rlhf/data/eval.jsonl \
    --name eval-holdout --version v1 \
    --schema eval --bucket raw

target/debug/rlhf data split \
    --name eval-holdout --version v1 \
    --ratios 80/10/10

target/debug/rlhf data list
```

`data ingest` is content-addressable — re-running with the same file is a no-op
on the SHA256. `data split` writes deterministic train/val/test splits keyed
off `--seed`.

## 2. Run a heuristic eval end-to-end (no deps beyond pyyaml) (~5 s)

```bash
target/debug/rlhf eval run \
    --config configs/experiments/eval-smoke.yaml \
    --show-report
```

This spawns `rlhf/workers/eval.py`, which scores each row of `rlhf/data/eval.jsonl`
against an `intended_winner`. The Rust side tails `events.jsonl` into the
`events` and `metrics` tables. Final accuracy lands as the
`holdout_accuracy` metric on the run row.

## 3. Inspect history (~1 s)

```bash
target/debug/rlhf run list --last 5
target/debug/rlhf run show <RUN_ID_PREFIX>
target/debug/rlhf run logs <RUN_ID_PREFIX>
target/debug/rlhf eval report --last 10
target/debug/rlhf report leaderboard --last 10   # markdown
```

`run show` includes the latest 20 metrics per run. `report leaderboard` joins
eval runs to their parent training runs and any model tags, rendered as
markdown.

## 4. Train (once the heavy venv is set up)

The training workers expect `transformers + trl + peft + datasets + torch` in
`rlhf/.venv`. Until those are installed, the workers emit an `end` event with
`status=skipped` instead of crashing — safe to test the lifecycle.

```bash
# foreground (default)
target/debug/rlhf train sft  --config configs/experiments/sft-v1.yaml
target/debug/rlhf train dpo  --config configs/experiments/dpo-v1.yaml --from-sft <SFT_RUN_ID>

# background lane — run one or more `rlhf worker` daemons in other terminals
target/debug/rlhf train sft  --config configs/experiments/sft-v1.yaml --queue --lane gpu0
target/debug/rlhf worker --lane gpu0
```

`--from-sft` resolves the SFT run id by prefix, records it as `parent_run_id`
on the DPO row, and passes `--parent-adapter` to the Python worker so the LoRA
loads on top of the SFT adapter.

## 5. Reward model + serving (the video-routing side)

```bash
target/debug/rlhf train reward --config configs/experiments/reward-v1.yaml
target/debug/rlhf model tag <REWARD_RUN_ID> reward-v1

target/debug/rlhf serve reward                # uvicorn rlhf.server:app on :8090
target/debug/rlhf serve online                # rlhf/scripts/03_online_update.py
```

`serve reward` is a thin wrapper around uvicorn — kill with `Ctrl+C`.
`serve online` is the long-lived updater that polls `routing_feedback`,
SGD-steps the head, and calls `POST /reload` on the running server.

## 6. Label preferences

```bash
target/debug/rlhf data label \
    --candidates rlhf/use_cases/customer_support/data/generations/v1.jsonl \
    --out rlhf/use_cases/customer_support/data/labels.jsonl
```

Launches the Streamlit pairwise labeler at `:8501`. Output is TRL-DPO compatible
(`prompt`, `chosen`, `rejected` per row).

## 7. Tag, cancel, gc

```bash
target/debug/rlhf model tag <RUN_ID> sft-v1 --note "first usable adapter"
target/debug/rlhf model list

target/debug/rlhf run cancel <RUN_ID>   # sends cancel flag; worker daemon SIGTERMs
target/debug/rlhf run gc --older-than 14 --dry-run
target/debug/rlhf run gc --older-than 14   # actually deletes untagged artifact dirs
```

`run gc` only touches untagged runs — any run referenced from the `models` table
is protected.

## 8. Backup

```bash
brew install restic                                                  # one-time
export RESTIC_REPOSITORY="$HOME/Backups/glacier-restic"               # in ~/.zshrc
export RESTIC_PASSWORD_FILE="$HOME/.config/restic-glacier.pw"
restic init                                                          # one-time

./scripts/backup.sh                                                  # daily
```

Without restic configured the script still hot-copies SQLite to
`state/backups/glacier_YYYYMMDD.db` and keeps the last 30.

## Files worth knowing

| Path | What it is |
|---|---|
| `state/glacier.db` | SQLite single-writer source of truth: `runs`, `jobs`, `metrics`, `events`, `datasets`, `models`. |
| `artifacts/runs/<id>/` | Per-run dir: `config.yaml`, `events.jsonl`, `worker.log`, `checkpoints/`, `eval.json`. |
| `artifacts/models/<tag>` | Symlink into a run's `checkpoints/`. The only stable name for a model. |
| `configs/defaults.yaml` | Global defaults merged under each experiment config. |
| `configs/experiments/*.yaml` | One file per experiment; snapshotted into the run dir at launch. |
| `rlhf-cli-rust/` | Rust workspace member; produces `target/debug/rlhf`. |
| `rlhf/workers/` | Python worker contract — common.py + sft/dpo/reward/eval/label_app. |
