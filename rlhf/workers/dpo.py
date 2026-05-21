"""Preference fine-tune worker (TRL DPOTrainer + PEFT LoRA).

Builds on top of an SFT adapter (passed via --parent-adapter by the Rust CLI when
`rlhf train dpo --from-sft <run>` is used). The DPO trainer learns from
preference pairs in:
    {"prompt": str, "chosen": str, "rejected": str}

Config keys (see configs/experiments/dpo-v1.yaml for an example):
    base_model:        HF repo id of the base (the SFT adapter is layered on top)
    dataset:           path to preference JSONL
    epochs:            float, default 1
    beta:              float, default 0.1
    learning_rate:     float, default 5e-5
    batch_size:        int, default 1
    grad_accum:        int, default 4
    lora:              same shape as sft worker
    max_length:        int, default 1024
    seed:              int, default 42

Saves the merged DPO LoRA adapter to <artifact_dir>/checkpoints/.
"""
from __future__ import annotations

import argparse
import sys
from pathlib import Path
from typing import Any

from rlhf.workers.common import (
    WorkerArgs,
    load_config,
    seed_all,
    worker_lifecycle,
)


def _parse_extra(argv: list[str] | None = None) -> dict[str, str | None]:
    """Parse worker-specific extras the CLI may pass after the common args."""
    p = argparse.ArgumentParser(add_help=False)
    p.add_argument("--run-id")
    p.add_argument("--config")
    p.add_argument("--artifact-dir")
    p.add_argument("--parent-adapter", default=None, type=str)
    p.add_argument("--resume-from", default=None, type=str)
    a, _ = p.parse_known_args(argv)
    return {"parent_adapter": a.parent_adapter, "resume_from": a.resume_from}


def _import_or_skip(em):
    try:
        import torch  # noqa: F401
        from datasets import load_dataset
        from peft import LoraConfig, PeftModel, get_peft_model
        from transformers import AutoModelForCausalLM, AutoTokenizer
        from trl import DPOConfig, DPOTrainer
        return (
            AutoTokenizer,
            AutoModelForCausalLM,
            LoraConfig,
            PeftModel,
            get_peft_model,
            (DPOConfig, DPOTrainer, load_dataset),
        )
    except ImportError as e:
        em.log(
            f"missing dep ({e.name}); install transformers + trl + peft + datasets in rlhf/.venv",
            level="error",
        )
        em.emit("end", status="skipped", reason=f"missing dep: {e.name}")
        return None


def main() -> int:
    args = WorkerArgs.parse()
    extras = _parse_extra()
    cfg = load_config(args.config_path)
    seed_all(int(cfg.get("seed", 42)))

    with worker_lifecycle(args, kind="dpo") as em:
        em.log(f"config={cfg}  parent_adapter={extras['parent_adapter']}")
        imports = _import_or_skip(em)
        if imports is None:
            return 0
        (
            AutoTokenizer,
            AutoModelForCausalLM,
            LoraConfig,
            PeftModel,
            get_peft_model,
            trl_pack,
        ) = imports
        DPOConfig, DPOTrainer, load_dataset = trl_pack

        base_model = cfg["base_model"]
        dataset_path = Path(cfg["dataset"])
        if not dataset_path.is_absolute():
            dataset_path = Path.cwd() / dataset_path
        out_dir = args.artifact_dir / "checkpoints"
        out_dir.mkdir(parents=True, exist_ok=True)

        em.log(f"loading tokenizer + base model: {base_model}")
        tok = AutoTokenizer.from_pretrained(base_model, use_fast=True)
        if tok.pad_token is None:
            tok.pad_token = tok.eos_token
        model = AutoModelForCausalLM.from_pretrained(base_model)

        parent_adapter = extras["parent_adapter"]
        if parent_adapter and Path(parent_adapter).exists():
            em.log(f"loading parent SFT adapter from {parent_adapter}")
            model = PeftModel.from_pretrained(model, parent_adapter, is_trainable=True)
        else:
            em.log("no parent SFT adapter — applying a fresh LoRA on top of the base")
            lora_cfg = cfg.get("lora", {}) or {}
            peft_cfg = LoraConfig(
                r=int(lora_cfg.get("r", 16)),
                lora_alpha=int(lora_cfg.get("alpha", 32)),
                lora_dropout=float(lora_cfg.get("dropout", 0.05)),
                target_modules=lora_cfg.get("target_modules", ["q_proj", "v_proj"]),
                task_type="CAUSAL_LM",
            )
            model = get_peft_model(model, peft_cfg)
        em.log(f"trainable params: {sum(p.numel() for p in model.parameters() if p.requires_grad)}")

        em.log(f"loading preferences: {dataset_path}")
        ds = load_dataset("json", data_files=str(dataset_path), split="train")

        dpo_args = DPOConfig(
            output_dir=str(out_dir),
            num_train_epochs=float(cfg.get("epochs", 1)),
            per_device_train_batch_size=int(cfg.get("batch_size", 1)),
            gradient_accumulation_steps=int(cfg.get("grad_accum", 4)),
            learning_rate=float(cfg.get("learning_rate", 5e-5)),
            logging_steps=int(cfg.get("logging_steps", 10)),
            save_strategy="epoch",
            report_to=[],
            beta=float(cfg.get("beta", 0.1)),
            max_length=int(cfg.get("max_length", 1024)),
            seed=int(cfg.get("seed", 42)),
            bf16=bool(cfg.get("bf16", True)),
        )

        class _EmCb:
            def on_log(self_inner, args_, state, control, logs=None, **kw):  # noqa: N803
                if not logs:
                    return
                step = int(state.global_step)
                for k, v in logs.items():
                    try:
                        em.metric(k, float(v), step=step)
                    except (TypeError, ValueError):
                        pass

        trainer = DPOTrainer(
            model=model,
            args=dpo_args,
            train_dataset=ds,
            processing_class=tok,
            callbacks=[_EmCb()],
        )
        resume_from = extras["resume_from"]
        if resume_from and Path(resume_from).exists():
            em.log(f"resuming DPO from checkpoint dir: {resume_from}")
            trainer.train(resume_from_checkpoint=resume_from)
        else:
            em.log("training (DPO, fresh)")
            trainer.train()
        em.log(f"saving DPO adapter -> {out_dir}")
        trainer.save_model(str(out_dir))
        em.artifact("adapter", out_dir, format="peft", parent=parent_adapter or "")

    return 0


if __name__ == "__main__":
    sys.exit(main())
