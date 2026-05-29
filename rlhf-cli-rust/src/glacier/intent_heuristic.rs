//! Rust port of `workers/python/aggregate_routing_stats.py::classify_intent`.
//!
//! Returns one of `{showcase, explain, ambient, action, demo, narrative,
//! branding, music}`. First-match-wins on a fixed rules table, case-insensitive
//! substring matching, no regex. Same ordering as the Python rules — the two
//! implementations are tested against identical fixtures.
//!
//! Used by the v2 `glacier recommend` path to classify the incoming prompt
//! (we feed the prompt text directly as the intent text — no operator
//! paraphrase is required at the user-facing CLI).

/// Per-use_case fallback when `intent_text` is empty or matches no rule
/// keyword. Returned only on empty intent; non-empty unmatched text falls to
/// `showcase`.
pub(crate) fn use_case_default_intent(use_case: &str) -> &'static str {
    match use_case {
        "product_ad" => "showcase",
        "cinematic_scene" => "ambient",
        "educational_explainer" => "explain",
        "social_media_ad" => "showcase",
        "stock_footage" => "ambient",
        "real_estate_video" => "showcase",
        "app_demo" => "demo",
        "music_video" => "music",
        "creator_short" => "narrative",
        "brand_campaign" => "branding",
        _ => "showcase",
    }
}

/// Classify the intent text. Returns one of the 8 fixed labels. Pure function.
pub fn classify_intent(intent_text: &str, use_case: &str) -> String {
    let text = intent_text.to_lowercase();
    if text.trim().is_empty() {
        return use_case_default_intent(use_case).to_string();
    }
    // Order MUST match the Python rules.
    let rules: &[(&str, &[&str])] = &[
        ("branding", &["brand", "logo", "campaign", "identity"]),
        (
            "explain",
            &[
                "explain",
                "tutorial",
                "teach",
                "walkthrough",
                "educational",
                "diagram",
            ],
        ),
        (
            "demo",
            &["demo", "feature", "interface", "app", "showcase feature"],
        ),
        (
            "ambient",
            &[
                "landscape",
                "drone",
                "scenery",
                "atmosphere",
                "fog",
                "mountain",
                "skyline",
                "ambient",
            ],
        ),
        (
            "action",
            &["sports", "dance", "chase", "action", "stunt", "race"],
        ),
        ("music", &["music", "song", "beat", "rhythm", "concert"]),
        (
            "narrative",
            &[
                "story",
                "character",
                "dialogue",
                "scene",
                "narrative",
                "plot",
            ],
        ),
    ];
    for (label, keywords) in rules {
        for kw in *keywords {
            if text.contains(kw) {
                return label.to_string();
            }
        }
    }
    "showcase".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branding_from_brand_or_logo() {
        assert_eq!(
            classify_intent("Brand campaign for sneaker launch", "any"),
            "branding"
        );
        assert_eq!(classify_intent("Logo reveal", "any"), "branding");
    }

    #[test]
    fn explain_from_tutorial_or_walkthrough() {
        assert_eq!(classify_intent("Explain photosynthesis", "any"), "explain");
        assert_eq!(
            classify_intent("Tutorial on knife skills", "any"),
            "explain"
        );
        assert_eq!(
            classify_intent("walkthrough of the codebase", "any"),
            "explain"
        );
    }

    #[test]
    fn demo_from_feature_or_interface() {
        assert_eq!(
            classify_intent("Demo of the new payments interface", "any"),
            "demo"
        );
        assert_eq!(classify_intent("App walkthrough", "any"), "explain");
    }

    #[test]
    fn ambient_from_drone_or_landscape() {
        assert_eq!(
            classify_intent("Drone footage over mountain landscape", "any"),
            "ambient"
        );
        assert_eq!(classify_intent("Foggy skyline", "any"), "ambient");
    }

    #[test]
    fn action_from_chase_or_dance() {
        assert_eq!(
            classify_intent("Car chase down the highway", "any"),
            "action"
        );
        assert_eq!(classify_intent("Dance routine", "any"), "action");
    }

    #[test]
    fn music_from_beat_or_concert() {
        assert_eq!(
            classify_intent("Music video with strong beat", "any"),
            "music"
        );
        assert_eq!(classify_intent("Concert opener", "any"), "music");
    }

    #[test]
    fn narrative_from_character_or_plot() {
        assert_eq!(
            classify_intent("Two characters in dialogue", "any"),
            "narrative"
        );
        assert_eq!(classify_intent("Plot of a heist", "any"), "narrative");
    }

    #[test]
    fn showcase_default_for_no_keywords() {
        assert_eq!(
            classify_intent("Brilliant shot of a watch face", "any"),
            "showcase"
        );
    }

    #[test]
    fn empty_falls_back_per_use_case() {
        assert_eq!(classify_intent("", "product_ad"), "showcase");
        assert_eq!(classify_intent("   ", "cinematic_scene"), "ambient");
        assert_eq!(classify_intent("", "educational_explainer"), "explain");
        assert_eq!(classify_intent("", "music_video"), "music");
        assert_eq!(classify_intent("", "brand_campaign"), "branding");
        assert_eq!(classify_intent("", "app_demo"), "demo");
        assert_eq!(classify_intent("", "unknown_use_case"), "showcase");
    }

    #[test]
    fn case_insensitive() {
        assert_eq!(classify_intent("DRONE FOOTAGE", "any"), "ambient");
    }
}
