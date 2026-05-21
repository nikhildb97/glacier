"""Supervised fine-tune worker (TRL SFTTrainer + PEFT LoRA).

Config keys (see configs/experiments/sft-v1.yaml for an example):
    base_model:        HF repo id, e.g. "Qwen/Qwen2.5-1.5B-Instruct"
    dataset:           path to a JSONL with HF chat-template rows:
                       {"messages": [{"role": "user", "content": ...},
                                     {"role": "assistant", "content": ...}]}
    max_length:        int, default 1024
    epochs:            float, default 3
    learning_rate:     float, default 2e-4
    batch_size:        int (per device), default 1
    grad_accum:        int, default 4
    lora:
      r: 8
      alpha: 16
      dropout: 0.05
      target_modules: ["q_proj", "v_proj"]
    seed:              int, default 42

Outputs land in <artifact_dir>/checkpoints/ as a PEFT adapter.

Heavy deps (torch, transformers, trl, peft, datasets) are imported lazily so
that missing deps surface as a friendly "end" event with status=skipped, instead
of crashing the worker before the lifecycle event is emitted.
"""
from __future__ import annotations

import sys
from pathlib import Path
from typing import Any

import argparse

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
    p.add_argument("--resume-from", default=None, type=str)
    a, _ = p.parse_known_args(argv)
    return {"resume_from": a.resume_from}


def _import_or_skip(em) -> tuple[Any, Any, Any, Any, Any] | None:
    try:
        import torch  # noqa: F401
        from datasets import load_dataset
        from peft import LoraConfig, get_peft_model
        from transformers import AutoModelForCausalLM, AutoTokenizer
        from trl import SFTConfig, SFTTrainer
        return AutoTokenizer, AutoModelForCausalLM, LoraConfig, get_peft_model, (SFTConfig, SFTTrainer, load_dataset)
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

    with worker_lifecycle(args, kind="sft") as em:
        em.log(f"config={cfg}  resume_from={extras['resume_from']}")
        imports = _import_or_skip(em)
        if imports is None:
            return 0  # graceful no-op; status logged
        AutoTokenizer, AutoModelForCausalLM, LoraConfig, get_peft_model, trl_pack = imports
        SFTConfig, SFTTrainer, load_dataset = trl_pack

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

        lora_cfg = cfg.get("lora", {}) or {}
        peft_cfg = LoraConfig(
            r=int(lora_cfg.get("r", 8)),
            lora_alpha=int(lora_cfg.get("alpha", 16)),
            lora_dropout=float(lora_cfg.get("dropout", 0.05)),
            target_modules=lora_cfg.get("target_modules", ["q_proj", "v_proj"]),
            task_type="CAUSAL_LM",
        )
        model = get_peft_model(model, peft_cfg)
        em.log(f"trainable params: {sum(p.numel() for p in model.parameters() if p.requires_grad)}")

        em.log(f"loading dataset: {dataset_path}")
        ds = load_dataset("json", data_files=str(dataset_path), split="train")

        # Format messages with the tokenizer chat template; TRL will tokenize.
        def fmt(row: dict[str, Any]) -> dict[str, str]:
            msgs = row.get("messages") or []
            return {"text": tok.apply_chat_template(msgs, tokenize=False, add_generation_prompt=False)}

        ds = ds.map(fmt, remove_columns=[c for c in ds.column_names if c != "messages"])

        sft_args = SFTConfig(
            output_dir=str(out_dir),
            num_train_epochs=float(cfg.get("epochs", 3)),
            per_device_train_batch_size=int(cfg.get("batch_size", 1)),
            gradient_accumulation_steps=int(cfg.get("grad_accum", 4)),
            learning_rate=float(cfg.get("learning_rate", 2e-4)),
            logging_steps=int(cfg.get("logging_steps", 10)),
            save_strategy="epoch",
            report_to=[],
            max_seq_length=int(cfg.get("max_length", 1024)),
            bf16=bool(cfg.get("bf16", True)),
            seed=int(cfg.get("seed", 42)),
        )

        class _EmCb:
            """Tiny callback that mirrors TrainerState logs into events.jsonl."""
            def on_log(self_inner, args_, state, control, logs=None, **kw):  # noqa: N803
                if not logs:
                    return
                step = int(state.global_step)
                for k, v in logs.items():
                    try:
                        em.metric(k, float(v), step=step)
                    except (TypeError, ValueError):
                        pass

        trainer = SFTTrainer(
            model=model,
            args=sft_args,
            train_dataset=ds,
            processing_class=tok,
            callbacks=[_EmCb()],
        )
        resume_from = extras["resume_from"]
        if resume_from and Path(resume_from).exists():
            em.log(f"resuming from checkpoint dir: {resume_from}")
            trainer.train(resume_from_checkpoint=resume_from)
        else:
            em.log("training (fresh)")
            trainer.train()
        em.log(f"saving adapter -> {out_dir}")
        trainer.save_model(str(out_dir))
        em.artifact("adapter", out_dir, format="peft")

    return 0


if __name__ == "__main__":
    sys.exit(main())
