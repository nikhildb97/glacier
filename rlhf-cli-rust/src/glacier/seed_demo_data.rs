//! `glacier seed-demo-data [--output-dir <path>] [--force]` — deterministically
//! generate a hand-crafted demo dataset for the video-routing RLHF MVP.
//!
//! Writes three JSONL files into `output_dir` (default `data/glacier/seed/`):
//!
//! * `prompts.jsonl` — 50 hand-crafted `VideoPrompt` rows, 5 per use case across
//!   the canonical 10 use cases.
//! * `models.jsonl`  — 6 `ProviderModel` archetypes (Runway / Pika / Luma /
//!   Kling / OSS AnimateDiff / Vega Cinema) with strengths, weaknesses, tiers,
//!   and per-use-case routing hints.
//! * `runs.jsonl`    — ≥ 100 `GenerationRun` rows. For each prompt we pick 2
//!   candidate models, mark one as the bandit's choice via a deterministic
//!   tier-weighted rule, and synthesize cost / latency / quality around the
//!   chosen model's averages using the same 10 % / 20 % / 5 % noise envelopes
//!   as `rlhf/workers/glacier/mock_gen.py`. A small share of runs (≈ 8 %) are
//!   stamped as failures so the demo dataset isn't degenerately green.
//!
//! Everything is deterministic — same seed in, byte-identical files out. No
//! Cargo dependency on `rand`; we use a tiny inline LCG.
//!
//! Every record runs through its schema's `Validate` impl before write; if any
//! row fails validation the whole command bails before touching disk. The seed
//! is generated correct by construction, so a failure here means the generator
//! has a bug.

use crate::cmd::Ctx;
use crate::glacier::schemas::{
    feedback::{OperatorFeedback, UserFeedback},
    generation_run::GenerationRun,
    provider_model::ProviderModel,
    video_prompt::VideoPrompt,
    FeedbackId, ModelId, PromptId, RunId, Validate, CURRENT_SCHEMA_VERSION,
};
use anyhow::{bail, Context, Result};
use std::path::Path;
use tracing::info;

/// Single deterministic seed for the whole batch. Bumping this is a wire change.
const SEED: u64 = 0xDEC0_1DED_E70_0_5EED;

/// Fixed base ISO-8601 timestamp the generator uses for all `imported_at` /
/// `created_at` fields. Pinning this keeps the JSONL byte-stable across runs
/// (otherwise the determinism test would always fail).
const BASE_TS: &str = "2026-05-29T00:00:00.000Z";

/// 10 canonical use cases the demo covers, in order.
const USE_CASES: &[&str] = &[
    "creator_short",
    "product_ad",
    "cinematic_scene",
    "educational_explainer",
    "social_media_ad",
    "stock_footage",
    "real_estate_video",
    "app_demo",
    "music_video",
    "brand_campaign",
];

/// Public entry point — wired from `src/bin/glacier.rs`.
pub fn run(ctx: &Ctx, output_dir: &Path, force: bool) -> Result<()> {
    let abs_dir = if output_dir.is_absolute() {
        output_dir.to_path_buf()
    } else {
        ctx.root.join(output_dir)
    };

    info!(
        dir = %abs_dir.display(),
        force,
        "seed-demo-data: generating deterministic demo dataset"
    );

    let prompts_path = abs_dir.join("prompts.jsonl");
    let models_path = abs_dir.join("models.jsonl");
    let runs_path = abs_dir.join("runs.jsonl");
    let user_feedback_path = abs_dir.join("user_feedback.jsonl");
    let operator_feedback_path = abs_dir.join("operator_feedback.jsonl");

    if !force {
        for p in [
            &prompts_path,
            &models_path,
            &runs_path,
            &user_feedback_path,
            &operator_feedback_path,
        ] {
            if p.exists() {
                bail!("{} already exists; pass --force to overwrite", p.display());
            }
        }
    }

    // 1. Models first — prompts and runs both reference these.
    let models = build_models();
    for m in &models {
        m.validate().map_err(|v| {
            anyhow::anyhow!("model {} failed validate: {}", m.model_id, v.join("; "))
        })?;
    }

    // 2. Prompts.
    let prompts = build_prompts();
    for p in &prompts {
        p.validate().map_err(|v| {
            anyhow::anyhow!("prompt {} failed validate: {}", p.prompt_id, v.join("; "))
        })?;
    }
    if prompts.len() < 50 {
        bail!("seed: expected >= 50 prompts, got {}", prompts.len());
    }

    // 3. Runs — deterministic LCG seeded by SEED. We thread the rng across
    //    the run + feedback builders so the feedback rows draw from the same
    //    sequence after the runs are emitted (matching the spec's "stream
    //    from the same generator after the runs are emitted" rule).
    let mut rng = Lcg::new(SEED);
    let runs = build_runs(&prompts, &models, &mut rng)?;
    for r in &runs {
        r.validate()
            .map_err(|v| anyhow::anyhow!("run {} failed validate: {}", r.run_id, v.join("; ")))?;
    }
    if runs.len() < 100 {
        bail!("seed: expected >= 100 runs, got {}", runs.len());
    }

    // 4. User feedback (60+) and operator feedback (40+).
    let user_feedback = build_user_feedback(&runs, &models, &mut rng);
    for u in &user_feedback {
        u.validate().map_err(|v| {
            anyhow::anyhow!(
                "user feedback {} failed validate: {}",
                u.feedback_id,
                v.join("; ")
            )
        })?;
    }
    if user_feedback.len() < 60 {
        bail!(
            "seed: expected >= 60 user_feedback rows, got {}",
            user_feedback.len()
        );
    }
    let operator_feedback = build_operator_feedback(&runs, &mut rng);
    for o in &operator_feedback {
        o.validate().map_err(|v| {
            anyhow::anyhow!(
                "operator feedback {} failed validate: {}",
                o.feedback_id,
                v.join("; ")
            )
        })?;
    }
    if operator_feedback.len() < 40 {
        bail!(
            "seed: expected >= 40 operator_feedback rows, got {}",
            operator_feedback.len()
        );
    }

    // 5. Write — only after every record passed validation.
    std::fs::create_dir_all(&abs_dir).with_context(|| format!("creating {}", abs_dir.display()))?;
    write_jsonl(&prompts_path, &prompts)?;
    write_jsonl(&models_path, &models)?;
    write_jsonl(&runs_path, &runs)?;
    write_jsonl(&user_feedback_path, &user_feedback)?;
    write_jsonl(&operator_feedback_path, &operator_feedback)?;

    // Note: this command only writes JSONL — it does not touch SQLite. That
    // keeps `make glacier-smoke` byte-stable (the smoke harness asserts an
    // exact prompts/runs row count and would fail if seed-demo-data pre-
    // populated those tables). The v1.1 feedback ingest commands resolve
    // run_ids and model_ids against both SQLite and `data/glacier/seed/`,
    // so the seed remains end-to-end usable without crossing into DB writes.

    println!(
        "seed-demo-data: wrote {} prompts, {} models, {} runs, {} user_feedback, {} operator_feedback to {}",
        prompts.len(),
        models.len(),
        runs.len(),
        user_feedback.len(),
        operator_feedback.len(),
        abs_dir
            .strip_prefix(&ctx.root)
            .unwrap_or(abs_dir.as_path())
            .display()
    );
    info!(
        prompts = prompts.len(),
        models = models.len(),
        runs = runs.len(),
        user_feedback = user_feedback.len(),
        operator_feedback = operator_feedback.len(),
        "seed-demo-data: done"
    );
    Ok(())
}

