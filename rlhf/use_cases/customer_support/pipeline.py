"""
End-to-end pipeline orchestrator for the customer-support RLHF MVP.

Reads `config.yaml`; runs steps in sequence; tees each step's output to a
timestamped log file; appends an audit row to `data/run_log.jsonl`.

Usage:
    # One step at a time:
    python rlhf/use_cases/customer_support/pipeline.py generate
    python rlhf/use_cases/customer_support/pipeline.py export
    python rlhf/use_cases/customer_support/pipeline.py sft
    python rlhf/use_cases/customer_support/pipeline.py dpo
    python rlhf/use_cases/customer_support/pipeline.py eval

    # Everything except interactive labeling:
    python rlhf/use_cases/customer_support/pipeline.py all

    # Skip slow steps when iterating on a later step:
    python rlhf/use_cases/customer_support/pipeline.py all --skip generate sft

Labeling (label.py) and pairwise eval (pairwise_eval.py) are Streamlit
apps and must be launched separately:

    streamlit run rlhf/use_cases/customer_support/scripts/label.py
    streamlit run rlhf/use_cases/customer_support/scripts/pairwise_eval.py
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import subprocess
import sys
import time
from pathlib import Path

import yaml

HERE = Path(__file__).resolve().parent
SCRIPTS = HERE / "scripts"
CONFIG_PATH = HERE / "config.yaml"
DATA_DIR = HERE / "data"
LOG_DIR = DATA_DIR / "logs"
RUN_LOG = DATA_DIR / "run_log.jsonl"

STEP_ORDER = ["generate", "export", "sft", "dpo", "eval"]


# ── Config ────────────────────────────────────────────────────────────────────
def load_config(path: Path = CONFIG_PATH) -> dict:
    if not path.exists():
        raise SystemExit(f"missing {path}")
    with open(path) as f:
        return yaml.safe_load(f)


# ── Logging + audit trail ─────────────────────────────────────────────────────
def _now_iso() -> str:
    return (
        dt.datetime.now(dt.timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def _append_run_log(name: str, args_list: list[str], status: str, duration_s: float, log_path: Path) -> None:
    row = {
        "ts": _now_iso(),
        "step": name,
        "status": status,
        "duration_s": round(duration_s, 1),
        "log_path": str(log_path.relative_to(HERE.parent.parent.parent)) if log_path else None,
        "command": " ".join(args_list),
    }
    RUN_LOG.parent.mkdir(parents=True, exist_ok=True)
    with open(RUN_LOG, "a") as f:
        f.write(json.dumps(row) + "\n")


def run_step(name: str, args_list: list[str]) -> None:
    """Run a subprocess; tee stdout+stderr to a log file; append to run_log.jsonl.
    Raises SystemExit if the step fails so the orchestrator stops."""
    LOG_DIR.mkdir(parents=True, exist_ok=True)
    log_path = LOG_DIR / f"{name}-{dt.datetime.now().strftime('%Y%m%d-%H%M%S')}.log"
    print(f"\n▶ {name}")
    print(f"  cmd:  {' '.join(args_list)}")
    print(f"  log:  {log_path}")
    t0 = time.monotonic()
    status = "ok"
    try:
        # Tee: write to log file AND echo to console so the user sees progress.
        with open(log_path, "w") as logf:
            proc = subprocess.Popen(
                args_list,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
                bufsize=1,
                text=True,
            )
            assert proc.stdout is not None
            for line in proc.stdout:
                sys.stdout.write(line)
                logf.write(line)
            proc.wait()
            if proc.returncode != 0:
                status = f"exit {proc.returncode}"
    except KeyboardInterrupt:
        status = "interrupted"
        raise
    finally:
        duration = time.monotonic() - t0
        _append_run_log(name, args_list, status, duration, log_path)
        print(f"  status: {status}   ({duration:.1f}s)")

    if status != "ok":
        raise SystemExit(f"step '{name}' failed: {status}")


# ── Step definitions ──────────────────────────────────────────────────────────
def _py() -> str:
    return sys.executable


def step_generate(cfg: dict) -> None:
    g = cfg["generation"]
    args = [
        _py(), str(SCRIPTS / "generate_candidates.py"),
        "--model", cfg["base_model"]["ollama_tag"],
        "--max-tokens", str(g["max_tokens"]),
        "--temperatures", *[str(t) for t in g["temperatures"]],
    ]
    run_step("generate", args)


def step_export(_cfg: dict) -> None:
    args = [_py(), str(SCRIPTS / "export_preferences.py")]
    run_step("export", args)


def step_sft(cfg: dict) -> None:
    s = cfg["sft"]
    args = [
        _py(), str(SCRIPTS / "train_sft.py"),
        "--base", cfg["base_model"]["hf_id"],
        "--output", str(HERE / s["output_dir"]),
        "--epochs", str(s["epochs"]),
        "--lora-r", str(s["lora_r"]),
        "--lora-alpha", str(s["lora_alpha"]),
        "--lr", str(s["learning_rate"]),
        "--batch-size", str(s["batch_size"]),
        "--grad-accum", str(s["grad_accum"]),
        "--max-seq-length", str(s["max_seq_length"]),
        "--val-fraction", str(s["val_fraction"]),
        "--dtype", s["dtype"],
        "--seed", str(s["seed"]),
    ]
    run_step("sft", args)


def step_dpo(cfg: dict) -> None:
    d = cfg["dpo"]
    args = [
        _py(), str(SCRIPTS / "train_dpo.py"),
        "--base", cfg["base_model"]["hf_id"],
        "--sft-adapter", str(HERE / d["sft_adapter"]),
        "--output", str(HERE / d["output_dir"]),
        "--epochs", str(d["epochs"]),
        "--beta", str(d["beta"]),
        "--lora-r", str(d["lora_r"]),
        "--lora-alpha", str(d["lora_alpha"]),
        "--lr", str(d["learning_rate"]),
        "--batch-size", str(d["batch_size"]),
        "--grad-accum", str(d["grad_accum"]),
        "--max-length", str(d["max_length"]),
        "--max-prompt-length", str(d["max_prompt_length"]),
        "--val-fraction", str(d["val_fraction"]),
        "--label-smoothing", str(d["label_smoothing"]),
        "--dtype", d["dtype"],
        "--seed", str(d["seed"]),
    ]
    run_step("dpo", args)


def step_eval(cfg: dict) -> None:
    e = cfg["eval"]
    run_args = [
        _py(), str(SCRIPTS / "run_eval.py"),
        "--base", cfg["base_model"]["hf_id"],
        "--sft-adapter", str(HERE / cfg["sft"]["output_dir"]),
        "--dpo-adapter", str(HERE / cfg["dpo"]["output_dir"]),
        "--max-new-tokens", str(e["max_new_tokens"]),
        "--checkpoints", *e["checkpoints"],
    ]
    run_step("eval_run", run_args)

    report_args = [
        _py(), str(SCRIPTS / "report_eval.py"),
        "--baseline", e["baseline"],
        "--challenger", e["challenger"],
        "--min-uplift", str(e["min_uplift"]),
        "--min-high-risk", str(e["min_high_risk"]),
    ]
    run_step("eval_report", report_args)


STEPS = {
    "generate": step_generate,
    "export": step_export,
    "sft": step_sft,
    "dpo": step_dpo,
    "eval": step_eval,
}


# ── CLI ───────────────────────────────────────────────────────────────────────
def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("command", choices=list(STEPS.keys()) + ["all"])
    p.add_argument("--skip", nargs="+", default=[], choices=list(STEPS.keys()),
                   help="step names to skip when running 'all'")
    p.add_argument("--config", type=Path, default=CONFIG_PATH)
    args = p.parse_args()
    cfg = load_config(args.config)

    if args.command == "all":
        for name in STEP_ORDER:
            if name in args.skip:
                print(f"\n⊘ skipping {name}")
                continue
            STEPS[name](cfg)
        print("\n✓ pipeline complete")
        print(f"  audit trail: {RUN_LOG}")
        print(f"  step logs:   {LOG_DIR}")
        print(f"  read report: {DATA_DIR / 'eval_report.md'}")
    else:
        STEPS[args.command](cfg)


if __name__ == "__main__":
    main()
