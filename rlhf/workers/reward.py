"""Reward-head training worker (sentence-transformer features + tiny MLP, DPO loss).

Thin lifecycle wrapper that delegates the actual training to the existing script
at `rlhf/scripts/02_train_reward_model.py`. We do this instead of duplicating
the model code so the FastAPI server (`rlhf/server.py`) keeps loading the same
`reward_head.pkl` artifact.

Config keys (optional — the underlying script reads defaults from rlhf.db):
    prefs_path:        path to preference JSONL (defaults to rlhf/data/preferences_synthetic.jsonl)
    epochs:            int
    learning_rate:     float
    batch_size:        int
    beta:              float
    output_path:       defaults to rlhf/models/reward_head.pkl
    seed:              int, default 42

Outputs:
    rlhf/models/reward_head.pkl       (consumed by rlhf/server.py)
    <artifact_dir>/reward_head.pkl    (run-scoped copy)
"""
from __future__ import annotations

import runpy
import shutil
import sys
from pathlib import Path

from rlhf.workers.common import (
    WorkerArgs,
    load_config,
    seed_all,
    worker_lifecycle,
)


def main() -> int:
    args = WorkerArgs.parse()
    cfg = load_config(args.config_path)
    seed_all(int(cfg.get("seed", 42)))

    with worker_lifecycle(args, kind="reward") as em:
        em.log(f"config={cfg}")

        for key, env_name in [
            ("prefs_path", "RLHF_PREFS_PATH"),
            ("epochs", "RLHF_EPOCHS"),
            ("learning_rate", "RLHF_LR"),
            ("batch_size", "RLHF_BATCH"),
            ("beta", "RLHF_BETA"),
            ("output_path", "RLHF_OUTPUT_PATH"),
        ]:
            if key in cfg:
                import os
                os.environ[env_name] = str(cfg[key])

        script = Path("rlhf/scripts/02_train_reward_model.py")
        if not script.exists():
            em.log(f"trainer script not found at {script}", level="error")
            em.emit("end", status="failed", reason="missing trainer script")
            return 1

        em.log(f"delegating to {script}")
        try:
            runpy.run_path(str(script), run_name="__main__")
        except SystemExit as e:
            code = int(e.code) if isinstance(e.code, int) else 0
            if code != 0:
                em.emit("end", status="failed", exit_code=code)
                return code

        canonical = Path(cfg.get("output_path", "rlhf/models/reward_head.pkl"))
        if canonical.exists():
            run_copy = args.artifact_dir / "reward_head.pkl"
            shutil.copy2(canonical, run_copy)
            em.artifact("reward_head", run_copy, format="pkl", canonical=str(canonical))
            em.log(f"saved reward head -> {run_copy}")
        else:
            em.log(f"warning: expected {canonical} after training, not found", level="warn")

    return 0


if __name__ == "__main__":
    sys.exit(main())
