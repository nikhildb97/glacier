"""
Generate responses from the SFT'd model (or the base model, for comparison).

Reads a JSONL of prompts (any file with `user_prompt` fields — works on
raw_prompts.jsonl, starter_prompts.jsonl, or a custom eval set).

Usage:
    # SFT model:
    python rlhf/use_cases/customer_support/scripts/infer.py \\
        --prompts rlhf/use_cases/customer_support/starter_prompts.jsonl --limit 5

    # Base model only (no adapter):
    python rlhf/use_cases/customer_support/scripts/infer.py \\
        --prompts ... --limit 5 --base-only

    # Side-by-side comparison (prints base first, then SFT):
    python rlhf/use_cases/customer_support/scripts/infer.py \\
        --prompts ... --limit 5 --compare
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
DEFAULT_ADAPTER = USE_CASE_DIR / "models" / "sft-v1"

# Must match generate_candidates.py:DEFAULT_SYSTEM (and export_preferences.py).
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


def load_model(base_id: str, adapter_path: Path | None, dtype: torch.dtype, device: str):
    tokenizer = AutoTokenizer.from_pretrained(base_id)
    if tokenizer.pad_token is None:
        tokenizer.pad_token = tokenizer.eos_token
    model = AutoModelForCausalLM.from_pretrained(base_id, torch_dtype=dtype)
    if adapter_path is not None:
        model = PeftModel.from_pretrained(model, str(adapter_path))
        print(f"loaded adapter from {adapter_path}")
    model.to(device).eval()
    return tokenizer, model


def generate(tokenizer, model, device: str, user_prompt: str, max_new_tokens: int, temperature: float) -> str:
    messages = [
        {"role": "system", "content": SYSTEM_PROMPT},
        {"role": "user", "content": user_prompt},
    ]
    input_ids = tokenizer.apply_chat_template(
        messages, return_tensors="pt", add_generation_prompt=True
    ).to(device)
    with torch.no_grad():
        out = model.generate(
            input_ids,
            max_new_tokens=max_new_tokens,
            do_sample=(temperature > 0.0),
            temperature=max(temperature, 1e-4),
            pad_token_id=tokenizer.pad_token_id,
        )
    return tokenizer.decode(out[0][input_ids.shape[1]:], skip_special_tokens=True).strip()


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--prompts", type=Path, required=True)
    p.add_argument("--base", default=DEFAULT_BASE)
    p.add_argument("--adapter", type=Path, default=DEFAULT_ADAPTER)
    p.add_argument("--base-only", action="store_true", help="skip the adapter")
    p.add_argument("--compare", action="store_true", help="print base AND adapter outputs")
    p.add_argument("--limit", type=int, default=None)
    p.add_argument("--max-new-tokens", type=int, default=256)
    p.add_argument("--temperature", type=float, default=0.0, help="0 = greedy")
    p.add_argument("--dtype", choices=["fp32", "bf16", "fp16"], default="fp32")
    args = p.parse_args()

    prompts = load_jsonl(args.prompts)
    if args.limit:
        prompts = prompts[: args.limit]

    device = pick_device()
    dtype = {"fp32": torch.float32, "bf16": torch.bfloat16, "fp16": torch.float16}[args.dtype]
    print(f"device: {device}   dtype: {args.dtype}   prompts: {len(prompts)}")

    if args.compare:
        print("loading base …")
        base_tok, base_model = load_model(args.base, None, dtype, device)
        print("loading adapter …")
        sft_tok, sft_model = load_model(args.base, args.adapter, dtype, device)
        for p_ in prompts:
            print(f"\n── {p_.get('prompt_id', '?')} ──")
            print(f"USER: {p_['user_prompt']}\n")
            print("BASE:")
            print(generate(base_tok, base_model, device, p_["user_prompt"], args.max_new_tokens, args.temperature))
            print("\nSFT:")
            print(generate(sft_tok, sft_model, device, p_["user_prompt"], args.max_new_tokens, args.temperature))
        return

    adapter = None if args.base_only else args.adapter
    tokenizer, model = load_model(args.base, adapter, dtype, device)
    label = "BASE" if args.base_only else "SFT"
    for p_ in prompts:
        print(f"\n── {p_.get('prompt_id', '?')} ──")
        print(f"USER: {p_['user_prompt']}\n")
        print(f"{label}: {generate(tokenizer, model, device, p_['user_prompt'], args.max_new_tokens, args.temperature)}")


if __name__ == "__main__":
    main()
