//! Deterministic use-case inference for video-generation prompts.
//!
//! Ported (subset) from `apps/router-rust/src/features.rs::extract_prompt_features`.
//! Reduces the multi-flag feature struct down to a single first-match-wins
//! categorical label suitable for stamping onto `prompts.use_case` rows.
//!
//! Priority order (first match wins):
//!   1. `product_ad`        (v1)
//!   2. `cinematic`         (v1)
//!   3. `social_reel`       (v1)
//!   4. `talking_head`      (v1)
//!   5. `character_animation` (v1)
//!   6. v2 additive buckets (cinematic_scene, social_media_ad,
//!      educational_explainer, stock_footage, real_estate_video,
//!      app_demo, music_video, creator_short, brand_campaign)
//!   7. `general` (fallback)
//!
//! v2 buckets sit BELOW the v1 rules in priority order — the contract is
//! strictly additive: a prompt that used to return `cinematic` still returns
//! `cinematic`. New buckets fire only on prompts that the v1 rules wouldn't
//! have matched, OR on keywords that the v1 rules don't claim.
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

    // ── v2 additive 10-use-case taxonomy ─────────────────────────────────
    // These fire only when no v1 rule above matched. Keywords here are kept
    // distinct from v1 keyword sets to preserve back-compat semantics.

    if has_any(
        &text,
        &["cinematic", "cinema", "anamorphic", "drone", "aerial"],
    ) {
        // v1 already covers most of these; if we got here it means v1 said no
        // (e.g. someone passes only "anamorphic" in a prompt that doesn't hit
        // the older cinematic keyword list). Map to the new bucket.
        return "cinematic_scene".to_string();
    }

    if has_any(
        &text,
        &["tiktok", "reel", "social ad", "story", "ad on instagram"],
    ) {
        return "social_media_ad".to_string();
    }

    if has_any(
        &text,
        &["explain", "tutorial", "teach", "walkthrough", "educational"],
    ) {
        return "educational_explainer".to_string();
    }

    if has_any(&text, &["stock", "b-roll", "broll", "background loop"]) {
        return "stock_footage".to_string();
    }

    if has_any(
        &text,
        &["real estate", "house", "home tour", "property", "listing"],
    ) {
        return "real_estate_video".to_string();
    }

    // 'app' / 'interface' / 'feature demo' are the disambiguated triggers —
    // bare 'ui' matched too broadly (e.g. "quiet" → 'ui') so we drop it.
    if has_any(&text, &["app", "interface", "feature demo"]) {
        return "app_demo".to_string();
    }

    if has_any(&text, &["music", "song", "beat", "concert"]) {
        return "music_video".to_string();
    }

    if has_any(
        &text,
        &["creator", "vlog", "day in the life", "behind the scenes"],
    ) {
        return "creator_short".to_string();
    }

    if has_any(&text, &["brand", "campaign", "launch", "identity"]) {
        return "brand_campaign".to_string();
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

    // ── v2 additive bucket tests (back-compat preserved for v1 rules) ────

    #[test]
    fn v2_educational_explainer_from_walkthrough() {
        // No v1 rule covers 'walkthrough' — v2 picks it up.
        assert_eq!(
            infer_use_case("Walkthrough demo of our new banking app's transfer feature"),
            "educational_explainer"
        );
    }

    #[test]
    fn v2_real_estate_video_from_house_tour() {
        assert_eq!(
            infer_use_case("Cozy home tour of a midcentury property listing"),
            "real_estate_video"
        );
    }

    #[test]
    fn v2_app_demo_from_app_keyword() {
        // 'app' is unique to v2; v1 has no app rule.
        assert_eq!(
            infer_use_case("Slick rotating UI of our analytics app dashboard"),
            "app_demo"
        );
    }

    #[test]
    fn v2_stock_footage_from_background_loop() {
        // 'b-roll' / 'broll' are already claimed by v1's `cinematic` rule —
        // back-compat preserves the v1 mapping. v2 picks up the strictly new
        // keywords ('stock', 'background loop') instead.
        assert_eq!(
            infer_use_case("Background loop of a busy coffee shop"),
            "stock_footage"
        );
        // and 'b-roll' still maps to v1 cinematic.
        assert_eq!(
            infer_use_case("Looping b-roll of a busy coffee shop"),
            "cinematic"
        );
    }

    #[test]
    fn v2_creator_short_from_vlog() {
        assert_eq!(
            infer_use_case("vlog-style behind the scenes from the studio"),
            "creator_short"
        );
    }

    #[test]
    fn v1_social_reel_still_wins_over_v2_music_video() {
        // 'reel' triggers v1 first, even with 'music' in the text.
        assert_eq!(
            infer_use_case("Hype reel music video for an indie rock single"),
            "social_reel"
        );
    }

    #[test]
    fn v2_music_video_when_no_reel_keyword() {
        assert_eq!(
            infer_use_case("Slow song performance with concert lighting"),
            "music_video"
        );
    }
}
