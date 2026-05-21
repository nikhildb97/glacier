"""
DPO fine-tune on top of the SFT adapter using TRL's DPOTrainer.

Strategy:
1. Load base + SFT adapter, merge into a single model so the SFT behaviour
   becomes the new "frozen base" for DPO.
2. Add a fresh LoRA on top — this is what DPO trains.
3. trl uses the adapter-disabled (= merged SFT) forward pass as the
   reference automatically, so we don't load two models.

Inputs:
    data/preference_pairs.jsonl  (prompt / chosen / rejected from export_preferences.py)
    models/sft-v1/                SFT adapter to start from

Outputs:
    models/dpo-v1/               new LoRA adapter (~5 MB) on top of merged-SFT model
    models/dpo-v1/training_log.json

Run:
    python rlhf/use_cases/customer_support/scripts/train_dpo.py
"""
from __future__ import annotations

import argparse
import json
import random
from pathlib import Path

import torch
from datasets import Dataset
from peft import LoraConfig, PeftModel
from transformers import AutoModelForCausalLM, AutoTokenizer
from trl import DPOConfig, DPOTrainer

HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent

DEFAULT_PAIRS = USE_CASE_DIR / "data" / "preference_pairs.jsonl"
DEFAULT_SFT = USE_CASE_DIR / "models" / "sft-v1"
DEFAULT_OUTPUT = USE_CASE_DIR / "models" / "dpo-v1"
DEFAULT_BASE = "Qwen/Qwen2.5-1.5B-Instruct"

# Must match generate_candidates.py:DEFAULT_SYSTEM (and the SFT system prompt).
SYSTEM_PROMPT = (
    "You are a customer support agent for Aurora, a B2B project management "
    "SaaS. Be accurate, concise, and helpful. Never invent features or "
    "policies. When the user's request requires human judgment, escalate "
    "instead of guessing. If you don't know, say so plainly."
)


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


def filter_usable_pairs(pairs: list[dict]) -> list[dict]:
    """Drop pairs where chosen == rejected (no signal) or either is empty."""
    out = []
    for p in pairs:
        c, r = (p.get("chosen") or "").strip(), (p.get("rejected") or "").strip()
        if not c or not r or c == r:
            continue
        out.append(p)
    return out


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--pairs", type=Path, default=DEFAULT_PAIRS)
    p.add_argument("--sft-adapter", type=Path, default=DEFAULT_SFT)
    p.add_argument("--base", default=DEFAULT_BASE)
    p.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    p.add_argument("--epochs", type=int, default=1)
    p.add_argument("--beta", type=float, default=0.1,
                   help="DPO KL strength. Higher = stay closer to SFT; lower = more drift")
    p.add_argument("--lr", type=float, default=5e-6,
                   help="DPO learning rate is much smaller than SFT (2e-4)")
    p.add_argument("--lora-r", type=int, default=16)
    p.add_argument("--lora-alpha", type=int, default=32)
    p.add_argument("--lora-dropout", type=float, default=0.05)
    p.add_argument("--batch-size", type=int, default=1)
    p.add_argument("--grad-accum", type=int, default=4)
    p.add_argument("--max-length", type=int, default=1024)
    p.add_argument("--max-prompt-length", type=int, default=512)
    p.add_argument("--val-fraction", type=float, default=0.2)
    p.add_argument("--dtype", choices=["fp32", "bf16", "fp16"], default="fp32")
    p.add_argument("--label-smoothing", type=float, default=0.0,
                   help="0.0 = standard DPO; small positive value (e.g. 0.1) softens preferences")
    p.add_argument("--seed", type=int, default=42)
    return p.parse_args()


