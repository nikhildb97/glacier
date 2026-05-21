"""
Run base / SFT / DPO checkpoints on the held-out eval set and write
eval_results.jsonl rows (one per eval_id × checkpoint).

Inputs:
    data/eval_examples.jsonl           held-out prompts + auto-check rubrics
    models/sft-v1/                     SFT adapter
    models/dpo-v1/                     DPO adapter

Output:
    data/eval_results.jsonl            append-only; scores filled later by report_eval.py

Resume is automatic — re-running skips (eval_id, checkpoint) cells already done.

Usage:
    # All three checkpoints (default)
    python rlhf/use_cases/customer_support/scripts/run_eval.py

    # Subset:
    python rlhf/use_cases/customer_support/scripts/run_eval.py --checkpoints sft dpo

    # Smoke test on 3 prompts:
    python rlhf/use_cases/customer_support/scripts/run_eval.py --limit 3
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import time
from pathlib import Path

import torch
from peft import PeftModel
from transformers import AutoModelForCausalLM, AutoTokenizer

HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent
DATA_DIR = USE_CASE_DIR / "data"
MODELS_DIR = USE_CASE_DIR / "models"

DEFAULT_EVAL = DATA_DIR / "eval_examples.jsonl"
DEFAULT_OUTPUT = DATA_DIR / "eval_results.jsonl"
DEFAULT_BASE = "Qwen/Qwen2.5-1.5B-Instruct"
DEFAULT_SFT = MODELS_DIR / "sft-v1"
DEFAULT_DPO = MODELS_DIR / "dpo-v1"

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


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def append_jsonl(path: Path, row: dict) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "a") as f:
        f.write(json.dumps(row, ensure_ascii=False) + "\n")


def utc_now_iso() -> str:
    return (
        dt.datetime.now(dt.timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def next_result_id(rows: list[dict]) -> int:
    nums = [
        int(r["result_id"][3:])
        for r in rows
        if isinstance(r.get("result_id"), str)
        and r["result_id"].startswith("res")
        and r["result_id"][3:].isdigit()
    ]
    return max(nums, default=0) + 1


def checkpoint_id(base: str, kind: str) -> str:
    # e.g. "qwen2.5-1.5b-instruct@dpo"
    return f"{base.split('/')[-1].lower()}@{kind}"


# ── Model loading (duplicated from compare_models.py for script standalone-ness) ──
def load_base(base_id: str, dtype, device: str):
    tok = AutoTokenizer.from_pretrained(base_id)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    model = AutoModelForCausalLM.from_pretrained(base_id, torch_dtype=dtype).to(device).eval()
    return tok, model


def load_sft(base_id: str, sft_path: Path, dtype, device: str):
    tok = AutoTokenizer.from_pretrained(base_id)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    base = AutoModelForCausalLM.from_pretrained(base_id, torch_dtype=dtype)
    model = PeftModel.from_pretrained(base, str(sft_path)).to(device).eval()
    return tok, model


def load_dpo(base_id: str, sft_path: Path, dpo_path: Path, dtype, device: str):
    tok = AutoTokenizer.from_pretrained(base_id)
    if tok.pad_token is None:
        tok.pad_token = tok.eos_token
    base = AutoModelForCausalLM.from_pretrained(base_id, torch_dtype=dtype)
    merged = PeftModel.from_pretrained(base, str(sft_path)).merge_and_unload()
    model = PeftModel.from_pretrained(merged, str(dpo_path)).to(device).eval()
    return tok, model


def generate(tok, model, device: str, user_prompt: str, max_new_tokens: int) -> str:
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
            do_sample=False,                 # greedy for repeatability
            pad_token_id=tok.pad_token_id,
        )
    return tok.decode(out[0][input_ids.shape[1]:], skip_special_tokens=True).strip()


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--eval-set", type=Path, default=DEFAULT_EVAL)
    p.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    p.add_argument("--base", default=DEFAULT_BASE)
    p.add_argument("--sft-adapter", type=Path, default=DEFAULT_SFT)
    p.add_argument("--dpo-adapter", type=Path, default=DEFAULT_DPO)
    p.add_argument("--checkpoints", nargs="+", default=["base", "sft", "dpo"],
                   choices=["base", "sft", "dpo"])
    p.add_argument("--limit", type=int, default=None)
    p.add_argument("--max-new-tokens", type=int, default=256)
    p.add_argument("--dtype", choices=["fp32", "bf16", "fp16"], default="fp32")
    return p.parse_args()


def main() -> None:
    args = parse_args()
    examples = read_jsonl(args.eval_set)
    if not examples:
        raise SystemExit(f"no eval examples at {args.eval_set}")
    if args.limit:
        examples = examples[: args.limit]

    device = pick_device()
    dtype = {"fp32": torch.float32, "bf16": torch.bfloat16, "fp16": torch.float16}[args.dtype]
    print(f"device: {device}   dtype: {args.dtype}   eval prompts: {len(examples)}")

    existing = read_jsonl(args.output)
    done = {(r["eval_id"], r["checkpoint"]) for r in existing}
    rid = next_result_id(existing)

    for ckpt in args.checkpoints:
        cid = checkpoint_id(args.base, ckpt)
        todo = [e for e in examples if (e["eval_id"], cid) not in done]
        if not todo:
            print(f"{cid}: already done")
            continue
        print(f"\n── loading {ckpt} → {cid} ──")
        if ckpt == "base":
            tok, model = load_base(args.base, dtype, device)
        elif ckpt == "sft":
            tok, model = load_sft(args.base, args.sft_adapter, dtype, device)
        else:
            tok, model = load_dpo(args.base, args.sft_adapter, args.dpo_adapter, dtype, device)

        for ex in todo:
            t0 = time.monotonic()
            try:
                resp = generate(tok, model, device, ex["prompt"], args.max_new_tokens)
            except Exception as e:
                print(f"  fail {ex['eval_id']}: {e}")
                continue
            latency_ms = int((time.monotonic() - t0) * 1000)
            row = {
                "result_id": f"res{rid:04d}",
                "eval_id": ex["eval_id"],
                "checkpoint": cid,
                "response": resp,
                "scores": {},
                "judge": None,
                "latency_ms": latency_ms,
                "created_at": utc_now_iso(),
            }
            append_jsonl(args.output, row)
            print(f"  {ex['eval_id']} ({latency_ms} ms): {resp[:80]}{'…' if len(resp) > 80 else ''}")
            rid += 1

        # Free model before loading the next variant.
        del model
        if device == "cuda":
            torch.cuda.empty_cache()

    print(f"\ndone. results at {args.output}")
    print(f"next: python rlhf/use_cases/customer_support/scripts/report_eval.py")


if __name__ == "__main__":
    main()
