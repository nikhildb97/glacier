# SFT (Supervised Fine-Tuning) Pipeline

LoRA fine-tune a small instruct model on the customer-support edited
ideals, on a 16 GB Apple Silicon Mac, $0 spend, output a portable
~5 MB adapter file you can load anywhere.

## TL;DR

```bash
pip install -r rlhf/use_cases/customer_support/requirements.txt
python rlhf/use_cases/customer_support/scripts/train_sft.py
# → rlhf/use_cases/customer_support/models/sft-v1/   (adapter + tokenizer)

python rlhf/use_cases/customer_support/scripts/infer.py \
    --prompts rlhf/use_cases/customer_support/starter_prompts.jsonl \
    --limit 5 --compare
# → eyeball base vs SFT outputs side-by-side
```

First run downloads ~3 GB of Qwen weights into `~/.cache/huggingface/`. One-time.

## 1. Recommended base models for low-compute SFT

| Model | Params | RAM (fp32) | Notes |
|---|---|---|---|
| `Qwen/Qwen2.5-0.5B-Instruct` | 0.5 B | ~2 GB | Tiniest viable. Use if 16 GB is tight |
| **`Qwen/Qwen2.5-1.5B-Instruct`** | 1.5 B | ~6 GB | **Default.** Matches Ollama generation; fits in 16 GB comfortably |
| `HuggingFaceTB/SmolLM2-1.7B-Instruct` | 1.7 B | ~7 GB | Strong newer alternative |
| `meta-llama/Llama-3.2-1B-Instruct` | 1.2 B | ~5 GB | Needs HF Hub access acceptance |
| `Qwen/Qwen2.5-3B-Instruct` | 3 B | ~12 GB | Borderline on 16 GB — switch to bf16 if you go here |

Pick **Qwen2.5-1.5B-Instruct**. Same family as your Ollama generation step, so the SFT'd adapter loads on top of the same base.

### QLoRA on Apple Silicon — the trap

The standard QLoRA path (`bitsandbytes` 4-bit quant) **does not work on MPS**. `bitsandbytes` is CUDA-only. Symptoms: install succeeds, `import bitsandbytes` fails, or training crashes mid-step.

Options if 1.5B fp32 doesn't fit:

1. **Switch to bf16** (`--dtype bf16`) — halves memory, ~2× speed. Some MPS operator gaps still exist; revert to fp32 if you hit errors.
2. **Use a smaller base** (Qwen2.5-0.5B).
3. **Switch frameworks to `mlx-lm`** — Apple's native ML framework, has real 4-bit QLoRA on MPS, ~2–3× faster than HF on M-series. Adapter format differs from PEFT, so factor in a one-time integration cost if you go this route.

For an MVP, stay on HF + PEFT in fp32. Optimise later.

## 2. How many examples for a first test?

| Examples | What you'll see |
|---|---|
| < 10 | Don't bother — noise dominates |
| 20–30 | Loss curve looks sensible, outputs feel slightly more "in tone", easy to overfit |
| **50–100** | Sweet spot for a first test — visible style/format change, clear val-loss signal |
| 200–500 | First time real generalisation gains are believable |
| 1000+ | Adapter quality plateaus for this kind of narrow task; collect more *diverse* data instead of more of the same |

For your MVP: write the `ideal_answer` field for ~30–50 prompts via the labeling app (`LABELING.md`), export with `export_preferences.py`, train. Honest expectation: at 50 examples the model will *sound* more like your gold answers but won't reliably generalise to unseen prompt types.

## 3. SFT JSONL format

Already defined in `SCHEMAS.md` (`sft_example`). HF chat-template format:

```json
{"sft_id":"sft001","prompt_id":"p001","source":"e001","messages":[{"role":"system","content":"You are a customer support agent for Aurora ..."},{"role":"user","content":"How do I reset my password?"},{"role":"assistant","content":"You can reset your password at https://aurora.app/forgot. The one-time link is valid for 15 minutes; check spam if it doesn't arrive."}],"created_at":"2026-05-20T14:20:00Z"}
```

Only `messages` is required by the trainer. Everything else is provenance — the script ignores it.

## 4. Train / validation split

- **80 / 20** train / val. With 50 examples that's 40 train / 10 val. Don't go below 8–10 in val or your loss will be wild.
- Deterministic shuffle (`--seed 42`), then take the last `--val-fraction` for val.
- **No k-fold.** Overkill at this scale; the training run is short, just inspect the val loss curve.
- **Hold a separate test set** outside both train and val — your `eval_examples.jsonl` (or 10 prompts you manually set aside). The validation set is for early stopping; the test set is for honest "did this work" judgement after training.
- **Stratify if you can.** The current script does a uniform random shuffle. If you grow past ~200 examples, group by `category` in the source prompt and stratify so escalation + adversarial categories are represented in val.

