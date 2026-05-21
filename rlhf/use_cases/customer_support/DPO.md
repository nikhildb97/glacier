# DPO Pipeline

DPO on top of the SFT'd adapter using `trl.DPOTrainer` + LoRA, locally on
Apple Silicon, $0 spend. No reward model, no PPO. Output is a second
LoRA adapter (~5 MB) that loads on top of the merged SFT model.

## TL;DR

```bash
# Assuming sft-v1 exists and preference_pairs.jsonl is non-empty
python rlhf/use_cases/customer_support/scripts/train_dpo.py
# → models/dpo-v1/   (LoRA adapter)

python rlhf/use_cases/customer_support/scripts/compare_models.py \
    --prompts rlhf/use_cases/customer_support/starter_prompts.jsonl --limit 10
# → base / SFT / DPO outputs side-by-side
```

## How DPO fits with SFT in this repo

```
            base (Qwen2.5-1.5B-Instruct)
                       │
              SFT LoRA │ (models/sft-v1, ~5 MB)
                       ▼
   ┌──────────────────────────────────────────────┐
   │ base + SFT  ← merged before DPO training     │
   │                                              │
   │              + DPO LoRA  (models/dpo-v1)     │
   │              ↑                               │
   │              fresh adapter, what DPO trains  │
   └──────────────────────────────────────────────┘
```

Why merge SFT first instead of stacking adapters? trl's PEFT integration
uses the **adapter-disabled** forward pass as the reference (KL anchor)
for DPO. If we kept SFT as a separate adapter, disabling it would give
*base* logits as reference — which is wrong, because we want DPO to start
from SFT and stay close to it, not to base.

By merging SFT into the model first, then adding a fresh DPO LoRA, the
adapter-disable trick gives us the right reference: `base + SFT`. trl
handles all of this implicitly once `peft_config=` is passed and the
model is the merged one.

## 1. Exact DPO dataset format

`trl.DPOTrainer` accepts two shapes. We use the **conversational** form
because it lets trl apply the chat template itself (one less thing to
get wrong manually):

```python
{
  "prompt":   [{"role": "system", "content": SYSTEM_PROMPT},
               {"role": "user",   "content": "<user prompt>"}],
  "chosen":   [{"role": "assistant", "content": "<preferred reply>"}],
  "rejected": [{"role": "assistant", "content": "<worse reply>"}],
}
```

Your existing `preference_pairs.jsonl` (from `export_preferences.py`) has
extra fields (`pair_id`, `prompt_id`, `chosen_source`, `rejected_source`,
`rater_id`, `margin`, `created_at`). DPO ignores them — they're provenance
for you. The script reshapes each row into the format above on the fly.

The `label_reason` and `category` fields you mentioned aren't in the
default export. If you want them for stratified val splits or post-hoc
analysis, enrich `export_preferences.py` to copy `label.reason` and
`raw_prompt.category` into each pair row. Out of scope for v1 DPO.

### Pair quality filter (`filter_usable_pairs` in the script)

Before training, the script drops:
- pairs where `chosen` == `rejected` (no signal)
- pairs where either side is empty / whitespace only

If this drops > 20% of your pairs, your generation step is producing
duplicates — re-check temperatures in `generate_candidates.py` (default
0.4 + 0.9 should be enough divergence).

## 2. How many preference pairs for a first test

DPO is hungrier than SFT — it's learning *preferences*, which is a noisier
signal than direct examples.

| Pairs | What you'll see |
|---|---|
| < 30 | Likely no detectable signal over SFT. Train loss moves, val loss is meaningless |
| 50–100 | Possibly visible improvement on rubric criteria the pairs strongly target. Easy to overfit |
| **200–500** | First reliable signal. Worth running the comparison harness against SFT |
| 1000–5000 | Real preference learning. Most published DPO work starts here |
| 10000+ | What labs use; out of scope for a solo MVP |

For your first DPO test: 50–100 hand-labeled pairs from `label.py`.
Honest expectation: the trained DPO model will *style*-shift toward the
chosen pattern (e.g., consistently include the link expiry detail if
most of your chosen examples do) but won't reliably generalise to unseen
prompt types.

## 3. Train / validation split strategy

- **80/20**, deterministic shuffle (`--seed 42`), last 20% → val. Same
  as SFT. With 50 pairs that's 40 train / 10 val.
- Hold a **separate test set** outside both (your `eval_examples.jsonl`,
  or 10 prompts you set aside before labeling). The comparison harness
  uses test prompts, not val pairs.
- **No k-fold.** Too noisy at this scale to be informative.
- **Stratify by category if you have ≥ 200 pairs.** With 50, uniform
  random is fine; the adversarial-safety category will be under-represented
  in val either way, so check those by hand using `compare_models.py`.

## 4. Python training script — `scripts/train_dpo.py`

Full file in the repo. The shape:

