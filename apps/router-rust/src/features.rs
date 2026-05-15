use serde::{Deserialize, Serialize};

/// Binary feature flags extracted from a video generation prompt.
///
/// Every flag is deterministic: given the same inputs the same flags
/// are always produced.  The extraction pass runs client-side on every
/// `/route` call so it must stay fast — no allocations beyond the
/// lowercase copy of the prompt.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct PromptFeatureFlags {
    // ── Content type ─────────────────────────────────────────────────
    pub product_ad: bool,
    pub cinematic: bool,
    pub social_reel: bool,
    pub talking_head: bool,
    pub character_animation: bool,
    // ── Motion ───────────────────────────────────────────────────────
    pub motion_heavy: bool,
    pub camera_motion: bool,
    // ── Content requirements ─────────────────────────────────────────
    pub text_or_logo_rendering: bool,
    pub high_visual_fidelity: bool,
    // ── Optimisation intent ──────────────────────────────────────────
    pub fast_draft: bool,
    pub budget_sensitive: bool,
    pub quality_sensitive: bool,
    pub latency_sensitive: bool,
    // ── Consistency / motion quality ─────────────────────────────────
    pub requires_consistency: bool,
    pub requires_realistic_motion: bool,
}

/// Extract deterministic feature flags from a video prompt and its
/// associated request parameters.
///
/// Rules are MVP keyword rules: substring matching on the lowercased
/// prompt string, with additional signal from `use_case`,
/// `aspect_ratio`, `duration_seconds`, and `input_type`.
///
/// Scoring priority (highest → lowest):
///   1. Explicit `use_case` value
///   2. Prompt keywords
///   3. Structural request parameters (aspect ratio, duration, input type)
pub fn extract_prompt_features(
    prompt: &str,
    use_case: Option<&str>,
    duration_seconds: i32,
    aspect_ratio: &str,
    input_type: &str,
) -> PromptFeatureFlags {
    let text = prompt.to_lowercase();
    let uc = use_case.map(|u| u.to_lowercase());

    // ── Content type ─────────────────────────────────────────────────

    let product_ad = uc_is(&uc, &["product_ad", "product ad", "fashion", "food"])
        || has_any(&text, &[
            "product", "commercial", "advertisement", "brand",
            "perfume", "skincare", "sneaker", "shoe", "bottle",
            "launch", "promo", "campaign",
        ]);

    // Aspect ratio 21:9 is a strong cinematic signal (ultra-widescreen).
    let cinematic = uc_is(&uc, &["cinematic", "cinematic_broll", "broll", "b-roll"])
        || aspect_ratio == "21:9"
        || has_any(&text, &[
            "cinematic", "film", "movie", "cinema", "b-roll", "broll",
            "drone", "aerial", "landscape", "epic", "dramatic",
            "golden hour", "slow motion", "widescreen",
        ]);

    // 9:16 and 1:1 are the dominant social/short-form aspect ratios.
    let social_reel = uc_is(&uc, &["social_reel", "social reel", "reel"])
        || aspect_ratio == "9:16"
        || aspect_ratio == "1:1"
        || has_any(&text, &[
            "reel", "tiktok", "instagram", "social", "viral", "ugc",
            "shorts", "vertical format",
        ]);

    let talking_head =
        uc_is(&uc, &["avatar_talking_head", "talking head", "avatar"])
        || has_any(&text, &[
            "talking head", "presenter", "speaker", "interview",
            "founder", "ceo", "spokesperson", "talking to camera",
        ]);

    let character_animation = uc_is(&uc, &["animation", "gaming"])
        || has_any(&text, &[
            "character", "animation", "animated", "cartoon", "mascot",
            "walking through", "walking down", "running through",
        ]);

    // ── Motion ───────────────────────────────────────────────────────

    let motion_heavy = has_any(&text, &[
        "slow motion", "fast motion", "action", "explosion", "dynamic",
        "intense motion", "flowing", "dance", "chase", "spin",
        "movement", "walking", "running",
    ]);

    // Match compound phrases first to avoid false positives on "camera"
    // alone (e.g. "camera-ready makeup").
    let camera_motion = has_any(&text, &[
        "camera movement", "camera motion", "camera pan", "camera tilt",
        "drone shot", "aerial shot", "tracking shot", "dolly shot",
        "crane shot", "flyover", "orbit", "smooth motion", "steadicam",
        "steady cam",
    ]);

    // ── Content requirements ─────────────────────────────────────────

    // "text" is intentionally broad for MVP; edge cases like "texture"
    // are acceptable false positives at this stage.
    let text_or_logo_rendering = has_any(&text, &[
        "text", "logo", "title card", "caption", "overlay",
        "typography", "lettering", "branding", "brand name",
        "watermark", "subtitle",
    ]);

    let high_visual_fidelity = has_any(&text, &[
        "4k", "8k", "high quality", "premium", "photorealistic",
        "photoreal", "hyperrealistic", "ultra hd", "high fidelity",
        "professional quality", "sharp detail",
    ]);

    // ── Optimisation intent ──────────────────────────────────────────

    let fast_draft = has_any(&text, &[
        "draft", "rough cut", "prototype", "quick draft",
        "cheap draft", "fast draft", "low quality", "quick and dirty",
    ]);

    let budget_sensitive = has_any(&text, &[
        "cheap", "budget", "low cost", "affordable",
        "cost effective", "save money", "inexpensive", "economical",
    ]);

    // quality_sensitive: explicit keywords, long-form cinematic content
    // (≥ 15 s), or an explicit cinematic use-case.
    let quality_sensitive = uc_is(&uc, &["cinematic", "cinematic_broll"])
        || duration_seconds >= 15
        || has_any(&text, &[
            "high quality", "premium", "luxury", "best quality",
            "professional", "4k", "8k", "ultra hd", "high fidelity",
        ]);

    // latency_sensitive: explicit urgency keywords, or short social
    // content where time-to-result matters more than render quality.
    let latency_sensitive = (social_reel && duration_seconds <= 5)
        || has_any(&text, &[
            "quick", "fast turnaround", "urgent", "asap",
            "immediately", "rapid", "speedy",
        ]);

    // ── Consistency / motion quality ─────────────────────────────────

    // A reference_video input implies the user wants style/character
    // consistency with the supplied clip.
    let requires_consistency = input_type == "reference_video"
        || has_any(&text, &[
            "consistent", "consistency", "same character",
            "throughout", "walking through", "continuous",
            "cohesive", "series of", "multi-shot", "sequence",
        ]);

    let requires_realistic_motion = has_any(&text, &[
        "realistic", "realistic motion", "natural motion",
        "smooth motion", "lifelike", "accurate motion",
        "believable", "fluid motion", "natural movement",
        "physics-based", "true to life",
    ]);

    PromptFeatureFlags {
        product_ad,
        cinematic,
        social_reel,
        talking_head,
        character_animation,
        motion_heavy,
        camera_motion,
        text_or_logo_rendering,
        high_visual_fidelity,
        fast_draft,
        budget_sensitive,
        quality_sensitive,
        latency_sensitive,
        requires_consistency,
        requires_realistic_motion,
    }
}