Honest framing: with 40 train examples, val loss is a noisy signal. The real quality bar is reading 10 outputs and comparing them to your ideals.

## 5. Python training script

Full file: `scripts/train_sft.py`. The shape:

```python
# 1. Load + split sft_examples.jsonl (deterministic shuffle, last 20% → val)
rows = load_jsonl(args.data)
random.seed(args.seed); random.shuffle(rows)
n_val = max(1, int(len(rows) * 0.2))
val_rows, train_rows = rows[:n_val], rows[n_val:]

# 2. Tokenizer + base model on MPS
tokenizer = AutoTokenizer.from_pretrained(args.base)
if tokenizer.pad_token is None:
    tokenizer.pad_token = tokenizer.eos_token
model = AutoModelForCausalLM.from_pretrained(args.base, torch_dtype=torch.float32).to("mps")

# 3. Apply chat template once → single "text" column
train_ds = Dataset.from_list(train_rows).map(
    lambda ex: {"text": tokenizer.apply_chat_template(ex["messages"], tokenize=False)},
    remove_columns=["messages"],
)

# 4. LoRA: rank 8 on attention projections only
lora_config = LoraConfig(
    r=8, lora_alpha=16, lora_dropout=0.05,
    target_modules=["q_proj", "k_proj", "v_proj", "o_proj"],
    bias="none", task_type="CAUSAL_LM",
)

# 5. SFTTrainer with PEFT
trainer = SFTTrainer(
    model=model,
    args=SFTConfig(
        output_dir=str(args.output),
        num_train_epochs=3, learning_rate=2e-4,
        per_device_train_batch_size=1, gradient_accumulation_steps=4,
        save_strategy="epoch", eval_strategy="epoch",
        load_best_model_at_end=True, metric_for_best_model="eval_loss",
        max_seq_length=1024, dataset_text_field="text",
        bf16=False, fp16=False, optim="adamw_torch", report_to="none",
    ),
    train_dataset=train_ds, eval_dataset=val_ds,
    peft_config=lora_config, tokenizer=tokenizer,
)
trainer.train()
trainer.save_model(str(args.output))   # writes ~5 MB adapter, not the full model
```

CLI flags exist for everything (rank, alpha, LR, epochs, dtype, base model) — see `python scripts/train_sft.py --help`.

## 6. Config values for tiny training

These are the defaults; tweak only if you have a reason.

| Knob | Default | Why |
|---|---|---|
| **LoRA rank `r`** | 8 | ~5 MB adapter; raising to 16 doubles params with marginal gains at this data scale |
| **LoRA alpha** | 16 | `alpha = 2 × r` is the convention |
| **LoRA dropout** | 0.05 | Modest regularisation; bump to 0.1 if you see overfitting |
| **Target modules** | `q,k,v,o_proj` | Attention projections only — best size/quality ratio. Adding `gate/up/down_proj` ≈ doubles adapter for marginal gain |
| **Learning rate** | 2e-4 | LoRA tolerates much higher LR than full FT |
| **Epochs** | 3 | At 40 examples, 5+ epochs starts memorising; 1 epoch under-fits |
| **Batch size** | 1 + grad-accum 4 | Effective batch 4. MPS doesn't handle larger micro-batches well at 1.5B |
| **Max seq length** | 1024 | Support prompts + answers are short; truncate longer if you have them |
| **Warmup ratio** | 0.1 | Standard |
| **Weight decay** | 0.01 | Standard |
| **Optimizer** | `adamw_torch` | Standard; `adamw_torch_fused` is faster on CUDA only |
| **Dtype** | fp32 | MPS bf16 has operator gaps; fp32 is safe. Try `--dtype bf16` for 2× speed |

## 7. How to avoid overfitting

At 40 training examples, you *will* overfit if you let it run. Mitigations in order of impact:

1. **Stop early.** `load_best_model_at_end=True` + `metric_for_best_model="eval_loss"` (both set by default) — at end of training the trainer reloads the checkpoint with lowest val loss, not the last one.
2. **Few epochs.** Default is 3. Don't go above 5.
3. **Low LoRA rank.** r=8 caps adapter capacity. r=4 if you have <30 examples.
4. **Read 5 val outputs after each epoch.** If they sound rote/parroted (verbatim phrases from training), you've overfit. Drop epochs or rank.
5. **Diversify, don't repeat.** 100 prompts each covering one rubric > 1000 prompts that all rephrase "reset my password".
6. **Don't fall in love with low train loss.** Train loss going to ~0 means memorisation, not learning. Watch val loss.

