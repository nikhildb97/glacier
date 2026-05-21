# Local Candidate Generation

Generate two candidate responses per prompt, on a normal laptop, $0 spend.
Output conforms to the `model_response` schema in `SCHEMAS.md` so it
plugs into the preference-pair construction step that comes next.

## TL;DR

```bash
# One-time install + model download
brew install ollama && brew services start ollama
ollama pull qwen2.5:1.5b

# Each time you want fresh candidates
python rlhf/use_cases/customer_support/scripts/generate_candidates.py
```

Runs against the existing `starter_prompts.jsonl`, writes to
`data/model_responses.jsonl`, resumes on rerun. ~5–10 minutes for the
full 50 prompts × 2 temperatures on an M-series 16 GB.

---

## 1. Recommended small models

All free, all run on Apple Silicon 16 GB. The "size" column is the
default Q4 quant Ollama serves; raw fp16 is roughly 2× that.

| Tag | Params | Size (Q4) | Speed (M-series) | Notes |
|---|---|---|---|---|
| `qwen2.5:0.5b` | 0.5 B | ~400 MB | very fast (~80 tok/s) | Toy — sentences are OK, multi-step instructions strain it |
| **`qwen2.5:1.5b`** | 1.5 B | ~1 GB | fast (~40 tok/s) | **Recommended default.** Follows the rubric, cheap to run |
| `llama3.2:1b` | 1.2 B | ~800 MB | fast | Close cousin of qwen2.5:1.5b, slightly weaker on instructions |
| `llama3.2:3b` | 3.2 B | ~2 GB | medium (~20 tok/s) | Noticeably better answers; still fits comfortably |
| `phi3.5:3.8b` | 3.8 B | ~2.5 GB | medium | Strongest of this set on instruction following |
| `smollm2:1.7b` | 1.7 B | ~1.1 GB | fast | Newer; competitive with qwen2.5:1.5b |

Pick `qwen2.5:1.5b` to start. Upgrade to `phi3.5:3.8b` only if the 1.5B
output is so bad that human ratings cluster at "wrong" — i.e., the model
is *under* the floor of the task. For an MVP where you want *diversity*
between two candidates (not maximum quality), bigger isn't always better.

### Why Ollama and not Transformers directly?

- Zero install pain (single `brew install`).
- Manages the weights cache (`~/.ollama/models`), default Q4 quantization,
  and the inference loop. No `device_map="mps"` debugging.
- REST API → trivial Python call via `httpx` (already in the venv).
- Same model file works from CLI (`ollama run qwen2.5:1.5b`) when you
  want to spot-check by hand.

Tradeoff: Transformers + MPS can be ~30% faster on the same model, but
the install/debug overhead isn't worth it for an MVP. Switch later if
the generation step becomes the bottleneck.

## 2. Installation

```bash
# Ollama (the LLM runtime)
brew install ollama
brew services start ollama          # daemon, listens on :11434

# Pull a model (one-time, ~1 GB download)
ollama pull qwen2.5:1.5b

# Verify
curl -s http://localhost:11434/api/tags | jq '.models[].name'

# Python deps for the generation script
python3 -m venv rlhf/use_cases/customer_support/.venv
source rlhf/use_cases/customer_support/.venv/bin/activate
pip install -r rlhf/use_cases/customer_support/requirements.txt
```

Sharing the existing `rlhf/.venv` from the reward-model pipeline is also
fine — the only new dep is `tqdm`. Use a separate venv if you want
strict isolation per use case.

## 3. Load prompts from JSONL

The script does this in `read_jsonl()`:

```python
def read_jsonl(path: Path) -> list[dict]:
    if not path.exists():
        return []
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]
```

That's all you need for files this size. Don't reach for `datasets` or
`pandas` until you're processing more than a few thousand rows.

## 4. Generate two responses per prompt

See `scripts/generate_candidates.py`. The shape is:

```python
for prompt in prompts:
    for temperature in [0.4, 0.9]:
        content, latency_ms = generate_once(client, model, system, prompt["user_prompt"], temperature, max_tokens)
        write_jsonl_row(model_response_for(prompt, content, temperature, latency_ms))
```

Why two **temperatures** rather than two different models:

- Same model loaded once → fast (no weight reload between candidates).
- Diversity comes from sampling, which is enough for DPO pair construction.
- Trivial to extend later: pass more `--temperatures` or run twice with
  different `--model` tags; the resume logic handles it.

Run it:

```bash
# Defaults (qwen2.5:1.5b, temperatures 0.4 + 0.9, all starter prompts)
python rlhf/use_cases/customer_support/scripts/generate_candidates.py

# Override
python rlhf/use_cases/customer_support/scripts/generate_candidates.py \
  --model phi3.5:3.8b \
  --temperatures 0.3 0.7 1.0 \
  --max-tokens 384 \
  --limit 5     # for smoke testing
```

## 5. Output JSONL schema

One row per (prompt × temperature). Matches the `model_response` schema:

```json
{"response_id":"r0001","prompt_id":"p001","model_id":"qwen2.5:1.5b","adapter":"base","content":"You can reset your password at /forgot — enter the email on your account and we'll send a one-time link.","temperature":0.4,"max_tokens":256,"latency_ms":1820,"created_at":"2026-05-20T14:05:00Z"}
{"response_id":"r0002","prompt_id":"p001","model_id":"qwen2.5:1.5b","adapter":"base","content":"Head over to the login page and click 'Forgot password' — we'll email you a reset link valid for 15 minutes. Let me know if it doesn't arrive!","temperature":0.9,"max_tokens":256,"latency_ms":2110,"created_at":"2026-05-20T14:05:02Z"}
```