/// Rolling performance statistics for a model/provider, sourced from
/// `model_performance_snapshots`.  All fields are `Option` so the struct
/// can be passed as `None` when no snapshot exists yet.
#[derive(Debug, Clone, Default)]
pub struct ModelPerformanceStats {
    pub avg_reward: Option<f64>,
    pub success_rate: Option<f64>,
    pub p50_latency_ms: Option<f64>,
    pub avg_cost_usd: Option<f64>,
    pub sample_count: Option<u32>,
}

/// Aggregated context fed to the bandit at decision time.
///
/// Built once per `/route` call from the raw request fields and the
/// pre-extracted `PromptFeatureFlags`.  Does not modify routing logic —
/// it is a read-only snapshot that bandit policies will consume later.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct AdaptiveStateFeatures {
    // ── Prompt shape ─────────────────────────────────────────────────
    pub prompt_length: usize,
    pub duration_seconds: i32,
    /// Coarse bucket: "vertical" | "square" | "ultrawide" | "widescreen" | "standard"
    pub aspect_ratio_category: String,
    /// Normalised category: "text" | "image" | "video" | "reference_video" | "other"
    pub input_type_category: String,
    pub use_case: Option<String>,

    // ── Feature flags ─────────────────────────────────────────────────
    pub prompt_flags: PromptFeatureFlags,

    // ── Derived sensitivity scalars ───────────────────────────────────
    /// True when `budget_limit_cents` is provided and below $5.00.
    pub budget_constrained: bool,
    pub quality_sensitive: bool,
    pub latency_sensitive: bool,
    pub cost_sensitive: bool,

    // ── Candidate pool ────────────────────────────────────────────────
    pub candidate_count: usize,

    // ── Rolling performance stats ─────────────────────────────────────
    pub avg_reward: Option<f64>,
    pub success_rate: Option<f64>,
    pub p50_latency_ms: Option<f64>,
    pub avg_cost_usd: Option<f64>,
    pub sample_count: Option<u32>,
}

