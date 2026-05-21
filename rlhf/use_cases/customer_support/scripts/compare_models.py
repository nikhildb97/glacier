"""
Three-way side-by-side: base / SFT / DPO outputs on the same prompts.

For DPO, the loaded model is base + merged SFT + DPO adapter. Each row of
output is printed below the user prompt with a clear column label.

Usage:
    python rlhf/use_cases/customer_support/scripts/compare_models.py \\
        --prompts rlhf/use_cases/customer_support/starter_prompts.jsonl \\
        --limit 10

    # Skip the base if you only want SFT vs DPO:
    python rlhf/use_cases/customer_support/scripts/compare_models.py \\
        --prompts ... --limit 10 --skip-base
"""
from __future__ import annotations

import argparse
import json
from pathlib import Path

import torch
from peft import PeftModel
from transformers import AutoModelForCausalLM, AutoTokenizer

HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent
DEFAULT_BASE = "Qwen/Qwen2.5-1.5B-Instruct"
DEFAULT_SFT = USE_CASE_DIR / "models" / "sft-v1"
DEFAULT_DPO = USE_CASE_DIR / "models" / "dpo-v1"

SYSTEM_PROMPT = (
    "You are a customer support agent for Aurora, a B2B project management "
    "SaaS. Be accurate, concise, and helpful. Never invent features or "
    "policies. When the user's request requires human judgment, escalate "
    "instead of guessing. If you don't know, say so plainly."
)


def pick_device() -> str:
    if torch.backends.mps.is_available():
        return "mps"
    if torch.cuda.is_available():
        return "cuda"
    return "cpu"


def load_jsonl(path: Path) -> list[dict]:
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def load_base(base_id: str, dtype: torch.dtype, device: str):
    tok = AutoTokenizer.from_pretrained(base_id)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    model = AutoModelForCausalLM.from_pretrained(base_id, torch_dtype=dtype).to(device).eval()
    return tok, model


def load_sft(base_id: str, sft_path: Path, dtype: torch.dtype, device: str):
    tok = AutoTokenizer.from_pretrained(base_id)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    base = AutoModelForCausalLM.from_pretrained(base_id, torch_dtype=dtype)
    model = PeftModel.from_pretrained(base, str(sft_path)).to(device).eval()
    return tok, model


def load_dpo(base_id: str, sft_path: Path, dpo_path: Path, dtype: torch.dtype, device: str):
    """base + merged SFT + DPO adapter on top."""
    tok = AutoTokenizer.from_pretrained(base_id)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    base = AutoModelForCausalLM.from_pretrained(base_id, torch_dtype=dtype)
    merged = PeftModel.from_pretrained(base, str(sft_path)).merge_and_unload()
    model = PeftModel.from_pretrained(merged, str(dpo_path)).to(device).eval()
    return tok, model


def generate(tok, model, device: str, user_prompt: str, max_new_tokens: int, temperature: float) -> str:
    messages = [
        {"role": "system", "content": SYSTEM_PROMPT},
        {"role": "user", "content": user_prompt},
    ]
    input_ids = tok.apply_chat_template(
        messages, return_tensors="pt", add_generation_prompt=True
    ).to(device)
    with torch.no_grad():
        out = model.generate(
            input_ids,
            max_new_tokens=max_new_tokens,
            do_sample=(temperature > 0.0),
            temperature=max(temperature, 1e-4),
            pad_token_id=tok.pad_token_id,
        )
    return tok.decode(out[0][input_ids.shape[1]:], skip_special_tokens=True).strip()


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--prompts", type=Path, required=True)
    p.add_argument("--base", default=DEFAULT_BASE)
    p.add_argument("--sft-adapter", type=Path, default=DEFAULT_SFT)
    p.add_argument("--dpo-adapter", type=Path, default=DEFAULT_DPO)
    p.add_argument("--skip-base", action="store_true")
    p.add_argument("--skip-sft", action="store_true")
    p.add_argument("--skip-dpo", action="store_true")
    p.add_argument("--limit", type=int, default=10)
    p.add_argument("--max-new-tokens", type=int, default=256)
    p.add_argument("--temperature", type=float, default=0.0)
    p.add_argument("--dtype", choices=["fp32", "bf16", "fp16"], default="fp32")
    args = p.parse_args()

    prompts = load_jsonl(args.prompts)
    if args.limit:
        prompts = prompts[: args.limit]

    device = pick_device()
    dtype = {"fp32": torch.float32, "bf16": torch.bfloat16, "fp16": torch.float16}[args.dtype]
    print(f"device: {device}   dtype: {args.dtype}   prompts: {len(prompts)}")

    variants: list[tuple[str, object, object]] = []  # (label, tokenizer, model)
    if not args.skip_base:
        print("loading base …")
        tok, m = load_base(args.base, dtype, device)
        variants.append(("BASE", tok, m))
    if not args.skip_sft:
        print("loading SFT …")
        tok, m = load_sft(args.base, args.sft_adapter, dtype, device)
        variants.append(("SFT", tok, m))
    if not args.skip_dpo:
        print("loading DPO (base + merged SFT + DPO adapter) …")
        tok, m = load_dpo(args.base, args.sft_adapter, args.dpo_adapter, dtype, device)
        variants.append(("DPO", tok, m))

    if not variants:
        raise SystemExit("nothing to compare — at least one of base/sft/dpo must be enabled")

    for p_ in prompts:
        print(f"\n── {p_.get('prompt_id', '?')} ──")
        print(f"USER: {p_['user_prompt']}\n")
        for label, tok, model in variants:
            out = generate(tok, model, device, p_["user_prompt"], args.max_new_tokens, args.temperature)
            print(f"{label}: {out}\n")


if __name__ == "__main__":
    main()
