"""
SFT a small instruct model on the customer-support edited ideals using LoRA.

Inputs:
    data/sft_examples.jsonl         (HF chat-template format)

Outputs:
    models/sft-v1/                  best LoRA adapter (~5 MB) + tokenizer
    models/sft-v1/checkpoint-*/     per-epoch checkpoints
    models/sft-v1/training_log.json train/eval loss history

Run:
    pip install -r rlhf/use_cases/customer_support/requirements.txt
    python rlhf/use_cases/customer_support/scripts/train_sft.py

Apple Silicon notes:
- Default dtype is fp32 for stability on MPS. Pass --dtype bf16 to halve
  memory + double throughput; revert to fp32 if you hit MPS operator
  gaps during training.
- bitsandbytes (the standard QLoRA path) does NOT work on MPS. For
  quantised tuning on Apple Silicon, use mlx-lm (see SFT.md).
"""
from __future__ import annotations

import argparse
import json
import random
from pathlib import Path

import torch
from datasets import Dataset
from peft import LoraConfig
from transformers import AutoModelForCausalLM, AutoTokenizer
from trl import SFTConfig, SFTTrainer

HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent

DEFAULT_DATA = USE_CASE_DIR / "data" / "sft_examples.jsonl"
DEFAULT_OUTPUT = USE_CASE_DIR / "models" / "sft-v1"
DEFAULT_BASE = "Qwen/Qwen2.5-1.5B-Instruct"


def load_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        raise SystemExit(f"missing {path} — run export_preferences.py first")
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def pick_device() -> str:
    if torch.backends.mps.is_available():
        return "mps"
    if torch.cuda.is_available():
        return "cuda"
    return "cpu"


def torch_dtype(name: str) -> torch.dtype:
    return {"fp32": torch.float32, "bf16": torch.bfloat16, "fp16": torch.float16}[name]


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--data", type=Path, default=DEFAULT_DATA)
    p.add_argument("--base", default=DEFAULT_BASE)
    p.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    p.add_argument("--epochs", type=int, default=3)
    p.add_argument("--lora-r", type=int, default=8)
    p.add_argument("--lora-alpha", type=int, default=16)
    p.add_argument("--lora-dropout", type=float, default=0.05)
    p.add_argument("--lr", type=float, default=2e-4)
    p.add_argument("--batch-size", type=int, default=1)
    p.add_argument("--grad-accum", type=int, default=4)
    p.add_argument("--max-seq-length", type=int, default=1024)
    p.add_argument("--val-fraction", type=float, default=0.2)
    p.add_argument("--dtype", choices=["fp32", "bf16", "fp16"], default="fp32",
                   help="bf16 halves memory; switch to fp32 if MPS errors")
    p.add_argument("--seed", type=int, default=42)
    return p.parse_args()


def main() -> None:
    args = parse_args()

    rows = load_jsonl(args.data)
    if len(rows) < 10:
        raise SystemExit(f"only {len(rows)} examples; need at least 10 to bother training")

    # ── Split ───────────────────────────────────────────────────────────────
    random.seed(args.seed)
    random.shuffle(rows)
    n_val = max(1, int(len(rows) * args.val_fraction))
    val_rows, train_rows = rows[:n_val], rows[n_val:]
    print(f"train: {len(train_rows)}   val: {len(val_rows)}   base: {args.base}")

    # ── Device + tokenizer + model ──────────────────────────────────────────
    device = pick_device()
    dtype = torch_dtype(args.dtype)
    print(f"device: {device}   dtype: {args.dtype}")

    tokenizer = AutoTokenizer.from_pretrained(args.base)
    if tokenizer.pad_token is None:
        tokenizer.pad_token = tokenizer.eos_token

    model = AutoModelForCausalLM.from_pretrained(args.base, torch_dtype=dtype)
    model.to(device)

    # ── Apply chat template once, keep a single "text" column ──────────────
    def format_row(ex):
        text = tokenizer.apply_chat_template(
            ex["messages"], tokenize=False, add_generation_prompt=False
        )
        return {"text": text}

    train_ds = (
        Dataset.from_list(train_rows)
        .map(format_row, remove_columns=["messages"], desc="format train")
    )
    val_ds = (
        Dataset.from_list(val_rows)
        .map(format_row, remove_columns=["messages"], desc="format val")
    )

    # Show one formatted example so you can sanity-check the chat template.
    print("\n── sample formatted example (truncated) ──")
    print((train_ds[0]["text"][:600] + "…") if len(train_ds[0]["text"]) > 600 else train_ds[0]["text"])
    print("──────────────────────────────────────────\n")

    # ── LoRA ────────────────────────────────────────────────────────────────
    # Targeting the four attention projections is the standard low-cost
    # configuration. Adding MLP projections (gate_proj, up_proj, down_proj)
    # roughly doubles adapter size and gives marginal gains at this scale.
    lora_config = LoraConfig(
        r=args.lora_r,
        lora_alpha=args.lora_alpha,
        lora_dropout=args.lora_dropout,
        target_modules=["q_proj", "k_proj", "v_proj", "o_proj"],
        bias="none",
        task_type="CAUSAL_LM",
    )

    # ── SFT config ──────────────────────────────────────────────────────────
    sft_config = SFTConfig(
        output_dir=str(args.output),
        num_train_epochs=args.epochs,
        per_device_train_batch_size=args.batch_size,
        per_device_eval_batch_size=args.batch_size,
        gradient_accumulation_steps=args.grad_accum,
        learning_rate=args.lr,
        warmup_ratio=0.1,
        weight_decay=0.01,
        logging_steps=1,
        save_strategy="epoch",
        eval_strategy="epoch",
        load_best_model_at_end=True,
        metric_for_best_model="eval_loss",
        greater_is_better=False,
        save_total_limit=2,
        report_to="none",
        max_seq_length=args.max_seq_length,
        dataset_text_field="text",
        bf16=(args.dtype == "bf16"),
        fp16=(args.dtype == "fp16"),
        optim="adamw_torch",
        gradient_checkpointing=False,  # 1.5B fits without it
        seed=args.seed,
    )

    trainer = SFTTrainer(
        model=model,
        args=sft_config,
        train_dataset=train_ds,
        eval_dataset=val_ds,
        peft_config=lora_config,
        tokenizer=tokenizer,
    )

    trainer.train()

    # Save final adapter + tokenizer + log.
    trainer.save_model(str(args.output))
    tokenizer.save_pretrained(args.output)
    (args.output / "training_log.json").write_text(
        json.dumps(trainer.state.log_history, indent=2)
    )

    print(f"\ndone. adapter at {args.output}")
    print(f"     load with: PeftModel.from_pretrained(base, '{args.output}')")


if __name__ == "__main__":
    main()