/// Assemble an `AdaptiveStateFeatures` snapshot from request parameters and
/// optional rolling performance data.  Calls `extract_prompt_features`
/// internally so callers only need to pass raw request fields.
pub fn build_adaptive_state_features(
    prompt: &str,
    use_case: Option<&str>,
    duration_seconds: i32,
    aspect_ratio: &str,
    input_type: &str,
    budget_limit_cents: Option<i32>,
    candidate_count: usize,
    perf_stats: Option<&ModelPerformanceStats>,
) -> AdaptiveStateFeatures {
    let prompt_flags = extract_prompt_features(
        prompt, use_case, duration_seconds, aspect_ratio, input_type,
    );

    let budget_constrained = budget_limit_cents.map(|c| c < 500).unwrap_or(false);

    AdaptiveStateFeatures {
        prompt_length: prompt.len(),
        duration_seconds,
        aspect_ratio_category: categorise_aspect_ratio(aspect_ratio),
        input_type_category: categorise_input_type(input_type),
        use_case: use_case.map(|u| u.to_string()),
        quality_sensitive: prompt_flags.quality_sensitive,
        latency_sensitive: prompt_flags.latency_sensitive,
        cost_sensitive: prompt_flags.budget_sensitive,
        prompt_flags,
        budget_constrained,
        candidate_count,
        avg_reward:     perf_stats.and_then(|s| s.avg_reward),
        success_rate:   perf_stats.and_then(|s| s.success_rate),
        p50_latency_ms: perf_stats.and_then(|s| s.p50_latency_ms),
        avg_cost_usd:   perf_stats.and_then(|s| s.avg_cost_usd),
        sample_count:   perf_stats.and_then(|s| s.sample_count),
    }
}

// ── Private helpers ───────────────────────────────────────────────────────────

fn categorise_aspect_ratio(ar: &str) -> String {
    match ar {
        "9:16" | "2:3" | "3:4" => "vertical",
        "1:1"                  => "square",
        "21:9"                 => "ultrawide",
        "16:9"                 => "widescreen",
        _                      => "standard",
    }.to_string()
}

fn categorise_input_type(it: &str) -> String {
    match it {
        "text" | "image" | "video" | "reference_video" => it,
        _                                               => "other",
    }.to_string()
}

fn has_any(text: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| text.contains(kw))
}