/// Serialize each record to a JSON line and write the file atomically enough
/// for a demo generator (single create + write). One trailing newline per row.
fn write_jsonl<T: serde::Serialize>(path: &Path, rows: &[T]) -> Result<()> {
    use std::io::Write;
    let mut f =
        std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    for r in rows {
        let line = serde_json::to_string(r)
            .with_context(|| format!("serializing to {}", path.display()))?;
        f.write_all(line.as_bytes())?;
        f.write_all(b"\n")?;
    }
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────────
// Models.
// ─────────────────────────────────────────────────────────────────────────────

struct ModelSpec {
    model_id: &'static str,
    name: &'static str,
    provider: &'static str,
    quality_tier: &'static str,
    cost_tier: &'static str,
    strengths: &'static [&'static str],
    weaknesses: &'static [&'static str],
    use_cases: &'static [&'static str],
    base_cost: f64,
    base_latency_ms: f64,
    base_quality: f64,
    base_reliability: f64,
    /// Whether image_to_video is supported in addition to text_to_video.
    image_to_video: bool,
}

const MODEL_SPECS: &[ModelSpec] = &[
    ModelSpec {
        model_id: "runway_gen3_style",
        name: "Runway Gen3 Style",
        provider: "runway",
        quality_tier: "high",
        cost_tier: "high",
        strengths: &["photorealism", "motion fidelity", "prompt adherence"],
        weaknesses: &[
            "high cost on long durations",
            "occasional flicker on fast pans",
        ],
        use_cases: &["cinematic_scene", "brand_campaign", "stock_footage"],
        base_cost: 95.0,
        base_latency_ms: 85_000.0,
        base_quality: 8.8,
        base_reliability: 0.93,
        image_to_video: false,
    },
    ModelSpec {
        model_id: "pika_creator_style",
        name: "Pika Creator Style",
        provider: "pika",
        quality_tier: "medium",
        cost_tier: "medium",
        strengths: &["character animation", "expressive faces", "fast iteration"],
        weaknesses: &["weaker on physical realism", "limited aspect ratios"],
        use_cases: &["creator_short", "social_media_ad", "music_video"],
        base_cost: 55.0,
        base_latency_ms: 45_000.0,
        base_quality: 7.6,
        base_reliability: 0.90,
        image_to_video: false,
    },
    ModelSpec {
        model_id: "luma_dream_style",
        name: "Luma Dream Style",
        provider: "luma",
        quality_tier: "high",
        cost_tier: "medium",
        strengths: &[
            "natural camera moves",
            "smooth interpolation",
            "image-to-video",
        ],
        weaknesses: &["inconsistent text rendering", "slower on 16:9 wide"],
        use_cases: &["cinematic_scene", "real_estate_video", "stock_footage"],
        base_cost: 70.0,
        base_latency_ms: 60_000.0,
        base_quality: 8.4,
        base_reliability: 0.91,
        image_to_video: true,
    },
    ModelSpec {
        model_id: "kling_motion_style",
        name: "Kling Motion Style",
        provider: "kling",
        quality_tier: "high",
        cost_tier: "medium",
        strengths: &["long-duration motion coherence", "dance + sports"],
        weaknesses: &["weaker on stylized animation", "limited language coverage"],
        use_cases: &["music_video", "social_media_ad", "creator_short"],
        base_cost: 75.0,
        base_latency_ms: 90_000.0,
        base_quality: 8.5,
        base_reliability: 0.94,
        image_to_video: false,
    },
    ModelSpec {
        model_id: "oss_animatediff_lite",
        name: "OSS AnimateDiff Lite",
        provider: "open_source",
        quality_tier: "low",
        cost_tier: "low",
        strengths: &["self-host friendly", "deterministic", "no rate limits"],
        weaknesses: &["quality cap below premium tiers", "no native audio"],
        use_cases: &["educational_explainer", "app_demo", "stock_footage"],
        base_cost: 18.0,
        base_latency_ms: 35_000.0,
        base_quality: 6.4,
        base_reliability: 0.83,
        image_to_video: true,
    },
    ModelSpec {
        model_id: "vega_cinema_premium",
        name: "Vega Cinema Premium",
        provider: "vega_studio",
        quality_tier: "premium",
        cost_tier: "premium",
        strengths: &[
            "film-grade color",
            "anamorphic look",
            "high-fps motion blur",
        ],
        weaknesses: &["latency on complex shots", "premium-tier cost"],
        use_cases: &["cinematic_scene", "brand_campaign"],
        base_cost: 180.0,
        base_latency_ms: 140_000.0,
        base_quality: 9.4,
        base_reliability: 0.96,
        image_to_video: false,
    },
];