Field meanings (full table in `SCHEMAS.md`):
- `response_id` — monotonic `rNNNN`, unique per row.
- `model_id` — Ollama tag verbatim (so different model versions don't collide).
- `adapter` — `base` for unfine-tuned; `sft-v1` etc. later when you serve adapters.
- `temperature` — recorded so DPO scripts can prefer high-diversity pairs.
- `latency_ms` — informational; not used for training but useful for triage.

## 6. Handle slow generation

Generation is the slow step (~1–3 s per response on M-series for 256 tokens
on a 1.5B model). For 50 prompts × 2 temperatures, that's 5–10 minutes.

What helps:

- **Resume on rerun** — the script reads the output file and skips
  `(prompt_id, model_id, temperature)` cells that already exist. Safe to
  Ctrl-C mid-run and restart.
- **Smaller `--max-tokens`** — most support answers are <150 tokens.
  Drop to 192 and you cut generation time by ~25%.
- **Streaming flush** — the script flushes after each row, so a crash
  loses one response, not the whole batch.
- **Run overnight** — the easy answer. If you need 500 candidates and it
  takes 90 minutes, run it while you sleep.

What does **not** help:

- **Parallel requests to Ollama** — Ollama serialises generation per model
  (one GPU/CPU). Issuing 10 concurrent requests just queues them; no
  speedup. (It would help if you ran *two different model tags* in
  parallel, since Ollama can hold both in memory, but at 16 GB that's
  risky.)
- **Spinning up multiple Ollama processes** — model weights get loaded
  twice; memory pressure kills throughput.

## 7. Reduce memory usage

Default Q4 quantization is the right tradeoff. If you're tight:

- Use a smaller model (`qwen2.5:0.5b`, ~400 MB resident).
- Pull a tighter quant explicitly: `ollama pull qwen2.5:1.5b-instruct-q3_K_M`.
  Q3 is noticeably worse on output quality but saves ~25% memory vs Q4.
- Close Chrome / Slack / Docker Desktop. Each easily eats 2–4 GB.
- Lower the Ollama context window: in `~/.ollama/config` or via
  `--options "num_ctx=2048"` (default is 2048 anyway for these models,
  but if you see "out of memory" with longer prompts, halving it helps).

If you want to bypass Ollama entirely and load via Transformers:

```python
from transformers import AutoModelForCausalLM, AutoTokenizer
import torch
tok = AutoTokenizer.from_pretrained("Qwen/Qwen2.5-1.5B-Instruct")
model = AutoModelForCausalLM.from_pretrained(
    "Qwen/Qwen2.5-1.5B-Instruct",
    torch_dtype=torch.float16,         # half precision
    device_map="mps",                  # Apple Silicon GPU
    low_cpu_mem_usage=True,            # stream weights in
)
```

This uses MPS directly; ~30% faster than Ollama on the same hardware, but
you'll spend an afternoon debugging the first OOM error.

## 8. Common errors and fixes

| Symptom | Cause | Fix |
|---|---|---|
| `httpx.ConnectError: connection refused on :11434` | Ollama daemon isn't running | `brew services start ollama` or `ollama serve` in a separate terminal |
| `model 'qwen2.5:1.5b' not found` | Model not pulled | `ollama pull qwen2.5:1.5b` |
| First generation takes ~10 s, subsequent ones ~1 s | Cold model load | Expected — Ollama loads the model on first request, then keeps it warm for a few minutes |
| `httpx.ReadTimeout` after 120 s | Long prompt + slow model | Reduce `--max-tokens`, use a smaller model, or set `OLLAMA_TIMEOUT_S=300` |
| Empty `content` returned | Model produced only whitespace / hit a stop token immediately | Lower `temperature` (high temps occasionally hit weird states); upgrade model |
| Response is in Chinese (or another wrong language) | Qwen sometimes does this; rare but real | Add `"Respond in English."` to the system prompt; or upgrade to phi3.5 |
| `ollama` segfaults / system kernel panic | OOM, often when another large process is also running | Close other apps; use a smaller model |
| Same response twice with same temperature | Ollama caches when seed isn't randomised | Set `"seed": int(time.time())` in the options; or just rely on `temperature > 0` for variation (default behaviour) |
| `json.JSONDecodeError` on the Ollama response | Ollama version mismatch (older API) | Upgrade Ollama (`brew upgrade ollama`) and check `/api/chat` returns `{"message":{"content":...}}` |
| Rows have `null` for `prompt_id` | Source prompts JSONL has a different key name | Confirm the input file uses `prompt_id` (matches the schema), not `id` |

If you hit something not on this list, run with a single prompt first:

```bash
python rlhf/use_cases/customer_support/scripts/generate_candidates.py --limit 1
```

That isolates whether the issue is Ollama, the input prompts, or the
script.

---

## What comes next

After you have `model_responses.jsonl` with ~100 rows, the next two steps
are:

1. **Rate them.** Either you (founder) read each one and write a row to
   `human_ratings.jsonl`, or you run a quick rubric-based auto-scorer for
   the easy criteria (length, contains required URL, etc.). Both feed the
   same downstream pipeline.
2. **Construct preference pairs.** For each prompt, take the two
   responses, decide which is `chosen` vs `rejected`, write to
   `preference_pairs.jsonl`. That file is what `trl.DPOTrainer` will eat.

Both are separate scripts — out of scope for this doc.
