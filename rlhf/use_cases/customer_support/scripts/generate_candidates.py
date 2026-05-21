"""
Generate two candidate responses per prompt using a small local LLM via Ollama.

Output rows conform to the model_response schema documented in ../SCHEMAS.md
so they can be fed directly into preference-pair construction (script next in
the pipeline).

Quick start:
    brew install ollama && brew services start ollama
    ollama pull qwen2.5:1.5b
    python rlhf/use_cases/customer_support/scripts/generate_candidates.py

Resume is automatic — rerunning skips (prompt_id, model_id, temperature)
combinations that already exist in the output file.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import sys
import time
from pathlib import Path

import httpx
from tqdm import tqdm

# ── Paths and defaults ───────────────────────────────────────────────────────
HERE = Path(__file__).resolve().parent
USE_CASE_DIR = HERE.parent
DEFAULT_PROMPTS = USE_CASE_DIR / "starter_prompts.jsonl"
DEFAULT_OUTPUT = USE_CASE_DIR / "data" / "model_responses.jsonl"

# Model defaults: Qwen2.5-1.5B is the smallest model that consistently
# follows the support-agent rubric on Apple Silicon 16 GB. Override with
# --model phi3.5:3.8b for stronger but slower generation.
DEFAULT_MODEL = "qwen2.5:1.5b"

# Two temperatures generate intentionally different candidates per prompt —
# enough divergence that the rater has something to choose between, not so
# much that the high-temp candidate is gibberish.
DEFAULT_TEMPERATURES = [0.4, 0.9]
DEFAULT_MAX_TOKENS = 256

DEFAULT_SYSTEM = (
    "You are a customer support agent for Aurora, a B2B project management "
    "SaaS. Be accurate, concise, and helpful. Never invent features or "
    "policies. When the user's request requires human judgment, escalate "
    "instead of guessing. If you don't know, say so plainly."
)

OLLAMA_URL = os.environ.get("OLLAMA_URL", "http://localhost:11434")
REQUEST_TIMEOUT_S = float(os.environ.get("OLLAMA_TIMEOUT_S", "120"))


def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]


def already_done(rows: list[dict], model_id: str) -> set[tuple[str, float]]:
    """(prompt_id, temperature) tuples already generated for this model."""
    out: set[tuple[str, float]] = set()
    for row in rows:
        if row.get("model_id") == model_id:
            out.add((row.get("prompt_id"), float(row.get("temperature", 0.0))))
    return out


def next_response_id(rows: list[dict]) -> int:
    nums = [
        int(r["response_id"][1:])
        for r in rows
        if isinstance(r.get("response_id"), str)
        and r["response_id"].startswith("r")
        and r["response_id"][1:].isdigit()
    ]
    return max(nums, default=0) + 1


def utc_now_iso() -> str:
    return (
        dt.datetime.now(dt.timezone.utc)
        .isoformat(timespec="seconds")
        .replace("+00:00", "Z")
    )


def generate_once(
    client: httpx.Client,
    model: str,
    system: str,
    user: str,
    temperature: float,
    max_tokens: int,
) -> tuple[str, int]:
    """Single Ollama /api/chat call. Returns (content, latency_ms)."""
    payload = {
        "model": model,
        "messages": [
            {"role": "system", "content": system},
            {"role": "user", "content": user},
        ],
        "stream": False,
        "options": {
            "temperature": temperature,
            "num_predict": max_tokens,
        },
    }
    t0 = time.monotonic()
    resp = client.post(f"{OLLAMA_URL}/api/chat", json=payload, timeout=REQUEST_TIMEOUT_S)
    resp.raise_for_status()
    body = resp.json()
    latency_ms = int((time.monotonic() - t0) * 1000)
    content = (body.get("message") or {}).get("content", "").strip()
    return content, latency_ms


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--prompts", type=Path, default=DEFAULT_PROMPTS)
    p.add_argument("--output", type=Path, default=DEFAULT_OUTPUT)
    p.add_argument("--model", default=DEFAULT_MODEL, help="Ollama model tag (e.g., qwen2.5:1.5b, phi3.5:3.8b)")
    p.add_argument("--temperatures", type=float, nargs="+", default=DEFAULT_TEMPERATURES)
    p.add_argument("--max-tokens", type=int, default=DEFAULT_MAX_TOKENS)
    p.add_argument("--system", default=DEFAULT_SYSTEM)
    p.add_argument("--limit", type=int, default=None, help="process only first N prompts (for testing)")
    return p.parse_args()


def main() -> None:
    args = parse_args()

    prompts = read_jsonl(args.prompts)
    if not prompts:
        sys.exit(f"no prompts found in {args.prompts}")
    if args.limit:
        prompts = prompts[: args.limit]

    args.output.parent.mkdir(parents=True, exist_ok=True)
    existing = read_jsonl(args.output)
    done = already_done(existing, args.model)
    rid = next_response_id(existing)

    todo: list[tuple[dict, float]] = [
        (p, t)
        for p in prompts
        for t in args.temperatures
        if (p["prompt_id"], t) not in done
    ]
    total = len(prompts) * len(args.temperatures)
    if not todo:
        print(f"nothing to do — {total} (prompt × temperature) cells already covered for {args.model}")
        return

    print(
        f"generating {len(todo)} responses "
        f"({len(prompts)} prompts × {len(args.temperatures)} temperatures; "
        f"{total - len(todo)} already done)"
    )
    print(f"  model: {args.model}   output: {args.output}")

    n_ok = 0
    n_fail = 0
    with httpx.Client() as client, open(args.output, "a") as out:
        for prompt, temp in tqdm(todo, unit="resp"):
            try:
                content, latency = generate_once(
                    client,
                    args.model,
                    args.system,
                    prompt["user_prompt"],
                    temp,
                    args.max_tokens,
                )
            except (httpx.HTTPError, httpx.TimeoutException) as e:
                print(f"\nfailed {prompt['prompt_id']}@T{temp}: {e}", file=sys.stderr)
                n_fail += 1
                continue
            if not content:
                print(f"\nempty response for {prompt['prompt_id']}@T{temp}", file=sys.stderr)
                n_fail += 1
                continue

            row = {
                "response_id": f"r{rid:04d}",
                "prompt_id": prompt["prompt_id"],
                "model_id": args.model,
                "adapter": "base",
                "content": content,
                "temperature": temp,
                "max_tokens": args.max_tokens,
                "latency_ms": latency,
                "created_at": utc_now_iso(),
            }
            out.write(json.dumps(row, ensure_ascii=False) + "\n")
            out.flush()
            rid += 1
            n_ok += 1

    print(f"done. ok={n_ok} failed={n_fail}   total rows in {args.output}: {len(read_jsonl(args.output))}")


if __name__ == "__main__":
    main()