```python
# Load + merge SFT into base so the DPO LoRA trains "on top" of SFT.
base = AutoModelForCausalLM.from_pretrained("Qwen/Qwen2.5-1.5B-Instruct", torch_dtype=torch.float32)
merged = PeftModel.from_pretrained(base, "models/sft-v1").merge_and_unload()
merged.to("mps")

# Reshape pairs into trl's conversational format
def to_dpo_row(ex):
    return {
        "prompt":   [{"role": "system", "content": SYSTEM_PROMPT},
                     {"role": "user",   "content": ex["prompt"]}],
        "chosen":   [{"role": "assistant", "content": ex["chosen"]}],
        "rejected": [{"role": "assistant", "content": ex["rejected"]}],
    }

# Fresh LoRA — what DPO trains
lora_config = LoraConfig(
    r=16, lora_alpha=32, lora_dropout=0.05,
    target_modules=["q_proj","k_proj","v_proj","o_proj"],
    bias="none", task_type="CAUSAL_LM",
)

dpo_config = DPOConfig(
    output_dir="models/dpo-v1",
    num_train_epochs=1,
    per_device_train_batch_size=1, gradient_accumulation_steps=4,
    learning_rate=5e-6,        # DPO LR is much smaller than SFT
    beta=0.1,                  # KL strength
    max_length=1024, max_prompt_length=512,
    save_strategy="epoch", eval_strategy="epoch",
    load_best_model_at_end=True, metric_for_best_model="eval_loss",
    bf16=False, fp16=False, optim="adamw_torch", report_to="none",
)

trainer = DPOTrainer(
    model=merged,              # base + SFT (merged)
    args=dpo_config,
    train_dataset=train_ds,
    eval_dataset=val_ds,
    tokenizer=tokenizer,
    peft_config=lora_config,   # trl wraps `merged` with this fresh LoRA;
                               # reference = adapter-disabled = merged
)
trainer.train()
trainer.save_model("models/dpo-v1")
```

## 5. Recommended hyperparameters for a tiny run

These are defaults in the script. Change one at a time and re-evaluate.

| Knob | Default | Why |
|---|---|---|
| **`beta`** | 0.1 | Textbook DPO. Higher (0.3) = stay closer to SFT, less drift; lower (0.05) = more aggressive, higher collapse risk |
| **Learning rate** | 5e-6 | **Critical.** DPO needs a much smaller LR than SFT. 1e-5 is borderline aggressive |
| **Epochs** | 1 | DPO collapses faster than SFT. Start with 1, only go to 2–3 if metrics still improving at end of epoch 1 |
| **LoRA r / α** | 16 / 32 | Slightly higher than SFT (which was 8/16) — DPO benefits from a bit more capacity for the preference update |
| **Target modules** | `q,k,v,o_proj` | Same as SFT |
| **Batch / grad-accum** | 1 / 4 | Effective batch 4. MPS-friendly |
| **`max_length`** | 1024 | full sequence (prompt + answer) |
| **`max_prompt_length`** | 512 | how much of the prompt to keep if it's too long |
| **`label_smoothing`** | 0.0 | Set to 0.1 if your labels are noisy (e.g., < 80% rater self-agreement) |
| **Weight decay** | 0.0 | DPO doesn't typically need it; can mask the KL signal |
| **`warmup_ratio`** | 0.1 | Standard |
| **Optimizer** | `adamw_torch` | Standard |
| **Dtype** | fp32 | Same MPS-stability story as SFT. `--dtype bf16` if you need the memory/speed |

## 6. How to use your SFT model as the starting model

Already described in the architecture diagram above. In the script:

```python
base = AutoModelForCausalLM.from_pretrained(args.base, torch_dtype=dtype)
merged = PeftModel.from_pretrained(base, str(args.sft_adapter)).merge_and_unload()
merged.to(device)
```

After `merge_and_unload`, `merged` is a plain `AutoModelForCausalLM` whose
weights = base + SFT. From DPO's perspective this is the "frozen
starting point". The fresh LoRA passed via `peft_config=` is what gets
updated.

trl's adapter-disable trick means the reference forward pass uses the
*merged* model (no extra memory for a second copy of the model). This is
why we merge instead of stacking adapters.

## 7. How to save the DPO adapter

Same as SFT — `trainer.save_model(path)` saves the LoRA weights only:

```
models/dpo-v1/
  adapter_config.json
  adapter_model.safetensors    ← ~5–10 MB at r=16
  tokenizer.json
  tokenizer_config.json
  training_log.json            ← per-step loss + reward stats
  checkpoint-N/                ← per-epoch (pruned via save_total_limit=2)
```

Commit it (small) or push to object storage. Inference combines base +
SFT (merge) + DPO (adapter), shown in `compare_models.py`.

## 8. How to compare SFT vs DPO outputs

```bash
python rlhf/use_cases/customer_support/scripts/compare_models.py \
    --prompts rlhf/use_cases/customer_support/starter_prompts.jsonl --limit 10

# Skip the base if you only want SFT vs DPO
python rlhf/use_cases/customer_support/scripts/compare_models.py \
    --prompts ... --limit 10 --skip-base
```

Prints user prompt, BASE output, SFT output, DPO output for each test
prompt. Use this for:

