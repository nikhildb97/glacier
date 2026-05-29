# Phase 2 Training Roadmap — Glacier RLHF Routing MVP

Audience: technical CEO or VC who has read `data/reports/glacier_routing_report.md`
and now wants to understand the path from the deterministic closed loop to a
learned routing policy. This document is the engineering brief, not the pitch.
For the pitch flow see `docs/GLACIER_PITCH_FLOW.md`; for the operator surface
see `docs/GLACIER_CLI.md`.

## Context: what we have, what's missing

The MVP runs the full closed loop locally: prompts come in, the router picks a
video model, mock generations land, feedback is ingested, priors update, the
next recommendation is sharper. Both the v1 SQLite + UCB1 + drift path and the
v2 JSONL + 8-axis composite reward + cost-mode bandit path ship and coexist,
with v2 as the demo-canonical surface. The reward signal is a deterministic
weighted sum — `0.25*user_satisfaction + 0.20*prompt_adherence +
0.15*visual_quality + 0.10*motion_quality + 0.10*cost_efficiency +
0.10*latency + 0.05*reliability + 0.05*safety` — and there is no learned
model anywhere in the routing decision. Phase 2's job is to bridge from this
heuristic loop to a learned reward model plus an improved routing policy,
without breaking the local-first, $0-budget property that makes the demo
portable. The bridge is already half-built: `glacier export-sft`,
`glacier export-dpo`, and `glacier export-evals` materialize the training
datasets from the same feedback rows the live loop consumes, and the
`glacier train-sft --dry-run`, `glacier train-dpo --dry-run`, and
`glacier eval --dry-run` stubs validate those datasets and print the config
that real training would use. None of those commands import PyTorch or touch a
GPU today. They print, by design, "no fine-tuning will run until --dry-run=false
is supported." This document explains when the gate flips, and why.

## When to use SFT

SFT (supervised fine-tuning) is behavior cloning. You hand the model a set of
labeled `(input, ideal_output)` pairs and fit it to reproduce the ideal output
for each input. There is no preference signal, no reward; the model simply
learns to imitate the labeled examples.

In the Glacier context the "ideal output" is **the right routing decision** for
a given prompt — which use-case bucket it falls in, which intent axis applies,
and which model the operator would have approved for that combination. SFT
here is not about generating a video; it is about learning the use-case
classifier and the model-selection head end-to-end from operator-approved
examples. The training signal is "operator says this prompt routes to Pika
under `social_media_ad` for cost-mode `balanced`", which is exactly the shape
of the rows `glacier export-sft` emits today.

SFT is the right tool when:

- The ground truth is unambiguous ("operator says this is the right route").
- You have enough examples per bucket to cover the input distribution.
- The behavior you want is imitation of demonstrated routes, not optimization
  against a scalar.

SFT is the wrong tool when the signal is a preference *between* two outputs
for the same prompt — that is DPO's job — or when the signal is a continuous
reward that the model should optimize against, which is the reward-model +
bandit setup the v2 composite already approximates deterministically.

## When to use DPO

DPO (direct preference optimization) takes pairs of `(chosen, rejected)`
responses for the same prompt and fits the model so its likelihood ratio
between the two matches the implicit Bradley-Terry preference. There is no
explicit reward model; the preference data and the loss carry the signal.

In the Glacier context: when a user says "I prefer the route to Pika over the
route to Kling for this TikTok prompt," DPO directly pushes the policy toward
Pika-like routes for prompts that look similar in feature space. That is the
shape of the rows `glacier export-dpo` emits, gated on user feedback having
both `preferred_model_id` and `rejected_model_id` set.

DPO is the right tool when:

- You have pairwise preference data that beats the cost and noise of
  separately training a reward model.
- The chosen / rejected signal is consistent enough that the implicit BT model
  is well-defined.

DPO is the wrong tool when many preferences contradict each other (label
noise dominates and the implicit reward is incoherent), or when what you
actually have is a labeled scalar reward — in that case train an explicit
reward model and use it inside the bandit.

## Why we are not training yet

- **Sample size.** 24 SFT examples and 22 DPO pairs from the current seed are
  far below the thresholds at which training generalizes. The working
  consensus for a small open base is ~1,000 SFT examples and ~500 DPO pairs
  minimum before evaluation curves stabilize. Training at the seed scale
  would memorize, not generalize.
- **Label quality.** The seed dataset is hand-crafted to be plausibly
  distributed across use cases and models, not collected from real users.
  Training on seed labels would learn the seed's biases — the labeler's
  intuition about what `cinematic_scene` should route to — not real
  preference data.
- **Infrastructure cost.** Real training pulls in PyTorch + transformers + TRL
  + PEFT, runs minutes on CPU and hours on a single GPU per loop, and
  requires either MPS on a developer laptop or a paid cloud GPU. The MVP's
  whole point is that the demo runs on a laptop with no paid infra; adding a
  training dependency that breaks that property is a regression until the
  data warrants it.
- **Alignment risk.** A learned routing policy trained on under-labeled data
  overfits to label noise and is not auditable the way the deterministic
  8-axis composite is. Today an operator can read the reward formula and
  explain a route to a customer. A small MLP trained on 24 examples cannot
  be explained, and it is not better than the formula it would replace.
