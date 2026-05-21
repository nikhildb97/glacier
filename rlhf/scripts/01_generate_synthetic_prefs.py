"""
Generate the synthetic prompt dataset and synthetic preference pairs the
reward head bootstraps from.

Outputs:
    rlhf/data/prompts.jsonl                 ~120 prompts spanning 6 use cases
    rlhf/data/preferences_synthetic.jsonl   ~800 chosen/rejected pairs

Each prompt is a templated string with a use case label and structured
features (duration, aspect bucket, budget). Each preference pair pits two
models against each other for a single prompt, with the "chosen" model
selected by per-use-case heuristics over model_registry's quality / cost /
latency / reliability columns.

Re-running is safe — the files are overwritten.
"""
from __future__ import annotations

import random
import sys
from dataclasses import dataclass
from pathlib import Path

# Allow running as a script (python rlhf/scripts/01_...).
sys.path.insert(0, str(Path(__file__).resolve().parent.parent.parent))

from rlhf.db import connect  # noqa: E402
from rlhf.model import write_jsonl  # noqa: E402

RNG = random.Random(42)
DATA_DIR = Path(__file__).resolve().parent.parent / "data"

# ── Templated prompts ────────────────────────────────────────────────────────
# Tuples of (use_case, [features], [prompt templates]).

PROMPT_TEMPLATES: list[tuple[str, list[dict], list[str]]] = [
    (
        "product_ad",
        [
            {"duration_seconds": 6, "aspect_ratio_bucket": "widescreen", "budget_sensitive": False},
            {"duration_seconds": 5, "aspect_ratio_bucket": "vertical", "budget_sensitive": False},
            {"duration_seconds": 8, "aspect_ratio_bucket": "widescreen", "budget_sensitive": False},
        ],
        [
            "Cinematic product shot of {item} on a {surface}, slow motion",
            "Premium ad of a {item} in a {setting}, 4K",
            "Hero product shot of {item} with falling petals, dramatic lighting",
            "Brand campaign reel for {item} with bokeh background",
            "Luxury showcase of {item} on a velvet stand, soft focus",
        ],
    ),
    (
        "cinematic",
        [
            {"duration_seconds": 10, "aspect_ratio_bucket": "ultrawide", "budget_sensitive": False},
            {"duration_seconds": 8, "aspect_ratio_bucket": "widescreen", "budget_sensitive": False},
            {"duration_seconds": 12, "aspect_ratio_bucket": "ultrawide", "budget_sensitive": False},
        ],
        [
            "Cinematic drone shot of {setting} at golden hour",
            "Dramatic b-roll of {setting}, ultra widescreen",
            "Epic aerial flyover of {setting} with slow camera movement",
            "Film-grade landscape pan across {setting}, premium quality",
            "Crane shot over {setting} with steadicam smoothness",
        ],
    ),
    (
        "social_reel",
        [
            {"duration_seconds": 4, "aspect_ratio_bucket": "vertical", "budget_sensitive": True},
            {"duration_seconds": 5, "aspect_ratio_bucket": "vertical", "budget_sensitive": True},
            {"duration_seconds": 6, "aspect_ratio_bucket": "square", "budget_sensitive": True},
        ],
        [
            "Fast TikTok reel of {item} {action}, vertical",
            "UGC vertical reel for {item}, quick turnaround",
            "Snappy Instagram short of {item}, cheap and fast",
            "Viral social reel of {item} {action}, short and punchy",
            "Vertical phone-shot reel of {item} unboxing",
        ],
    ),
    (
        "animation",
        [
            {"duration_seconds": 6, "aspect_ratio_bucket": "widescreen", "budget_sensitive": False},
            {"duration_seconds": 7, "aspect_ratio_bucket": "square", "budget_sensitive": False},
            {"duration_seconds": 8, "aspect_ratio_bucket": "widescreen", "budget_sensitive": False},
        ],
        [
            "Stylised animated {character} {action} in a {setting}",
            "Cartoon {character} dancing in a colourful scene",
            "Animated mascot {character} waving hello, stylised",
            "2D animation of {character} {action}, bright palette",
            "Cute animated {character} sliding through {setting}",
        ],
    ),
    (
        "talking_head",
        [
            {"duration_seconds": 12, "aspect_ratio_bucket": "widescreen", "budget_sensitive": False},
            {"duration_seconds": 8, "aspect_ratio_bucket": "vertical", "budget_sensitive": False},
        ],
        [
            "Talking head of a {role} explaining {topic} to camera",
            "Founder spokesperson presenting {topic} in a clean studio",
            "Avatar presenter introducing {topic}, professional tone",
            "Interview-style talking head about {topic}",
        ],
    ),
    (
        "cheap_bulk",
        [
            {"duration_seconds": 5, "aspect_ratio_bucket": "widescreen", "budget_sensitive": True},
            {"duration_seconds": 6, "aspect_ratio_bucket": "widescreen", "budget_sensitive": True},
        ],
        [
            "Bulk cheap stock footage of {setting}",
            "Low-cost b-roll filler of {setting}",
            "Generic stock clip of {setting}, budget rendering",
            "Quick draft reel of {setting}, low quality is fine",
        ],
    ),
]