fn build_models() -> Vec<ProviderModel> {
    MODEL_SPECS
        .iter()
        .enumerate()
        .map(|(idx, spec)| {
            let mut supported_input_types = vec!["text_to_video".to_string()];
            if spec.image_to_video {
                supported_input_types.push("image_to_video".to_string());
            }
            ProviderModel {
                schema_version: CURRENT_SCHEMA_VERSION.to_string(),
                model_id: ModelId::new(spec.model_id),
                name: spec.name.to_string(),
                provider: Some(spec.provider.to_string()),
                base_cost: spec.base_cost,
                base_latency_ms: spec.base_latency_ms,
                base_quality: spec.base_quality,
                base_reliability: spec.base_reliability,
                supported_aspect_ratios: vec![
                    "9:16".to_string(),
                    "16:9".to_string(),
                    "1:1".to_string(),
                ],
                supported_input_types,
                status: "active".to_string(),
                registered_at: bump_ts(BASE_TS, idx as i64),
                strengths: spec.strengths.iter().map(|s| s.to_string()).collect(),
                weaknesses: spec.weaknesses.iter().map(|s| s.to_string()).collect(),
                quality_tier: Some(spec.quality_tier.to_string()),
                cost_tier: Some(spec.cost_tier.to_string()),
                supported_use_cases: spec.use_cases.iter().map(|s| s.to_string()).collect(),
            }
        })
        .collect()
}

// ─────────────────────────────────────────────────────────────────────────────
// Prompts.
// ─────────────────────────────────────────────────────────────────────────────

