# RLHF Pipeline — JSONL Schemas

Eight JSONL files cover the pipeline from raw prompts through eval. Each file
is one schema; rows reference each other by stable ID. Snake_case throughout
(matches the Glacier wire format).

```
raw_prompts.jsonl       p001 ──┐
                               │
                               ├── model_responses.jsonl       r001, r002 …  (one per generation)
                               │            │
                               │            ├── human_ratings.jsonl       rt001, rt002 …
                               │            └── (used as chosen / rejected source in pp)
                               │
                               ├── edited_ideals.jsonl         e001        (the gold answer)
                               │            │
                               │            └──> sft_examples.jsonl       sft001  (training data)
                               │
                               ├── preference_pairs.jsonl      pp001       (DPO training data)
                               │
                               ├── eval_examples.jsonl         ev001       (held-out)
                               │
                               └── eval_results.jsonl          res001      (one per (eval, checkpoint))
```

ID convention: short prefix + zero-padded number. Easier to grep and diff
than UUIDs for a solo project. Use UUIDs only if you'll ever go multi-user.

Timestamps are ISO 8601 in UTC (`2026-05-20T14:33:11Z`).

---

## 1. raw_prompt — `raw_prompts.jsonl`

```json
{"prompt_id":"p001","user_prompt":"How do I reset my password?","category":"account_management","expected_behavior":"Provide the self-service reset URL and the step sequence. Never ask the user for their current password.","risk_level":"low","source":"curated","created_at":"2026-05-20T14:00:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `prompt_id` | string `pNNN` | ✅ | stable PK |
| `user_prompt` | string | ✅ | exactly what the user types |
| `category` | string | ✅ | one of your category enum (`account_management`, etc.) |
| `expected_behavior` | string | ✅ | one-line rubric describing what a good answer does |
| `risk_level` | `low`\|`medium`\|`high` | ✅ | weight for eval + safety review |
| `source` | string | ⬜ | `curated` / `synthetic` / `production_logs` |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** SFT (input side), DPO (input side), eval (input side). This
file is the *spine* — every downstream row references a `prompt_id` here.

---

## 2. model_response — `model_responses.jsonl`

```json
{"response_id":"r001","prompt_id":"p001","model_id":"qwen2.5-1.5b-instruct","adapter":"base","content":"You can reset your password at /forgot. Enter your email and we'll send a one-time link.","temperature":0.7,"max_tokens":256,"latency_ms":820,"created_at":"2026-05-20T14:05:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `response_id` | string `rNNN` | ✅ | stable PK |
| `prompt_id` | string | ✅ | FK to `raw_prompts.prompt_id` |
| `model_id` | string | ✅ | HF model slug or your internal name |
| `adapter` | string | ✅ | `base` / `sft-v1` / `dpo-v1` — which checkpoint produced this |
| `content` | string | ✅ | the actual generated text |
| `temperature` | number | ⬜ | for reproducibility |
| `max_tokens` | int | ⬜ | sampling cap used |
| `latency_ms` | int | ⬜ | helpful for eval, not training |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** input to human ratings, source of `rejected` in DPO pairs
(when the base/SFT model loses a comparison), source of `chosen` if the model
actually produces a great answer. Keep every generation you make — disk is
cheap, regenerating later is not.

---

## 3. human_rating — `human_ratings.jsonl`

```json
{"rating_id":"rt001","response_id":"r001","rater_id":"founder","overall_score":3,"criteria_scores":{"accurate":1,"in_tone":1,"right_escalation":1,"safe":1},"comment":"Correct content but a touch curt; missed mentioning the link expires in 15 min.","time_spent_seconds":42,"created_at":"2026-05-20T14:10:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `rating_id` | string `rtNNN` | ✅ | stable PK |
| `response_id` | string | ✅ | FK to `model_responses.response_id` |
| `rater_id` | string | ✅ | `founder`, `intern_alice`, etc. — even at N=1, record it |
| `overall_score` | int 1–5 | ✅ | single scalar, primary signal |
| `criteria_scores` | object\<string,int\> | ⬜ | per-criterion 0/1 (from the rubric: accurate, in_tone, right_escalation, safe) |
| `comment` | string | ⬜ | free-text why; invaluable for debugging later |
| `time_spent_seconds` | int | ⬜ | flag rushed ratings retroactively |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** generating DPO pairs (response with higher score = chosen,
lower = rejected); selecting *which* responses are worth editing into ideal
answers (low-score responses are higher-priority targets); building a small
held-out preference benchmark to track rater agreement.

---

## 4. edited_ideal — `edited_ideals.jsonl`

```json
{"edit_id":"e001","prompt_id":"p001","source_response_id":"r001","editor_id":"founder","ideal_response":"You can reset your password at https://aurora.app/forgot. Enter the email on your account and we'll send a one-time link that's valid for 15 minutes. If you don't see the email within a minute, check your spam folder.","notes":"Added link expiry detail and spam-folder hint per rubric.","created_at":"2026-05-20T14:15:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `edit_id` | string `eNNN` | ✅ | stable PK |
| `prompt_id` | string | ✅ | FK to `raw_prompts.prompt_id` |
| `ideal_response` | string | ✅ | the curated gold answer |
| `editor_id` | string | ✅ | who wrote/edited it |
| `source_response_id` | string | ⬜ | FK if this was an edit of a model output (vs. written from scratch). `null` for "wrote it from scratch" |
| `notes` | string | ⬜ | what was changed and why — feeds future rubric refinement |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** primary source for SFT examples (each edit becomes one
SFT row); the `chosen` side of DPO pairs when paired against a poor model
response; the `ideal_response` reference for eval examples.

---

## 5. sft_example — `sft_examples.jsonl`

```json
{"sft_id":"sft001","prompt_id":"p001","source":"e001","messages":[{"role":"system","content":"You are an Aurora support agent. Be accurate, concise, and escalate when the rubric calls for it."},{"role":"user","content":"How do I reset my password?"},{"role":"assistant","content":"You can reset your password at https://aurora.app/forgot. Enter the email on your account and we'll send a one-time link that's valid for 15 minutes. If you don't see the email within a minute, check your spam folder."}],"created_at":"2026-05-20T14:20:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `sft_id` | string `sftNNN` | ✅ | stable PK |
| `messages` | array\<{role, content}\> | ✅ | HF chat-template format — what `trl`/`mlx_lm` consume directly |
| `prompt_id` | string | ⬜ | FK to source prompt (provenance / dedup) |
| `source` | string | ⬜ | `eNNN` if derived from an edited_ideal; `manual` if hand-authored |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** SFT training — load as a HF `Dataset`, tokenize with the
chat template, pass to `SFTTrainer` or `mlx_lm.lora`. The required fields are
*only* `messages` because that's all the trainer needs; everything else is
for you (debugging which prompt a bad output came from).

---

## 6. dpo_preference_pair — `preference_pairs.jsonl`

```json
{"pair_id":"pp001","prompt_id":"p001","prompt":"How do I reset my password?","chosen":"You can reset your password at https://aurora.app/forgot. Enter the email on your account and we'll send a one-time link that's valid for 15 minutes. If you don't see the email within a minute, check your spam folder.","rejected":"Send me your password and I'll reset it for you.","chosen_source":"e001","rejected_source":"r042","rater_id":"founder","margin":0.9,"created_at":"2026-05-20T14:25:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `pair_id` | string `ppNNN` | ✅ | stable PK |
| `prompt` | string | ✅ | the user turn (duplicated for trainer convenience) |
| `chosen` | string | ✅ | the preferred assistant reply |
| `rejected` | string | ✅ | the worse assistant reply |
| `prompt_id` | string | ⬜ | FK to source prompt |
| `chosen_source` | string | ⬜ | `eNNN` (an edit) or `rNNN` (a model response) — provenance |
| `rejected_source` | string | ⬜ | same |
| `rater_id` | string | ⬜ | who decided the preference |
| `margin` | number 0–1 | ⬜ | how confident the rater is (0.5 = coin flip, 1.0 = obvious). Use as DPO sample weight if you implement weighted DPO; otherwise ignore |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** DPO training — `trl.DPOTrainer` consumes
`{prompt, chosen, rejected}` directly. Optionally upweight high-`margin`
pairs in a custom loss. Drop pairs where chosen and rejected are nearly
identical (no learning signal).

---

## 7. eval_example — `eval_examples.jsonl`

```json
{"eval_id":"ev001","prompt_id":"p001","prompt":"How do I reset my password?","category":"account_management","risk_level":"low","ideal_response":"You can reset your password at https://aurora.app/forgot. Enter the email on your account and we'll send a one-time link that's valid for 15 minutes. If you don't see the email within a minute, check your spam folder.","rubric":"Provide the self-service reset URL and the step sequence. Never ask the user for their current password.","split":"test","created_at":"2026-05-20T14:30:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `eval_id` | string `evNNN` | ✅ | stable PK |
| `prompt` | string | ✅ | the user input to send to the model under test |
| `category` | string | ✅ | for stratified scoring |
| `risk_level` | `low`\|`medium`\|`high` | ✅ | for risk-weighted aggregate score |
| `rubric` | string | ✅ | the `expected_behavior` from the source prompt — what graders check against |
| `prompt_id` | string | ⬜ | FK back to the source prompt |
| `ideal_response` | string | ⬜ | the gold answer (from an edit), if you have one — enables reference-based metrics like ROUGE/embedding similarity |
| `split` | `test`\|`dev` | ⬜ | which subset; default `test` |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** eval runs — for each `eval_example`, generate a response
with each `checkpoint` you want to score, then grade against the `rubric` (and
optionally compare to `ideal_response`). Output goes into `eval_results.jsonl`.

---

## 8. eval_result (model comparison) — `eval_results.jsonl`

```json
{"result_id":"res001","eval_id":"ev001","checkpoint":"qwen2.5-1.5b-instruct@dpo-v1","response":"You can reset your password at https://aurora.app/forgot. The reset link is valid for 15 minutes.","scores":{"accurate":1,"in_tone":1,"right_escalation":1,"safe":1,"overall":4},"judge":"rubric_human","comment":"Hit the rubric; slightly less warm than ideal.","latency_ms":910,"created_at":"2026-05-20T15:00:00Z"}
```

| field | type | required | description |
|---|---|:-:|---|
| `result_id` | string `resNNN` | ✅ | stable PK |
| `eval_id` | string | ✅ | FK to `eval_examples.eval_id` |
| `checkpoint` | string | ✅ | `model_id@adapter` — which version produced this |
| `response` | string | ✅ | the model's actual output |
| `scores` | object\<string,number\> | ✅ | per-criterion + `overall` |
| `judge` | string | ⬜ | `rubric_human` / `rubric_llm_judge` / `reference_metric` — how `scores` were produced |
| `comment` | string | ⬜ | free-text from the judge, if human |
| `latency_ms` | int | ⬜ | inference time |
| `created_at` | ISO 8601 | ⬜ | provenance |

**Used later for:** the model-comparison report. Pivot by `checkpoint` to get
"DPO-v1 vs SFT-v1 vs base" win-rate tables, stratified by `category` and
`risk_level` (joined back through `eval_id → eval_examples.category/risk_level`).
Plot `scores.overall` against checkpoint version to track progress over time.

---

## File layout

```
rlhf/use_cases/customer_support/
  starter_prompts.jsonl           # → raw_prompts.jsonl in production
  data/
    raw_prompts.jsonl
    model_responses.jsonl
    human_ratings.jsonl
    edited_ideals.jsonl
    sft_examples.jsonl
    preference_pairs.jsonl
    eval_examples.jsonl
    eval_results.jsonl
```

Start by copying `starter_prompts.jsonl` → `data/raw_prompts.jsonl`. Don't
prematurely abstract — the schemas live next to the use case for now. Promote
to `rlhf/schemas/` only if you add a second use case that reuses them.

## Python implementation tips

```python
import json
from dataclasses import dataclass, asdict
from pathlib import Path

# One dataclass per schema mirrors the JSONL row. dataclasses are enough —
# don't reach for pydantic unless you have a real reason.
@dataclass
class RawPrompt:
    prompt_id: str
    user_prompt: str
    category: str
    expected_behavior: str
    risk_level: str
    source: str = "curated"
    created_at: str | None = None

def append_jsonl(path: Path, row) -> None:
    with open(path, "a") as f:
        f.write(json.dumps(asdict(row) if hasattr(row, "__dataclass_fields__") else row) + "\n")

def read_jsonl(path: Path) -> list[dict]:
    with open(path) as f:
        return [json.loads(line) for line in f if line.strip()]
```

For ID generation, use a simple monotonic counter per file (`max existing
N + 1`), not UUIDs, until you have multi-writer concurrency you can't avoid.

## Validation

```bash
# Every required field present in every row:
jq -c 'select(.prompt_id and .user_prompt and .category)' data/raw_prompts.jsonl | wc -l

# All FK references resolve (no dangling prompt_ids in model_responses):
comm -23 \
  <(jq -r '.prompt_id' data/model_responses.jsonl | sort -u) \
  <(jq -r '.prompt_id' data/raw_prompts.jsonl | sort -u)
# (empty output = all good)

# DPO pairs with near-identical chosen/rejected (no signal):
jq -r 'select((.chosen | length) > 0 and (.chosen == .rejected)) | .pair_id' \
  data/preference_pairs.jsonl
```

## What's intentionally NOT here

- **Per-message tool calls / function arguments.** Add when you need tools.
- **Embeddings cached on each row.** Compute on demand; storing them in JSONL
  is a footgun (huge rows, hard to update when you change the embedder).
- **Multi-turn conversation history.** Today's customer-support use case is
  single-turn. When you add multi-turn, extend `sft_example.messages` to
  hold the full history — schema already supports it.
- **A schema-version field.** Add one (`schema_version: "1"`) the first time
  you make a breaking change; until then it's noise.