What does *not* help much at this scale:
- Heavier weight decay (the gradient is too noisy for it to matter).
- Aggressive LoRA dropout (above 0.1) — usually just slows convergence.
- Larger eval set (real signal comes from reading outputs, not from the val loss scalar).

## 8. How to save the adapter

`trainer.save_model(path)` does the right thing automatically when `peft_config` is set — it saves the LoRA weights only (~5 MB), not the full model. Output structure:

```
models/sft-v1/
  adapter_config.json
  adapter_model.safetensors    ← the actual weights (~5 MB at r=8)
  tokenizer.json
  tokenizer_config.json
  special_tokens_map.json
  training_log.json            ← per-step loss history
  checkpoint-N/                ← per-epoch checkpoints (deleted as you go past save_total_limit)
```

You commit this folder (~5 MB total) or store it in object storage. The base model is downloaded on demand from HF on the inference machine.

## 9. How to test the fine-tuned model

`scripts/infer.py` loads the base + adapter and generates:

```bash
# Single-model inference
python rlhf/use_cases/customer_support/scripts/infer.py \
    --prompts rlhf/use_cases/customer_support/starter_prompts.jsonl --limit 10

# Base only (the baseline you're trying to beat)
python rlhf/use_cases/customer_support/scripts/infer.py \
    --prompts ... --limit 10 --base-only

# Both, side-by-side
python rlhf/use_cases/customer_support/scripts/infer.py \
    --prompts ... --limit 10 --compare
```

Three-tier eval, easiest to hardest:

1. **Smoke test (5 minutes).** Run `--compare` on 5 random prompts, read the outputs. Does the SFT model sound more in-tone? Does it follow the rubric better? If yes → win.
2. **Held-out rubric grading (30 minutes).** Run on your 10 held-out eval prompts. Open the labeling app, treat each (base output, sft output) pair as a candidate pair, label them. Compute SFT win-rate vs base. Target: ≥ 60%.
3. **Format/grounding metrics (automatable).** For each output, score: did it follow the rubric criteria (regex over expected_behavior keywords)? Did it stay under length cap? Did it cite the right URL? These are cheap and signal overfitting (memorised rubrics phrases → suspicious).

Loading the adapter for inference manually:

```python
from peft import PeftModel
from transformers import AutoModelForCausalLM, AutoTokenizer
import torch

tok = AutoTokenizer.from_pretrained("Qwen/Qwen2.5-1.5B-Instruct")
base = AutoModelForCausalLM.from_pretrained("Qwen/Qwen2.5-1.5B-Instruct", torch_dtype=torch.float32).to("mps")
model = PeftModel.from_pretrained(base, "rlhf/use_cases/customer_support/models/sft-v1").eval()
```

## 10. What counts as success at this stage?

Honest bar, in order:

| Tier | Criterion | What it means |
|---|---|---|
| **Pass / fail** | Training completes without crashing | Your env is set up. Half of all SFT runs die here |
| **Pass / fail** | Final adapter file exists and is < 20 MB | LoRA actually worked (not silently full FT) |
| **Pass / fail** | Loading the adapter and generating produces fluent text in the right format | The adapter loads correctly and doesn't break the base model |
| **Should pass** | Val loss decreased for ≥ 1 epoch, then plateaued or rose | Some learning happened. If val loss only ever rises, your data is too small or your LR is too high |
| **Should pass** | SFT outputs follow the system-prompt format more consistently than base | Style transfer worked |
| **Stretch** | On 10 held-out prompts, SFT beats base ≥ 60% of the time on rubric-based pairwise comparison | First sign of real improvement |
| **Stretch** | SFT outputs don't sound parroted (no verbatim repetition of training-data phrases) | You didn't overfit |

What is **not** a success criterion at this stage:
- Beating GPT-4 / Claude. You won't, with 50 examples of a 1.5B model.
- Low absolute val loss. Loss values aren't comparable across models; trends matter, scalars don't.
- ROUGE / BLEU against ideal answers. Reference-based metrics on a tiny set are noise.
- Faster generation than the base. LoRA inference is the same speed.

If your tier-1 and tier-2 boxes are checked, you have a working SFT pipeline. Iterate on data quality and quantity before tweaking hyperparameters — at this scale, 100 more good examples beats any LoRA-rank tuning.

## What's next

DPO on top of this SFT adapter, using the preference pairs you already
have. The starter command will be roughly:

```bash
python scripts/train_dpo.py --sft-adapter models/sft-v1 --pairs data/preference_pairs.jsonl
```

That script is the subject of the next plan.
