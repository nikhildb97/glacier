//! Deterministic use-case inference for video-generation prompts.
//!
//! Ported (subset) from `apps/router-rust/src/features.rs::extract_prompt_features`.
//! Reduces the multi-flag feature struct down to a single first-match-wins
//! categorical label suitable for stamping onto `prompts.use_case` rows.
//!
//! Priority order (first match wins):
//!   1. `product_ad`
//!   2. `cinematic`
//!   3. `social_reel`
//!   4. `talking_head`
//!   5. `character_animation`
//!   6. `general` (fallback)
//!
//! Matching is case-insensitive substring on the prompt text. No regex.

/// Infer a single use-case label for a prompt using deterministic keyword rules.
///
/// Returns one of: `"product_ad"`, `"cinematic"`, `"social_reel"`,
/// `"talking_head"`, `"character_animation"`, `"general"`.
pub fn infer_use_case(prompt: &str) -> String {
    let text = prompt.to_lowercase();

    // Order matters: first match wins. Keep aligned with `features.rs` keyword sets.
    if has_any(
        &text,
        &[
            "product",
            "commercial",
            "advertisement",
            "brand",
            "perfume",
            "skincare",
            "sneaker",
            "shoe",
            "bottle",
            "launch",
            "promo",
            "campaign",
        ],
    ) {
        return "product_ad".to_string();
    }

    if has_any(
        &text,
        &[
            "cinematic",
            "film",
            "movie",
            "cinema",
            "b-roll",
            "broll",
            "drone",
            "aerial",
            "landscape",
            "epic",
            "dramatic",
            "golden hour",
            "slow motion",
            "widescreen",
        ],
    ) {
        return "cinematic".to_string();
    }

    if has_any(
        &text,
        &[
            "reel",
            "tiktok",
            "instagram",
            "social",
            "viral",
            "ugc",
            "shorts",
            "vertical format",
        ],
    ) {
        return "social_reel".to_string();
    }

    if has_any(
        &text,
        &[
            "talking head",
            "presenter",
            "speaker",
            "interview",
            "founder",
            "ceo",
            "spokesperson",
            "talking to camera",
        ],
    ) {
        return "talking_head".to_string();
    }

    if has_any(
        &text,
        &[
            "character",
            "animation",
            "animated",
            "cartoon",
            "mascot",
            "walking through",
            "walking down",
            "running through",
        ],
    ) {
        return "character_animation".to_string();
    }

    "general".to_string()
}

fn has_any(text: &str, keywords: &[&str]) -> bool {
    keywords.iter().any(|kw| text.contains(kw))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_ad_detected_from_sneaker() {
        assert_eq!(
            infer_use_case("A 9:16 product ad for sneakers under 15 seconds"),
            "product_ad"
        );
    }

    #[test]
    fn product_ad_detected_from_brand_campaign() {
        assert_eq!(
            infer_use_case("Launch promo campaign for a perfume brand"),
            "product_ad"
        );
    }

    #[test]
    fn cinematic_detected_from_drone_landscape() {
        assert_eq!(
            infer_use_case("Cinematic drone shot over mountain landscape at golden hour"),
            "cinematic"
        );
    }

    #[test]
    fn cinematic_detected_from_film_keyword() {
        assert_eq!(
            infer_use_case("Dramatic film noir alley in slow motion"),
            "cinematic"
        );
    }

    #[test]
    fn social_reel_detected_from_tiktok() {
        assert_eq!(
            infer_use_case("Quick TikTok dance reel, vertical format"),
            "social_reel"
        );
    }

    #[test]
    fn social_reel_detected_from_ugc() {
        assert_eq!(
            infer_use_case("UGC-style instagram reel of a coffee shop"),
            // 'instagram' matches first within social_reel; also contains 'shop'.
            "social_reel"
        );
    }

    #[test]
    fn priority_product_keyword_beats_talking_head() {
        assert_eq!(
            infer_use_case("Founder talking to camera about the product roadmap"),
            // 'product' wins via priority order — verifies the priority chain.
            "product_ad"
        );
    }

    #[test]
    fn talking_head_detected_from_ceo_interview() {
        assert_eq!(
            infer_use_case("CEO interview clip in the studio"),
            "talking_head"
        );
    }

    #[test]
    fn talking_head_spokesperson() {
        assert_eq!(
            infer_use_case("Spokesperson explaining quarterly results"),
            "talking_head"
        );
    }

    #[test]
    fn character_animation_detected_from_cartoon() {
        assert_eq!(
            infer_use_case("Animated cartoon mascot waving hello"),
            "character_animation"
        );
    }

    #[test]
    fn character_animation_walking_through() {
        assert_eq!(
            infer_use_case("A character walking through a neon city"),
            "character_animation"
        );
    }

    #[test]
    fn general_fallback_when_no_keywords_match() {
        assert_eq!(
            infer_use_case("Just a quiet scene with nothing in particular"),
            "general"
        );
    }

    #[test]
    fn case_insensitive_matching() {
        assert_eq!(infer_use_case("CINEMATIC DRONE FOOTAGE"), "cinematic");
    }

    #[test]
    fn priority_product_ad_beats_cinematic() {
        // Contains both 'product' and 'cinematic'; product_ad wins by priority.
        assert_eq!(
            infer_use_case("A cinematic product shot of a sneaker"),
            "product_ad"
        );
    }
}