fn uc_is(uc: &Option<String>, variants: &[&str]) -> bool {
    match uc {
        Some(u) => variants.iter().any(|v| u.contains(v)),
        None => false,
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn extract(prompt: &str) -> PromptFeatureFlags {
        extract_prompt_features(prompt, None, 10, "16:9", "text")
    }

    // ── Required test cases ───────────────────────────────────────────

    #[test]
    fn cinematic_drone_shot_of_mountains() {
        let f = extract("cinematic drone shot of mountains");
        assert!(f.cinematic, "should be cinematic");
        assert!(f.camera_motion, "drone shot implies camera motion");
        assert!(!f.product_ad);
        assert!(!f.social_reel);
        assert!(!f.talking_head);
        assert!(!f.character_animation);
        assert!(!f.text_or_logo_rendering);
        assert!(!f.fast_draft);
        assert!(!f.budget_sensitive);
        assert!(!f.requires_consistency);
    }

    #[test]
    fn ugc_social_reel_for_skincare_product() {
        let f = extract_prompt_features(
            "UGC social reel for skincare product",
            None, 8, "9:16", "text",
        );
        assert!(f.social_reel, "should be social reel");
        assert!(f.product_ad, "skincare product implies product ad");
        assert!(!f.cinematic);
        assert!(!f.talking_head);
        assert!(!f.character_animation);
        assert!(!f.fast_draft);
        assert!(!f.budget_sensitive);
        assert!(!f.requires_consistency);
    }

    #[test]
    fn consistent_character_walking_through_city() {
        let f = extract("consistent character walking through a city");
        assert!(f.character_animation, "character walking through implies animation");
        assert!(f.motion_heavy, "walking implies motion");
        assert!(f.requires_consistency, "explicit consistency keyword");
        assert!(!f.cinematic);
        assert!(!f.social_reel);
        assert!(!f.product_ad);
        assert!(!f.fast_draft);
        assert!(!f.budget_sensitive);
    }

    #[test]
    fn fast_cheap_draft_for_tiktok() {
        let f = extract_prompt_features(
            "fast cheap draft for TikTok",
            None, 5, "9:16", "text",
        );
        assert!(f.fast_draft, "explicit draft keyword");
        assert!(f.budget_sensitive, "cheap is a budget signal");
        assert!(f.social_reel, "tiktok is a social reel signal");
        assert!(f.latency_sensitive, "short social content is latency-sensitive");
        assert!(!f.cinematic);
        assert!(!f.product_ad);
        assert!(!f.character_animation);
        assert!(!f.high_visual_fidelity);
        assert!(!f.quality_sensitive);
    }

    #[test]
    fn product_ad_with_logo_and_text() {
        let f = extract("product ad with logo and text");
        assert!(f.product_ad, "product keyword");
        assert!(f.text_or_logo_rendering, "logo and text keywords");
        assert!(!f.cinematic);
        assert!(!f.social_reel);
        assert!(!f.character_animation);
        assert!(!f.fast_draft);
        assert!(!f.requires_consistency);
    }

    #[test]
    fn realistic_camera_movement_and_smooth_motion() {
        let f = extract("realistic camera movement and smooth motion");
        assert!(f.requires_realistic_motion, "realistic and smooth motion keywords");
        assert!(f.camera_motion, "camera movement keyword");
        assert!(f.motion_heavy, "movement keyword");
        assert!(!f.product_ad);
        assert!(!f.social_reel);
        assert!(!f.character_animation);
        assert!(!f.fast_draft);
        assert!(!f.budget_sensitive);
    }

    // ── Aspect ratio signal tests ─────────────────────────────────────

    #[test]
    fn vertical_aspect_ratio_implies_social_reel() {
        let f = extract_prompt_features("a short clip", None, 5, "9:16", "text");
        assert!(f.social_reel);
    }

    #[test]
    fn ultrawide_aspect_ratio_implies_cinematic() {
        let f = extract_prompt_features("a short clip", None, 5, "21:9", "text");
        assert!(f.cinematic);
    }

    #[test]
    fn square_aspect_ratio_implies_social_reel() {
        let f = extract_prompt_features("a short clip", None, 5, "1:1", "text");
        assert!(f.social_reel);
    }

    // ── Duration signal tests ─────────────────────────────────────────

    #[test]
    fn long_duration_implies_quality_sensitive() {
        let f = extract_prompt_features("a landscape video", None, 15, "16:9", "text");
        assert!(f.quality_sensitive);
    }

    #[test]
    fn short_social_implies_latency_sensitive() {
        let f = extract_prompt_features(
            "instagram reel", None, 5, "9:16", "text",
        );
        assert!(f.latency_sensitive);
    }

    // ── Input type tests ──────────────────────────────────────────────

    #[test]
    fn reference_video_implies_requires_consistency() {
        let f = extract_prompt_features("extend this clip", None, 10, "16:9", "reference_video");
        assert!(f.requires_consistency);
    }

    // ── Use-case override tests ───────────────────────────────────────

    #[test]
    fn explicit_use_case_product_ad() {
        let f = extract_prompt_features("a video", Some("product_ad"), 10, "16:9", "text");
        assert!(f.product_ad);
    }

    #[test]
    fn explicit_use_case_cinematic() {
        let f = extract_prompt_features("a video", Some("cinematic_broll"), 10, "16:9", "text");
        assert!(f.cinematic);
        assert!(f.quality_sensitive);
    }

    #[test]
    fn explicit_use_case_animation() {
        let f = extract_prompt_features("a video", Some("animation"), 10, "16:9", "text");
        assert!(f.character_animation);
    }

    // ── AdaptiveStateFeatures builder tests ──────────────────────────

    fn neutral_state() -> AdaptiveStateFeatures {
        build_adaptive_state_features("a video", None, 10, "16:9", "text", None, 3, None)
    }

    #[test]
    fn shape_no_stats() {
        let s = neutral_state();
        assert_eq!(s.prompt_length, 7);
        assert_eq!(s.duration_seconds, 10);
        assert_eq!(s.aspect_ratio_category, "widescreen");
        assert_eq!(s.input_type_category, "text");
        assert!(s.use_case.is_none());
        assert_eq!(s.candidate_count, 3);
        assert!(s.avg_reward.is_none());
        assert!(s.success_rate.is_none());
        assert!(s.p50_latency_ms.is_none());
        assert!(s.avg_cost_usd.is_none());
        assert!(s.sample_count.is_none());
        assert!(!s.budget_constrained);
    }

    #[test]
    fn shape_with_stats() {
        let stats = ModelPerformanceStats {
            avg_reward:     Some(0.85),
            success_rate:   Some(0.92),
            p50_latency_ms: Some(1200.0),
            avg_cost_usd:   Some(0.04),
            sample_count:   Some(50),
        };
        let s = build_adaptive_state_features(
            "a video", None, 10, "16:9", "text", None, 5, Some(&stats),
        );
        assert_eq!(s.avg_reward,     Some(0.85));
        assert_eq!(s.success_rate,   Some(0.92));
        assert_eq!(s.p50_latency_ms, Some(1200.0));
        assert_eq!(s.avg_cost_usd,   Some(0.04));
        assert_eq!(s.sample_count,   Some(50));
        assert_eq!(s.candidate_count, 5);
    }

    #[test]
    fn budget_constrained_flag() {
        let s = build_adaptive_state_features(
            "a video", None, 10, "16:9", "text", Some(300), 2, None,
        );
        assert!(s.budget_constrained);
    }

    #[test]
    fn budget_unconstrained_flag() {
        let s = build_adaptive_state_features(
            "a video", None, 10, "16:9", "text", Some(1000), 2, None,
        );
        assert!(!s.budget_constrained);
    }

    #[test]
    fn budget_none_is_unconstrained() {
        let s = neutral_state();
        assert!(!s.budget_constrained);
    }

    #[test]
    fn aspect_ratio_categories() {
        let ar = |r: &str| build_adaptive_state_features(
            "a video", None, 5, r, "text", None, 1, None,
        ).aspect_ratio_category;

        assert_eq!(ar("9:16"), "vertical");
        assert_eq!(ar("2:3"),  "vertical");
        assert_eq!(ar("3:4"),  "vertical");
        assert_eq!(ar("1:1"),  "square");
        assert_eq!(ar("21:9"), "ultrawide");
        assert_eq!(ar("16:9"), "widescreen");
        assert_eq!(ar("4:3"),  "standard");
    }

    #[test]
    fn input_type_categories() {
        let it = |t: &str| build_adaptive_state_features(
            "a video", None, 5, "16:9", t, None, 1, None,
        ).input_type_category;

        assert_eq!(it("text"),            "text");
        assert_eq!(it("image"),           "image");
        assert_eq!(it("video"),           "video");
        assert_eq!(it("reference_video"), "reference_video");
        assert_eq!(it("something_else"),  "other");
    }

    #[test]
    fn prompt_flags_propagated() {
        let s = build_adaptive_state_features(
            "cinematic film of mountains", None, 20, "21:9", "text", None, 4, None,
        );
        assert!(s.prompt_flags.cinematic);
        assert!(s.quality_sensitive, "duration>=15 or cinematic => quality_sensitive");
        assert!(s.prompt_flags.quality_sensitive);
    }

    #[test]
    fn cost_sensitive_propagated() {
        let s = build_adaptive_state_features(
            "cheap budget video", None, 5, "16:9", "text", None, 2, None,
        );
        assert!(s.prompt_flags.budget_sensitive);
        assert!(s.cost_sensitive);
    }

    // ── Independence tests ────────────────────────────────────────────

    #[test]
    fn neutral_prompt_produces_no_flags() {
        let f = extract_prompt_features("a video", None, 10, "16:9", "text");
        assert!(!f.product_ad);
        assert!(!f.cinematic);
        assert!(!f.social_reel);
        assert!(!f.talking_head);
        assert!(!f.character_animation);
        assert!(!f.motion_heavy);
        assert!(!f.camera_motion);
        assert!(!f.text_or_logo_rendering);
        assert!(!f.high_visual_fidelity);
        assert!(!f.fast_draft);
        assert!(!f.budget_sensitive);
        assert!(!f.quality_sensitive);
        assert!(!f.latency_sensitive);
        assert!(!f.requires_consistency);
        assert!(!f.requires_realistic_motion);
    }
}