ITEMS = ["luxury watch", "sneaker", "perfume bottle", "coffee mug", "skincare bottle", "handbag", "headphones"]
SURFACES = ["marble surface", "velvet stand", "wooden table", "white podium"]
SETTINGS = ["mountain landscape", "neon city street", "ocean waves", "desert at dusk", "snowy forest", "rooftop at night"]
ACTIONS = ["spinning", "exploding into petals", "unboxing", "being poured", "floating", "drifting through fog"]
CHARACTERS = ["penguin", "robot", "fox", "cat astronaut", "panda chef"]
ROLES = ["product designer", "AI researcher", "founder", "marketing lead"]
TOPICS = ["a new launch", "the team mission", "Q3 results", "our roadmap"]


def fill(template: str) -> str:
    return template.format(
        item=RNG.choice(ITEMS),
        surface=RNG.choice(SURFACES),
        setting=RNG.choice(SETTINGS),
        action=RNG.choice(ACTIONS),
        character=RNG.choice(CHARACTERS),
        role=RNG.choice(ROLES),
        topic=RNG.choice(TOPICS),
    )


def generate_prompts(n_per_use_case: int = 20) -> list[dict]:
    out: list[dict] = []
    pid = 0
    for use_case, feature_options, templates in PROMPT_TEMPLATES:
        for _ in range(n_per_use_case):
            tmpl = RNG.choice(templates)
            feats = RNG.choice(feature_options)
            out.append(
                {
                    "prompt_id": f"p{pid:04d}",
                    "text": fill(tmpl),
                    "use_case": use_case,
                    "features": feats,
                }
            )
            pid += 1
    return out


# ── Synthetic preference rules ────────────────────────────────────────────────


@dataclass
class ModelRow:
    model_slug: str
    best_for: list[str]
    quality_score: float
    avg_cost_cents: int
    avg_latency_seconds: int
    reliability_score: float

    def score_for(self, use_case: str, budget_sensitive: bool) -> float:
        """Heuristic 'true' utility per use case — the synthetic label oracle."""
        in_best = use_case in self.best_for
        # Normalise.
        q = self.quality_score / 10.0
        c = 1.0 - min(1.0, self.avg_cost_cents / 100.0)
        lat = 1.0 - min(1.0, self.avg_latency_seconds / 180.0)
        rel = self.reliability_score

        if use_case == "product_ad":
            weights = (0.45, 0.25, 0.10, 0.20)
        elif use_case == "cinematic":
            weights = (0.65, 0.05, 0.10, 0.20)
        elif use_case == "social_reel":
            weights = (0.15, 0.35, 0.30, 0.20)
        elif use_case == "animation":
            weights = (0.50, 0.15, 0.15, 0.20)
        elif use_case == "talking_head":
            weights = (0.40, 0.15, 0.20, 0.25)
        elif use_case == "cheap_bulk":
            weights = (0.05, 0.65, 0.15, 0.15)
        else:
            weights = (0.40, 0.30, 0.10, 0.20)

        base = weights[0] * q + weights[1] * c + weights[2] * lat + weights[3] * rel
        if in_best:
            base += 0.08
        if budget_sensitive:
            base += 0.05 * c  # extra push toward cheap models
        return base