/// Per-use-case `(prompt_text, aspect_ratio, duration_seconds, input_type,
/// budget_tier)`. Five rows per use case, hand-crafted. Order matters — the
/// rng pulls from these slots deterministically downstream.
const PROMPT_SPECS: &[(&str, &[(&str, &str, u32, &str, &str)])] = &[
    (
        "creator_short",
        &[
            (
                "a quick day-in-the-life shot of a barista pulling espresso with steam swirling in slow motion, vertical 9:16, 6 seconds",
                "9:16", 6, "text_to_video", "cheap",
            ),
            (
                "vertical 9:16 vlog clip of a runner lacing up sneakers at sunrise on an empty city sidewalk, 7 seconds",
                "9:16", 7, "text_to_video", "standard",
            ),
            (
                "quick handheld pan over an open journal with morning light, pencil rolling across the page, 9:16, 5 seconds",
                "9:16", 5, "text_to_video", "cheap",
            ),
            (
                "creator unboxing shot of a sneaker box opening with tissue paper rustling, 9:16, 8 seconds",
                "9:16", 8, "text_to_video", "standard",
            ),
            (
                "POV bike-handlebar ride through a leafy neighborhood at golden hour, vertical 9:16, 6 seconds",
                "9:16", 6, "text_to_video", "cheap",
            ),
        ],
    ),
    (
        "product_ad",
        &[
            (
                "sleek smartphone rotating on a glass pedestal with neon city reflections, 1:1, premium tier, 8 seconds",
                "1:1", 8, "text_to_video", "premium",
            ),
            (
                "wireless earbuds dropping into their charging case with crisp magnetic snap, soft studio lighting, 1:1, 6 seconds",
                "1:1", 6, "text_to_video", "standard",
            ),
            (
                "matte black skincare bottle slowly turning on a marble surface with drifting water droplets, 1:1, 7 seconds",
                "1:1", 7, "text_to_video", "premium",
            ),
            (
                "stainless-steel watch closing on a wrist with metallic clink and lens flare, 1:1, 5 seconds",
                "1:1", 5, "text_to_video", "standard",
            ),
            (
                "running shoe striking wet pavement with splash freeze-frame and brand logo reveal, 16:9, 8 seconds",
                "16:9", 8, "text_to_video", "premium",
            ),
        ],
    ),
    (
        "cinematic_scene",
        &[
            (
                "wide anamorphic drone shot sweeping over fog-shrouded mountain peaks at golden hour, 21:9, 12 seconds",
                "21:9", 12, "text_to_video", "premium",
            ),
            (
                "slow dolly push into a lone lighthouse on a storm-lashed cliff at dusk, 21:9, 10 seconds",
                "21:9", 10, "text_to_video", "premium",
            ),
            (
                "cinematic crane shot of a candlelit cathedral with dust motes drifting through stained-glass beams, 16:9, 12 seconds",
                "16:9", 12, "text_to_video", "premium",
            ),
            (
                "anamorphic tracking shot of a vintage car cresting a coastal highway at sunset, 21:9, 10 seconds",
                "21:9", 10, "text_to_video", "premium",
            ),
            (
                "moody steadicam walk through a neon-soaked rainy alley with reflections rippling, 21:9, 15 seconds",
                "21:9", 15, "text_to_video", "premium",
            ),
        ],
    ),
    (
        "educational_explainer",
        &[
            (
                "animated whiteboard explaining photosynthesis with hand-drawn diagrams over a clean background, 16:9, 30 seconds",
                "16:9", 30, "text_to_video", "cheap",
            ),
            (
                "flat-color motion graphics breaking down compound interest with bouncing coin icons, 16:9, 25 seconds",
                "16:9", 25, "text_to_video", "cheap",
            ),
            (
                "minimalist 2D explainer of how DNS resolution works with arrows hopping between server icons, 16:9, 30 seconds",
                "16:9", 30, "text_to_video", "cheap",
            ),
            (
                "kid-friendly cartoon walk-through of the water cycle with smiling clouds and a flowing river, 16:9, 28 seconds",
                "16:9", 28, "text_to_video", "standard",
            ),
            (
                "tutorial-style screen recording overlay explaining keyboard shortcuts with floating callouts, 16:9, 20 seconds",
                "16:9", 20, "text_to_video", "cheap",
            ),
        ],
    ),
    (
        "social_media_ad",
        &[
            (
                "punchy 6-second TikTok ad of a hand grabbing an iced coffee with bold sans-serif captions popping in, 9:16, 6 seconds",
                "9:16", 6, "text_to_video", "standard",
            ),
            (
                "vertical Instagram Reels ad of a fitness band closing on a wrist with energetic edits, 9:16, 8 seconds",
                "9:16", 8, "text_to_video", "standard",
            ),
            (
                "snappy 7-second YouTube Short of three meal-kit dishes plated in quick cuts, 9:16, 7 seconds",
                "9:16", 7, "text_to_video", "standard",
            ),
            (
                "bouncy Reels ad of a candle being lit with text overlays calling out scent notes, 9:16, 6 seconds",
                "9:16", 6, "text_to_video", "cheap",
            ),
            (
                "vertical ad for a language-learning app with split-screen smiling users and a streak counter, 9:16, 8 seconds",
                "9:16", 8, "text_to_video", "standard",
            ),
        ],
    ),
    (
        "stock_footage",
        &[
            (
                "generic b-roll of pedestrians crossing a sunlit downtown intersection from a low angle, 16:9, 12 seconds",
                "16:9", 12, "text_to_video", "cheap",
            ),
            (
                "stock b-roll of waves lapping a quiet beach at sunrise with no people in frame, 16:9, 10 seconds",
                "16:9", 10, "text_to_video", "cheap",
            ),
            (
                "evergreen stock clip of a coffee shop interior with customers blurred in the background, 16:9, 10 seconds",
                "16:9", 10, "text_to_video", "standard",
            ),
            (
                "stock loop of clouds time-lapsing over a wide green field, 16:9, 15 seconds",
                "16:9", 15, "text_to_video", "cheap",
            ),
            (
                "office b-roll of hands typing on a laptop with soft window light, 16:9, 8 seconds",
                "16:9", 8, "text_to_video", "cheap",
            ),
        ],
    ),
    (
        "real_estate_video",
        &[
            (
                "smooth dolly tour of a modern lakeside home moving from foyer to lake-view living room, 16:9, 20 seconds",
                "16:9", 20, "text_to_video", "standard",
            ),
            (
                "gimbal walk-through of a renovated downtown loft with exposed brick and large windows, 16:9, 18 seconds",
                "16:9", 18, "text_to_video", "standard",
            ),
            (
                "aerial reveal of a suburban backyard pool transitioning to a kitchen interior, 16:9, 16 seconds",
                "16:9", 16, "text_to_video", "premium",
            ),
            (
                "slow pan across a sunlit master bedroom into a spa-like ensuite bath, 16:9, 15 seconds",
                "16:9", 15, "text_to_video", "standard",
            ),
            (
                "twilight exterior dolly of a hillside home with warm interior lights glowing through windows, 16:9, 14 seconds",
                "16:9", 14, "text_to_video", "premium",
            ),
        ],
    ),
    (
        "app_demo",
        &[
            (
                "screen-recording style walkthrough of a mobile budgeting app showing a new transaction flow, 9:16, 20 seconds",
                "9:16", 20, "text_to_video", "cheap",
            ),
            (
                "animated demo of a SaaS dashboard with charts updating live as a cursor clicks filters, 16:9, 25 seconds",
                "16:9", 25, "text_to_video", "standard",
            ),
            (
                "clean UI walkthrough of a meditation app's onboarding screens with soft transitions, 9:16, 18 seconds",
                "9:16", 18, "text_to_video", "cheap",
            ),
            (
                "developer-tool product demo showing a code editor running tests and highlighting results, 16:9, 22 seconds",
                "16:9", 22, "text_to_video", "standard",
            ),
            (
                "mobile food-delivery app demo from search to order confirmation with thumb taps, 9:16, 20 seconds",
                "9:16", 20, "text_to_video", "cheap",
            ),
        ],
    ),
    (
        "music_video",
        &[
            (
                "energetic indie band performing on a rooftop at sunset with quick edits to the city skyline, 16:9, 30 seconds",
                "16:9", 30, "text_to_video", "premium",
            ),
            (
                "stylized dance crew moving through a neon-lit warehouse with strobe-synced cuts, 9:16, 25 seconds",
                "9:16", 25, "text_to_video", "premium",
            ),
            (
                "moody close-ups of a singer in a smoke-filled studio intercut with abstract liquid shots, 9:16, 28 seconds",
                "9:16", 28, "text_to_video", "premium",
            ),
            (
                "high-speed road-trip montage cut to a driving electronic beat with sunset reflections on the windshield, 16:9, 25 seconds",
                "16:9", 25, "text_to_video", "standard",
            ),
            (
                "k-pop style group choreography on a glossy LED-floor stage with light bursts on the downbeat, 9:16, 24 seconds",
                "9:16", 24, "text_to_video", "premium",
            ),
        ],
    ),
    (
        "brand_campaign",
        &[
            (
                "cinematic brand hero film of an athlete training before sunrise intercut with a logo reveal, 16:9, 30 seconds",
                "16:9", 30, "text_to_video", "premium",
            ),
            (
                "polished outdoor brand campaign of a family hiking through autumn forest with warm color grade, 16:9, 28 seconds",
                "16:9", 28, "text_to_video", "premium",
            ),
            (
                "luxury automotive brand spot with a sedan gliding through a coastal road at dusk, 21:9, 30 seconds",
                "21:9", 30, "text_to_video", "premium",
            ),
            (
                "global tech brand montage of diverse engineers collaborating across cities with a crisp logo close, 16:9, 25 seconds",
                "16:9", 25, "text_to_video", "premium",
            ),
            (
                "fashion brand campaign of a model walking a sunlit beach in slow motion with a tagline lock-up, 21:9, 28 seconds",
                "21:9", 28, "text_to_video", "premium",
            ),
        ],
    ),
];