- **Pitch optics.** Training internals are not the story. The visible
  UI→backend→next-recommendation loop already demonstrates the value
  proposition end-to-end. Adding learned components before they
  differentiate the demo trades a clean narrative for engineering surface
  area.

## Data volume needed before training

| Stage | Minimum | Recommended | Current (seed) |
|---|---|---|---|
| SFT | 500 examples | 1,000–5,000 | 24 |
| DPO | 200 pairs | 500–2,000 | 22 |
| Eval (held-out) | 100 cases | 300+ | 29 |

The recommended numbers assume a small open base (Qwen2.5-0.5B-Instruct or a
similarly sized instruction-tuned model) and a single clean use-case bucket.
Glacier's routing taxonomy spans roughly 10 buckets — `cinematic_scene`,
`social_media_ad`, `talking_head`, `character_animation`, `product_ad`,
`b_roll`, and the longer tail — and behavior diverges sharply between them.
Multi-bucket routing inflates the per-stage requirements by roughly 3–5×,
because the policy must learn a separate input distribution per bucket and
cannot share gradient cleanly across them. The realistic threshold before
training a single shared policy starts paying back over the deterministic
heuristic is on the order of 5,000 SFT examples and 1,500 DPO pairs, with at
least 300 held-out eval cases distributed across the buckets so a regression
in one does not get washed out in the aggregate.

## How this improves the routing agent later

- A learned **use-case classifier** replaces the brittle keyword rules in
  `infer_use_case` and generalizes to prompts the keyword list does not
  cover — a `cinematic` cue without the literal word "cinematic," a brand
  name that implies `product_ad` without saying "product."
- A learned **intent classifier** does the same for the secondary axis,
  capturing tone, format, and platform signals the deterministic rules miss.
- A learned **reward model** (DPO-style, BT-scored) replaces the
  deterministic 8-axis composite and captures inter-axis trade-offs the
  weighted sum cannot — e.g. that for `social_media_ad` users will trade
  visual quality for prompt adherence past a threshold, but the reverse for
  `cinematic_scene`.
- A learned **routing policy** (the SFT-trained head) replaces or augments
  the cost-mode-weighted ranker and handles cold-start cases via
  prompt-conditioned priors instead of uniform fallbacks. A new model with no
  history gets a prior conditioned on its declared capabilities and the
  prompt's features, not an exploration coin-flip.
- Each upgrade is testable independently against the eval set generated by
  `glacier export-evals`. We gate roll-outs on top-1 routing accuracy plus a
  cost-regression check, so the learned components only ship when they
  measurably beat what they replace.

## Implementation roadmap

| Phase | Milestone | What changes |
|---|---|---|
| Phase 2.1 | Reach 1,000 SFT examples | Activate `glacier train-sft` (remove the dry-run gate); evaluate against the seed eval cases |
| Phase 2.2 | Reach 500 DPO pairs | Activate `glacier train-dpo`; chain DPO on top of the SFT adapter |
| Phase 2.3 | Eval automated | `glacier eval` runs in CI; gates merges that regress top-1 alignment or cost |
| Phase 2.4 | Replace keyword classifiers | Swap `infer_use_case` and `classify_intent` for the SFT-trained heads behind a feature flag, with the keyword rules as the fallback path |
| Phase 2.5 | Learned reward model | Replace the v2 8-axis composite with a small MLP head trained on labeled rewards; A/B test against the deterministic formula in the bandit and only promote on win |

Each row's milestone is a data-volume gate, not a calendar date. The order
matters: SFT first because it teaches the policy the shape of the routing
decision; DPO second because it sharpens preferences on top of a policy that
already produces sane routes; eval automation third because it locks in
non-regression before classifiers are swapped; the keyword and composite
replacements last, because they are the surfaces with the highest
operator-visible blast radius if they regress.

## Honest limitations (still)

- Training does not eliminate the need for real user data. It only converts
  labeled data into a learned policy. The labels are still the bottleneck.
- The routing policy is only as good as the operator-approved examples. A
  biased labeler produces biased routes; the model launders the bias, it does
  not remove it.
- DPO's pairwise signal is more sample-efficient per labeled row than SFT, but
  it is more sensitive to noisy labels — a few contradictory preference pairs
  destabilize the implicit BT model in a way SFT's per-example loss does not.
- No amount of training fixes a cold-start case: a brand-new model with no
  history has no prior. The bandit's exploration term still matters, and the
  learned policy inherits the same problem in a different shape.
- The v1 SQLite path (smoke harness) and the v2 JSONL path (seed-based, demo
  canonical) will eventually need to converge on a single source of truth.
  Today they do not. That is fine for the demo and is acknowledged tech debt
  for the production path.

## Pointers

- Operator walkthrough: `docs/GLACIER_CLI.md`.
- Pitch flow: `docs/GLACIER_PITCH_FLOW.md`.
- Data contracts: `docs/contracts/glacier-prompts.md`,
  `docs/contracts/glacier-feedback.md`, `docs/contracts/glacier-schemas.md`.
- Live report: `data/reports/glacier_routing_report.md`.

Last reviewed: 2026-05-29