def load_models() -> list[ModelRow]:
    rows: list[ModelRow] = []
    with connect() as conn:
        with conn.cursor() as cur:
            cur.execute(
                """
                SELECT model_slug, best_for, quality_score, avg_cost_cents,
                       avg_latency_seconds, reliability_score
                FROM model_registry
                WHERE is_active = true
                  AND output_type = 'video'
                """
            )
            for row in cur.fetchall():
                rows.append(
                    ModelRow(
                        model_slug=row[0],
                        best_for=list(row[1] or []),
                        quality_score=float(row[2]),
                        avg_cost_cents=int(row[3]),
                        avg_latency_seconds=int(row[4]),
                        reliability_score=float(row[5]),
                    )
                )
    if not rows:
        raise SystemExit("model_registry is empty — run `make migrate-local` first")
    return rows


def generate_pairs(prompts: list[dict], models: list[ModelRow], pairs_per_prompt: int = 4) -> list[dict]:
    """Build chosen/rejected pairs by scoring each candidate with the oracle
    and sampling a chosen-vs-rejected pair weighted by score gap (so weakly
    different pairs are less common)."""
    out: list[dict] = []
    for prompt in prompts:
        uc = prompt["use_case"]
        budget = prompt["features"].get("budget_sensitive", False)
        scored = sorted(
            ((m, m.score_for(uc, budget)) for m in models),
            key=lambda t: t[1],
            reverse=True,
        )
        # All pairs (i, j) where i is higher-scored than j.
        candidates: list[tuple[ModelRow, ModelRow, float]] = []
        for i in range(len(scored)):
            for j in range(i + 1, len(scored)):
                gap = scored[i][1] - scored[j][1]
                if gap > 0.005:  # skip near-ties
                    candidates.append((scored[i][0], scored[j][0], gap))
        if not candidates:
            continue
        # Sample without replacement, weighted by gap so confident pairs dominate.
        weights = [gap for _, _, gap in candidates]
        picked_idx: set[int] = set()
        for _ in range(min(pairs_per_prompt, len(candidates))):
            # Manual weighted sample without replacement.
            total = sum(w for i, w in enumerate(weights) if i not in picked_idx)
            if total <= 0:
                break
            r = RNG.random() * total
            running = 0.0
            for idx, w in enumerate(weights):
                if idx in picked_idx:
                    continue
                running += w
                if running >= r:
                    picked_idx.add(idx)
                    break
        for idx in picked_idx:
            chosen, rejected, gap = candidates[idx]
            out.append(
                {
                    "prompt_id": prompt["prompt_id"],
                    "prompt": prompt["text"],
                    "use_case": uc,
                    "features": prompt["features"],
                    "chosen_model": chosen.model_slug,
                    "rejected_model": rejected.model_slug,
                    "source": "synthetic_prior",
                    "weight": 1.0,
                    "gap": round(gap, 4),
                }
            )
    return out


def main() -> None:
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    models = load_models()
    prompts = generate_prompts(n_per_use_case=20)
    pairs = generate_pairs(prompts, models, pairs_per_prompt=5)

    write_jsonl(DATA_DIR / "prompts.jsonl", prompts)
    write_jsonl(DATA_DIR / "preferences_synthetic.jsonl", pairs)

    print(f"wrote {len(prompts)} prompts → {DATA_DIR/'prompts.jsonl'}")
    print(f"wrote {len(pairs)} preference pairs → {DATA_DIR/'preferences_synthetic.jsonl'}")
    print(f"models scored: {[m.model_slug for m in models]}")


if __name__ == "__main__":
    main()