1. **Smoke test** — eyeball 10 outputs. Does DPO sound noticeably different
   from SFT? If it sounds *worse* (mode-collapsed, repetitive, wrong
   format) that's a failure mode — see § 9.
2. **Rubric-based pairwise comparison** — paste (SFT, DPO) pairs into
   `label.py` (or a copy of it pointed at a different file) and label
   which is better. Compute DPO win-rate over SFT.
3. **Length / format check** — eyeball average length. DPO often pushes
   outputs to either extreme (very long or very short).

Quick win-rate snippet (assuming you've hand-labeled SFT-vs-DPO pairs
into a file):

```bash
jq -s '
  group_by(.winner)
  | map({winner: .[0].winner, count: length})
' sft_vs_dpo_labels.jsonl
```

## 9. Common DPO failure modes

These are the ones you'll actually hit. trl logs `rewards/chosen`,
`rewards/rejected`, `rewards/margins`, `rewards/accuracies` and `kl` per
step — watch them.

| Symptom | Cause | Fix |
|---|---|---|
| **Length collapse** — DPO outputs become either super-short or super-long regardless of prompt | DPO has a documented length bias: longer responses often have lower log-prob and get rewarded. Or your chosen responses are systematically longer than rejected | Use length-balanced pairs; raise `beta` (0.2–0.3); try `loss_type="ipo"` in `DPOConfig` (less length-sensitive) |
| **KL blowup** — `kl` metric grows fast, model output goes off the rails | β too low, LR too high, too many epochs | Raise `beta`, lower `learning_rate` (try 2e-6), train fewer epochs |
| **No learning** — train loss flat, `rewards/margins` ≈ 0 | Often: model + PEFT wrapping wrong, so policy == reference | Confirm `peft_config` is passed and the underlying model is the merged-SFT one (the script does this) |
| **`rewards/accuracies` stuck at ~0.5** | Preferences are noisy or pairs are near-identical | Filter pairs where `chosen ≈ rejected`; re-label with stricter rubric; add `label_smoothing=0.1` |
| **Catastrophic forgetting** — DPO outputs stop following system prompt or escalation rules | LR too high or too many epochs eroded SFT behaviour | Lower LR, stop earlier; consider mixing some SFT examples back in as `chosen` against weak `rejected` |
| **Train loss = 0 immediately** | Duplicate pairs, or every chosen is wildly different from every rejected | `jq` the pairs for dupes; check that `chosen ≈ rejected` isn't slipping past the filter |
| **`rewards/chosen` and `rewards/rejected` both rise** | Model is increasing all probabilities uniformly — not learning preferences | Lower LR, raise beta |
| **`rewards/chosen` decreases while margin still grows** | Reference model is losing probability faster than policy. Still technically learning the preference but quality may degrade | Watch SFT-vs-DPO eyeball; stop early if outputs degrade |
| **OOM on MPS** | fp32 + 4× DPO forward passes is heavy | `--dtype bf16`; or `--max-length 768`; or smaller base |
| **All outputs start with the same boilerplate** | Mode collapse — model exploited a pattern in chosen | Diversify chosen examples; lower epochs |

If the script runs but you can't tell whether DPO helped, you almost
certainly need more / better pairs. Don't tune hyperparameters until you
have a dataset that can show a difference.

## 10. What result counts as success at this stage?

Honest tiers, mostly mirroring the SFT criteria:

| Tier | Criterion |
|---|---|
| **Pass / fail** | Training completes without crashing |
| **Pass / fail** | Adapter file exists, < 20 MB |
| **Pass / fail** | Loading base + merged SFT + DPO adapter and generating produces fluent text |
| **Should pass** | `rewards/margins` trends up over training |
| **Should pass** | `rewards/accuracies` reaches > 0.6 by end of epoch 1 |
| **Should pass** | `kl` stays bounded (e.g., < 10); does not run away |
| **Stretch** | DPO beats SFT on the same 10 held-out prompts in pairwise rubric labeling, ≥ 55% win rate |
| **Stretch** | Average output length is within ~30% of SFT's average (no length collapse) |
| **Stretch** | No verbatim phrases from training-data `chosen` showing up in unseen-prompt outputs |

What is **not** success at this stage:

- Beating GPT-4 or even your base SFT decisively. With 50–100 pairs you
  should expect a small directional improvement, not a transformation.
- Low absolute DPO loss. The numbers aren't comparable across runs;
  trends matter, scalars don't.
- DPO making every output longer / more detailed than SFT. That's the
  length-bias failure mode dressed up as quality.
- Higher BLEU / ROUGE against an ideal answer. Reference-based metrics
  on a tiny set are noise; pairwise human rubric is the real signal.

## What's next

After the first DPO run lands:

1. **Iterate on data, not hyperparameters.** Label another 50–100 pairs
   in `label.py`, re-export, re-train. Effort returns the most signal.
2. **Mix categories deliberately.** Make sure adversarial_safety and
   escalation prompts are over-represented in pairs; they're the
   highest-risk failure surface.
3. **Auto-eval.** Wire up an automated grading harness against the rubric
   so the SFT-vs-DPO comparison doesn't require re-labeling every run.
   This is the subject of the next plan.