fn build_prompts() -> Vec<VideoPrompt> {
    let mut out = Vec::with_capacity(50);
    let mut order = 0_i64;
    for (use_case, rows) in PROMPT_SPECS {
        debug_assert!(
            USE_CASES.contains(use_case),
            "prompt spec use_case {use_case} not in USE_CASES"
        );
        for (text, aspect, dur, input_type, budget) in *rows {
            let prompt_id = VideoPrompt::derive_id(text);
            out.push(VideoPrompt {
                schema_version: CURRENT_SCHEMA_VERSION.to_string(),
                prompt_id,
                prompt: (*text).to_string(),
                use_case: Some((*use_case).to_string()),
                aspect_ratio: Some((*aspect).to_string()),
                duration_seconds: Some(*dur),
                input_type: Some((*input_type).to_string()),
                budget_tier: Some((*budget).to_string()),
                source: Some("seed_demo_data".to_string()),
                imported_at: bump_ts(BASE_TS, order),
            });
            order += 1;
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Runs.
// ─────────────────────────────────────────────────────────────────────────────

/// Tiny deterministic linear-congruential PRNG. Numerical Recipes constants.
/// We deliberately roll our own to avoid pulling `rand` into Cargo.toml.
struct Lcg(u64);

impl Lcg {
    fn new(seed: u64) -> Self {
        // Guard against degenerate zero seed.
        Self(seed.wrapping_add(0x9E37_79B9_7F4A_7C15))
    }
    fn next_u64(&mut self) -> u64 {
        // Numerical Recipes LCG: x = a*x + c (mod 2^64).
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }
    /// Uniform float in [0, 1).
    fn next_f64(&mut self) -> f64 {
        // Use the top 53 bits for a uniform double.
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }
    /// Approximate standard normal via the Box-Muller transform. Deterministic
    /// given the LCG state. Single sample per call (we throw the cosine half
    /// away) — fine for demo noise.
    fn gauss(&mut self) -> f64 {
        let u1 = self.next_f64().max(1e-12);
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).sin()
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = (self.next_u64() as usize) % items.len();
        &items[idx]
    }
}

fn build_runs(
    prompts: &[VideoPrompt],
    models: &[ProviderModel],
    rng: &mut Lcg,
) -> Result<Vec<GenerationRun>> {
    let mut runs: Vec<GenerationRun> = Vec::with_capacity(120);
    let mut row_order = 0_i64;
    const FAILURE_REASONS: &[&str] = &[
        "safety_filter",
        "provider_timeout",
        "rate_limited",
        "content_moderation",
    ];

    for prompt in prompts {
        let use_case = prompt.use_case.as_deref().unwrap_or("");
        let candidates = pick_candidates(use_case, models);
        if candidates.len() < 2 {
            bail!(
                "internal: prompt {} ended up with fewer than 2 candidates",
                prompt.prompt_id
            );
        }
        let candidate_ids: Vec<ModelId> = candidates.iter().map(|m| m.model_id.clone()).collect();
        let chosen_idx = pick_chosen_idx(&candidates);

        for (rank, model) in candidates.iter().enumerate() {
            // Sample with the same envelopes as `rlhf/workers/glacier/mock_gen.py`.
            let cost = clamp(
                model.base_cost * (1.0 + 0.10 * rng.gauss()),
                model.base_cost * 0.5,
                model.base_cost * 2.0,
            );
            let latency_ms = clamp(
                model.base_latency_ms * (1.0 + 0.20 * rng.gauss()),
                model.base_latency_ms * 0.5,
                model.base_latency_ms * 2.0,
            );
            let quality = clamp(model.base_quality * (1.0 + 0.05 * rng.gauss()), 0.0, 10.0);

            // Failure rate ≈ 8 %. Deterministic per (prompt, rank, rng).
            let is_failure = rng.next_f64() < 0.08;
            let (outcome, mock_video_url, failure_reason) = if is_failure {
                (
                    "failure".to_string(),
                    None,
                    Some((*rng.pick(FAILURE_REASONS)).to_string()),
                )
            } else {
                (
                    "success".to_string(),
                    Some(format!(
                        "mock://{}/{}.mp4",
                        model.model_id, prompt.prompt_id
                    )),
                    None,
                )
            };

            let run_id = synth_ulid(SEED ^ row_order as u64);
            runs.push(GenerationRun {
                schema_version: CURRENT_SCHEMA_VERSION.to_string(),
                run_id: RunId::new(run_id),
                prompt_id: PromptId::new(prompt.prompt_id.0.clone()),
                model_id: model.model_id.clone(),
                mock_video_url,
                cost: round2(cost),
                latency_ms: round0(latency_ms),
                quality: round2(quality),
                outcome,
                failure_reason,
                reward: None,
                created_at: bump_ts(BASE_TS, row_order),
                intent: Some(paraphrase_intent(prompt)),
                candidate_model_ids: candidate_ids.clone(),
                mock_output_summary: Some(summarize_output(prompt, model, rank == chosen_idx)),
            });
            row_order += 1;
        }
    }

    // Sprinkle a few additional failure runs so the demo dataset has visible
    // bad outputs to point at. Deterministic indices via the rng. We pick five
    // prompts and run them again on a (likely-mismatched) low-tier model.
    let extra_failure_seeds: [usize; 5] = [3, 11, 21, 33, 47];
    for prompt_idx in extra_failure_seeds {
        let prompt = &prompts[prompt_idx % prompts.len()];
        let candidates = pick_candidates(prompt.use_case.as_deref().unwrap_or(""), models);
        let candidate_ids: Vec<ModelId> = candidates.iter().map(|m| m.model_id.clone()).collect();
        // Force the OSS lite model as the chosen — its lower reliability is
        // what makes the failure plausible. If it isn't already in candidates,
        // top up so the validate-time `model_id ∈ candidates` invariant holds.
        let oss = models
            .iter()
            .find(|m| m.model_id.as_str() == "oss_animatediff_lite")
            .expect("oss model present");
        let mut candidate_ids = candidate_ids;
        if !candidate_ids.iter().any(|c| c == &oss.model_id) {
            candidate_ids.push(oss.model_id.clone());
        }
        let reason = (*rng.pick(FAILURE_REASONS)).to_string();
        let run_id = synth_ulid(SEED ^ (row_order as u64).wrapping_add(0xF1A_5C0));
        runs.push(GenerationRun {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            run_id: RunId::new(run_id),
            prompt_id: PromptId::new(prompt.prompt_id.0.clone()),
            model_id: oss.model_id.clone(),
            mock_video_url: None,
            cost: round2(oss.base_cost),
            latency_ms: round0(oss.base_latency_ms),
            quality: 0.0,
            outcome: "failure".to_string(),
            failure_reason: Some(reason),
            reward: None,
            created_at: bump_ts(BASE_TS, row_order),
            intent: Some(paraphrase_intent(prompt)),
            candidate_model_ids: candidate_ids,
            mock_output_summary: Some(format!(
                "stamped failure on oss_animatediff_lite for use_case={}",
                prompt.use_case.as_deref().unwrap_or("unknown")
            )),
        });
        row_order += 1;
    }

    Ok(runs)
}

/// Pick the candidate set for a given use_case: models that explicitly support
/// it, plus a top-quality fallback if fewer than 2 do. Deterministic ordering.
fn pick_candidates<'a>(use_case: &str, models: &'a [ProviderModel]) -> Vec<&'a ProviderModel> {
    let mut out: Vec<&ProviderModel> = models
        .iter()
        .filter(|m| m.supported_use_cases.iter().any(|u| u == use_case))
        .collect();
    if out.len() < 2 {
        // Top up with the highest-quality models not already in the set.
        let mut by_quality: Vec<&ProviderModel> = models.iter().collect();
        by_quality.sort_by(|a, b| {
            b.base_quality
                .partial_cmp(&a.base_quality)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        for m in by_quality {
            if out.len() >= 3 {
                break;
            }
            if !out.iter().any(|x| x.model_id == m.model_id) {
                out.push(m);
            }
        }
    } else if out.len() > 3 {
        out.truncate(3);
    }
    out
}

/// Tier-weighted scoring: higher quality is better, higher cost penalizes,
/// reliability nudges ties. Returns the index of the chosen candidate.
fn pick_chosen_idx(candidates: &[&ProviderModel]) -> usize {
    let qweight = |t: Option<&str>| match t {
        Some("low") => 1.0,
        Some("medium") => 2.0,
        Some("high") => 3.0,
        Some("premium") => 4.0,
        _ => 2.0,
    };
    let cweight = |t: Option<&str>| match t {
        Some("low") => 1.0,
        Some("medium") => 1.5,
        Some("high") => 2.5,
        Some("premium") => 3.5,
        _ => 1.5,
    };
    let mut best_idx = 0;
    let mut best_score = f64::MIN;
    for (i, m) in candidates.iter().enumerate() {
        let q = qweight(m.quality_tier.as_deref());
        let c = cweight(m.cost_tier.as_deref());
        // Quality wins, cost penalizes, reliability is a small kicker.
        let score = q - 0.5 * c + 0.2 * m.base_reliability;
        if score > best_score {
            best_score = score;
            best_idx = i;
        }
    }
    best_idx
}

fn paraphrase_intent(prompt: &VideoPrompt) -> String {
    let use_case = prompt.use_case.as_deref().unwrap_or("general");
    let head: String = prompt
        .prompt
        .split(',')
        .next()
        .unwrap_or(&prompt.prompt)
        .trim()
        .to_string();
    format!("[{use_case}] {head}")
}

fn summarize_output(prompt: &VideoPrompt, model: &ProviderModel, chosen: bool) -> String {
    let dur = prompt.duration_seconds.unwrap_or(8);
    let ar = prompt.aspect_ratio.as_deref().unwrap_or("16:9");
    let role = if chosen { "chosen" } else { "alt-candidate" };
    format!(
        "{dur}-second {ar} mock clip via {} ({role})",
        model.model_id
    )
}

// ─────────────────────────────────────────────────────────────────────────────
// Feedback.
// ─────────────────────────────────────────────────────────────────────────────

const QUALITY_TAGS_POOL: &[&str] = &[
    "sharp",
    "natural-motion",
    "on-brand",
    "crisp-audio",
    "color-accurate",
    "smooth-transitions",
    "expressive-faces",
];
const FAILURE_TAGS_POOL: &[&str] = &[
    "blurry",
    "off-brand",
    "motion-tearing",
    "audio-clip",
    "wrong-aspect-ratio",
    "uncanny-faces",
    "duration-mismatch",
];

const POSITIVE_COMMENTS: &[&str] = &[
    "loved the lighting and pacing",
    "great motion and composition",
    "this nailed the brand tone",
    "smooth cuts, very on-brief",
    "exactly the look I wanted",
];
const NEGATIVE_COMMENTS: &[&str] = &[
    "looked bad — motion was tearing",
    "off-brand for what I asked for",
    "audio clipped at the end",
    "too blurry for a hero shot",
    "feels uncanny and stiff",
];
const MIXED_COMMENTS: &[&str] = &[
    "good idea but execution mid",
    "right vibe, wrong colors",
    "promising but needs cleanup",
];

fn build_user_feedback(
    runs: &[GenerationRun],
    models: &[ProviderModel],
    rng: &mut Lcg,
) -> Vec<UserFeedback> {
    let mut out: Vec<UserFeedback> = Vec::with_capacity(80);
    let success_runs: Vec<&GenerationRun> =
        runs.iter().filter(|r| r.outcome == "success").collect();
    // Pick ~60 % of the success-run pool — clamps to at least 60 rows.
    let target = ((success_runs.len() as f64) * 0.6).round() as usize;
    let n = target.max(60).min(success_runs.len());
    for i in 0..n {
        let run = success_runs[i];
        let bucket_roll = rng.next_f64();
        let (rating, thumbs_up, q_tags, f_tags, comment_pool, rlhf_score) = if bucket_roll < 0.70 {
            // Positive cohort.
            let rating = if rng.next_f64() < 0.5 { 5_u8 } else { 4_u8 };
            let n_q = 1 + ((rng.next_u64() as usize) % 3);
            let q: Vec<String> = (0..n_q)
                .map(|_| (*rng.pick(QUALITY_TAGS_POOL)).to_string())
                .collect();
            (
                Some(rating),
                Some(true),
                dedupe(q),
                Vec::<String>::new(),
                POSITIVE_COMMENTS,
                Some(round2(0.78 + 0.18 * rng.next_f64())),
            )
        } else if bucket_roll < 0.90 {
            // Negative cohort.
            let rating = if rng.next_f64() < 0.5 { 1_u8 } else { 2_u8 };
            let n_f = 1 + ((rng.next_u64() as usize) % 3);
            let f: Vec<String> = (0..n_f)
                .map(|_| (*rng.pick(FAILURE_TAGS_POOL)).to_string())
                .collect();
            (
                Some(rating),
                Some(false),
                Vec::<String>::new(),
                dedupe(f),
                NEGATIVE_COMMENTS,
                Some(round2(0.05 + 0.20 * rng.next_f64())),
            )
        } else {
            // Mixed cohort.
            (
                Some(3_u8),
                None,
                dedupe(vec![(*rng.pick(QUALITY_TAGS_POOL)).to_string()]),
                dedupe(vec![(*rng.pick(FAILURE_TAGS_POOL)).to_string()]),
                MIXED_COMMENTS,
                Some(round2(0.45 + 0.15 * rng.next_f64())),
            )
        };
        let comment = (*rng.pick(comment_pool)).to_string();
        let thumbs = thumbs_up.map(|b| if b { "up" } else { "down" }.to_string());

        // Cross-comparison: some rows attach a preferred_model_id (positives)
        // or rejected_model_id (negatives); occasionally both (a clear pair).
        let (preferred, rejected) = pick_pref_pair(run, models, thumbs_up, rng);

        out.push(UserFeedback {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            feedback_id: FeedbackId::new(synth_ulid(SEED ^ (0xFEED_u64 + i as u64))),
            run_id: run.run_id.clone(),
            rating,
            rlhf_comment: Some(comment),
            rlhf_score,
            thumbs,
            thumbs_up,
            preferred_model_id: preferred,
            rejected_model_id: rejected,
            quality_tags: q_tags,
            failure_tags: f_tags,
            source: "cli-user".to_string(),
            created_at: bump_ts(BASE_TS, 1000 + i as i64),
        });
    }
    out
}

fn pick_pref_pair(
    run: &GenerationRun,
    models: &[ProviderModel],
    thumbs_up: Option<bool>,
    rng: &mut Lcg,
) -> (Option<ModelId>, Option<ModelId>) {
    let mut other_candidates: Vec<&ModelId> = run
        .candidate_model_ids
        .iter()
        .filter(|m| m != &&run.model_id)
        .collect();
    if other_candidates.is_empty() {
        // Top up with a non-matching catalog model.
        for m in models {
            if m.model_id != run.model_id {
                other_candidates.push(&m.model_id);
                break;
            }
        }
    }
    let other = other_candidates
        .first()
        .map(|m| (*m).clone())
        .unwrap_or_else(|| run.model_id.clone());
    let roll = rng.next_f64();
    match thumbs_up {
        Some(true) if roll < 0.6 => {
            // Preferred = the chosen model.
            if roll < 0.3 {
                (Some(run.model_id.clone()), Some(other.clone()))
            } else {
                (Some(run.model_id.clone()), None)
            }
        }
        Some(false) if roll < 0.6 => {
            // Rejected = the chosen model; preferred = the other candidate.
            if roll < 0.3 {
                (Some(other.clone()), Some(run.model_id.clone()))
            } else {
                (None, Some(run.model_id.clone()))
            }
        }
        _ => (None, None),
    }
}

fn dedupe(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v.dedup();
    v
}

fn build_operator_feedback(runs: &[GenerationRun], rng: &mut Lcg) -> Vec<OperatorFeedback> {
    let mut out: Vec<OperatorFeedback> = Vec::with_capacity(60);
    let reviewers = ["reviewer_alice", "reviewer_bob", "reviewer_carol"];
    // 1 op-feedback per ~3rd run, biased toward success runs. Aim for >= 40.
    let mut row_idx = 0_usize;
    for (i, run) in runs.iter().enumerate() {
        if i % 3 != 0 {
            continue;
        }
        let high_quality = run.quality >= 7.0 && run.outcome == "success";
        let low_quality = run.outcome == "failure" || run.quality < 5.0;

        // Score distribution centered on the run's existing quality (scaled to
        // [0, 1] from the 0–10 quality scale).
        let center = (run.quality / 10.0).clamp(0.0, 1.0);
        // Pick 4–6 score fields to populate so all rows carry signal but vary
        // their axis coverage.
        let n_scores = 4 + ((rng.next_u64() as usize) % 3);
        let score_at =
            |rng: &mut Lcg, jitter: f64| -> f64 { clamp(center + jitter * rng.gauss(), 0.0, 1.0) };
        let pa = if n_scores > 0 {
            Some(round2(score_at(rng, 0.05)))
        } else {
            None
        };
        let vq = if n_scores > 1 {
            Some(round2(score_at(rng, 0.06)))
        } else {
            None
        };
        let mq = if n_scores > 2 {
            Some(round2(score_at(rng, 0.07)))
        } else {
            None
        };
        let bs = if n_scores > 3 {
            Some(round2(score_at(rng, 0.05)))
        } else {
            None
        };
        let realism = if n_scores > 4 {
            Some(round2(score_at(rng, 0.06)))
        } else {
            None
        };
        let cost_ok = if n_scores > 5 {
            Some(round2(score_at(rng, 0.10)))
        } else {
            None
        };

        let approved_train = if high_quality {
            Some(rng.next_f64() < 0.70)
        } else if low_quality {
            Some(false)
        } else {
            Some(rng.next_f64() < 0.40)
        };
        let approved_eval = if high_quality {
            Some(rng.next_f64() < 0.85)
        } else {
            Some(rng.next_f64() < 0.30)
        };

        let category = if low_quality {
            Some("instruction_follow".to_string())
        } else {
            None
        };
        let note = if low_quality {
            "low-quality output, do not promote".to_string()
        } else if high_quality {
            "clean and on-brief".to_string()
        } else {
            "mid result, needs another pass".to_string()
        };

        let reviewer = reviewers[row_idx % reviewers.len()];
        out.push(OperatorFeedback {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            feedback_id: FeedbackId::new(synth_ulid(SEED ^ (0xC0FFEE_u64 + row_idx as u64))),
            run_id: run.run_id.clone(),
            operator_id: reviewer.to_string(),
            category,
            note: Some(note),
            override_reward: None,
            mark_as_ideal: high_quality && rng.next_f64() < 0.20,
            policy_violation: false,
            prompt_adherence_score: pa,
            visual_quality_score: vq,
            motion_quality_score: mq,
            brand_safety_score: bs,
            realism_score: realism,
            cost_acceptability_score: cost_ok,
            latency_acceptability_score: None,
            approved_for_training: approved_train,
            approved_for_eval: approved_eval,
            created_at: bump_ts(BASE_TS, 2000 + row_idx as i64),
        });
        row_idx += 1;
        if row_idx >= 60 {
            break;
        }
    }
    out
}

// ─────────────────────────────────────────────────────────────────────────────
// Helpers.
// ─────────────────────────────────────────────────────────────────────────────

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}
fn round0(x: f64) -> f64 {
    x.round()
}
fn clamp(x: f64, lo: f64, hi: f64) -> f64 {
    if x < lo {
        lo
    } else if x > hi {
        hi
    } else {
        x
    }
}

/// Bump the millisecond component of an ISO-8601 timestamp by `n`. We never go
/// past 60 s because n ≤ ~150 in this generator. Keeps the output stable across
/// runs (don't call `iso_now()` here).
fn bump_ts(base: &str, n: i64) -> String {
    let parsed =
        chrono::DateTime::parse_from_rfc3339(base).expect("BASE_TS is a hand-written constant");
    let bumped = parsed + chrono::Duration::milliseconds(n);
    bumped
        .with_timezone(&chrono::Utc)
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// Build a 26-character Crockford-base32 ULID-ish string deterministically
/// from a u64 seed. Not a real ULID (we don't carry a real timestamp prefix),
/// but it satisfies the schema's 26-char length check and is stable.
fn synth_ulid(seed: u64) -> String {
    const ALPHA: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut state = seed.wrapping_add(0xA5A5_A5A5_A5A5_A5A5);
    let mut out = String::with_capacity(26);
    for _ in 0..26 {
        // Step a small Weyl sequence + mixer so consecutive chars decorrelate.
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let idx = ((state >> 32) as usize) & 0x1F;
        out.push(ALPHA[idx] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Tiny RAII-ish tmp dir that cleans up on drop. We can't pull `tempfile`
    /// into Cargo.toml — see the "No new Cargo deps" constraint — so this is
    /// the minimal local stand-in.
    struct TmpDir(std::path::PathBuf);
    impl TmpDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let p = std::env::temp_dir().join(format!("glacier-seed-test-{pid}-{tag}-{n}"));
            std::fs::create_dir_all(&p).expect("mkdir tmpdir");
            Self(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn fresh_ctx(root: &Path) -> Ctx {
        Ctx::new(root.to_path_buf()).expect("ctx")
    }

    #[test]
    fn generator_is_deterministic() {
        // Run twice into two independent temp dirs and assert file equality.
        let a = TmpDir::new("det-a");
        let b = TmpDir::new("det-b");
        let ctx_a = fresh_ctx(a.path());
        let ctx_b = fresh_ctx(b.path());
        run(&ctx_a, &a.path().join("seed"), true).expect("run a");
        run(&ctx_b, &b.path().join("seed"), true).expect("run b");
        for name in ["prompts.jsonl", "models.jsonl", "runs.jsonl"] {
            let ba = std::fs::read(a.path().join("seed").join(name)).expect("read a");
            let bb = std::fs::read(b.path().join("seed").join(name)).expect("read b");
            assert_eq!(ba, bb, "{name} differs across runs");
        }
    }

    #[test]
    fn refuses_overwrite_without_force() {
        let t = TmpDir::new("refuse");
        let ctx = fresh_ctx(t.path());
        let out = t.path().join("seed");
        run(&ctx, &out, false).expect("first run");
        let err = run(&ctx, &out, false).expect_err("should refuse second");
        let msg = format!("{err:#}");
        assert!(
            msg.contains("--force") || msg.contains("already exists"),
            "expected refusal message, got {msg}"
        );
        // With --force it overwrites cleanly.
        run(&ctx, &out, true).expect("forced second run");
    }

    #[test]
    fn prompt_count_at_least_50_evenly_distributed() {
        let prompts = build_prompts();
        assert!(prompts.len() >= 50, "got only {} prompts", prompts.len());
        let mut by_uc: BTreeMap<String, usize> = BTreeMap::new();
        for p in &prompts {
            *by_uc
                .entry(p.use_case.clone().unwrap_or_default())
                .or_insert(0) += 1;
        }
        for uc in USE_CASES {
            let count = by_uc.get(*uc).copied().unwrap_or(0);
            assert!(count >= 5, "use_case {uc} has only {count} prompts");
        }
    }

    #[test]
    fn every_run_chooses_a_candidate_model() {
        let prompts = build_prompts();
        let models = build_models();
        let runs = build_runs(&prompts, &models, &mut Lcg::new(SEED)).expect("build runs");
        assert!(
            runs.len() >= 100,
            "expected >= 100 runs, got {}",
            runs.len()
        );
        for r in &runs {
            assert!(
                r.candidate_model_ids.iter().any(|c| c == &r.model_id),
                "run {} chose {} but candidates are {:?}",
                r.run_id,
                r.model_id,
                r.candidate_model_ids
            );
        }
    }

    #[test]
    fn failure_rows_have_no_url_and_have_reason() {
        let prompts = build_prompts();
        let models = build_models();
        let runs = build_runs(&prompts, &models, &mut Lcg::new(SEED)).expect("build runs");
        let failures: Vec<&GenerationRun> =
            runs.iter().filter(|r| r.outcome == "failure").collect();
        assert!(
            !failures.is_empty(),
            "expected at least some failure rows for demo realism"
        );
        for f in failures {
            assert!(
                f.mock_video_url.is_none(),
                "failure has a URL: {:?}",
                f.mock_video_url
            );
            assert!(
                f.failure_reason
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false),
                "failure missing reason: {f:?}"
            );
        }
    }

    #[test]
    fn every_record_passes_validate() {
        let prompts = build_prompts();
        for p in &prompts {
            p.validate()
                .unwrap_or_else(|v| panic!("prompt {} invalid: {}", p.prompt_id, v.join("; ")));
        }
        let models = build_models();
        for m in &models {
            m.validate()
                .unwrap_or_else(|v| panic!("model {} invalid: {}", m.model_id, v.join("; ")));
        }
        let runs = build_runs(&prompts, &models, &mut Lcg::new(SEED)).expect("build runs");
        for r in &runs {
            r.validate()
                .unwrap_or_else(|v| panic!("run {} invalid: {}", r.run_id, v.join("; ")));
        }
    }

    #[test]
    fn exactly_six_models_with_required_fields() {
        let models = build_models();
        assert_eq!(models.len(), 6);
        for m in &models {
            assert!(
                !m.strengths.is_empty(),
                "model {} missing strengths",
                m.model_id
            );
            assert!(
                !m.weaknesses.is_empty(),
                "model {} missing weaknesses",
                m.model_id
            );
            assert!(m.quality_tier.is_some());
            assert!(m.cost_tier.is_some());
            assert!(!m.supported_use_cases.is_empty());
        }
    }
}