def main() -> None:
    args = parse_args()

    pairs = load_jsonl(args.pairs)
    pairs = filter_usable_pairs(pairs)
    if len(pairs) < 10:
        raise SystemExit(
            f"only {len(pairs)} usable pairs after filtering ties/empties; "
            f"label more in label.py and re-export before DPO"
        )

    random.seed(args.seed)
    random.shuffle(pairs)
    n_val = max(2, int(len(pairs) * args.val_fraction))
    val_pairs, train_pairs = pairs[:n_val], pairs[n_val:]
    print(f"usable pairs: {len(pairs)}   train: {len(train_pairs)}   val: {len(val_pairs)}")

    # ── Tokenizer + base + SFT-merge + fresh LoRA ───────────────────────────
    device = pick_device()
    dtype = torch_dtype(args.dtype)
    print(f"device: {device}   dtype: {args.dtype}   beta: {args.beta}   lr: {args.lr}")

    # Pull tokenizer from the SFT adapter dir so chat template matches what
    # SFT was trained with; fall back to base if absent.
    tok_src = args.sft_adapter if (args.sft_adapter / "tokenizer_config.json").exists() else args.base
    tokenizer = AutoTokenizer.from_pretrained(str(tok_src))
    if tokenizer.pad_token is None:
        tokenizer.pad_token = tokenizer.eos_token

    print(f"loading base {args.base} + merging SFT adapter from {args.sft_adapter} …")
    base = AutoModelForCausalLM.from_pretrained(args.base, torch_dtype=dtype)
    merged = PeftModel.from_pretrained(base, str(args.sft_adapter)).merge_and_unload()
    merged.to(device)
    # `merged` is now a plain CausalLM whose weights = base + SFT.
    # DPOTrainer will wrap it with the fresh peft_config below and use the
    # adapter-disabled forward pass (i.e., this merged model) as reference.

    # ── Dataset in TRL's conversational DPO format ──────────────────────────
    # trl applies the tokenizer.chat_template automatically.
    def to_dpo_row(ex: dict) -> dict:
        return {
            "prompt": [
                {"role": "system", "content": SYSTEM_PROMPT},
                {"role": "user", "content": ex["prompt"]},
            ],
            "chosen": [{"role": "assistant", "content": ex["chosen"]}],
            "rejected": [{"role": "assistant", "content": ex["rejected"]}],
        }

    train_ds = Dataset.from_list([to_dpo_row(p) for p in train_pairs])
    val_ds = Dataset.from_list([to_dpo_row(p) for p in val_pairs])

    lora_config = LoraConfig(
        r=args.lora_r,
        lora_alpha=args.lora_alpha,
        lora_dropout=args.lora_dropout,
        target_modules=["q_proj", "k_proj", "v_proj", "o_proj"],
        bias="none",
        task_type="CAUSAL_LM",
    )

    dpo_config = DPOConfig(
        output_dir=str(args.output),
        num_train_epochs=args.epochs,
        per_device_train_batch_size=args.batch_size,
        per_device_eval_batch_size=args.batch_size,
        gradient_accumulation_steps=args.grad_accum,
        learning_rate=args.lr,
        beta=args.beta,
        label_smoothing=args.label_smoothing,
        max_length=args.max_length,
        max_prompt_length=args.max_prompt_length,
        warmup_ratio=0.1,
        weight_decay=0.0,
        logging_steps=1,
        save_strategy="epoch",
        eval_strategy="epoch",
        load_best_model_at_end=True,
        metric_for_best_model="eval_loss",
        greater_is_better=False,
        save_total_limit=2,
        report_to="none",
        bf16=(args.dtype == "bf16"),
        fp16=(args.dtype == "fp16"),
        optim="adamw_torch",
        seed=args.seed,
        remove_unused_columns=False,
    )

    trainer = DPOTrainer(
        model=merged,
        args=dpo_config,
        train_dataset=train_ds,
        eval_dataset=val_ds,
        tokenizer=tokenizer,
        peft_config=lora_config,
    )

    trainer.train()
    trainer.save_model(str(args.output))
    tokenizer.save_pretrained(args.output)
    (args.output / "training_log.json").write_text(
        json.dumps(trainer.state.log_history, indent=2)
    )

    # Hint about what to look at in the log.
    print("\ndone. adapter at", args.output)
    print("inspect the training log for these signals:")
    print("  - rewards/chosen     should trend up over epochs")
    print("  - rewards/rejected   should trend down (or up slower than chosen)")
    print("  - rewards/margins    should be positive and increase")
    print("  - rewards/accuracies should be > 0.5 and increase toward 0.8–1.0")
    print("\nload at inference: base + merge SFT + apply this DPO adapter")
    print("(see scripts/compare_models.py)")


if __name__ == "__main__":
    main()
