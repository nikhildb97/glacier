//! [`VideoPrompt`] is the canonical contract for a raw video-generation prompt
//! entering the Glacier RLHF pipeline.
//!
//! It mirrors the live `prompts` SQLite table (`id`, `prompt`, `use_case`,
//! `features`, `source`, `imported_at`) and additionally captures the richer
//! video-routing fields the existing handler does not yet store: aspect ratio,
//! duration, input modality, and budget tier. The `prompt_id` is the SHA-256
//! hex of the trimmed prompt text — deterministic, so re-importing the same
//! prompt resolves to the same id regardless of source.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    iso_now, require_in_range, require_non_empty, PromptId, Validate, CURRENT_SCHEMA_VERSION,
};

/// Allowed aspect ratios for incoming prompts. Free-form ratios should be
/// normalized to one of these before insertion; the validator rejects others.
pub const ALLOWED_ASPECT_RATIOS: &[&str] = &["9:16", "16:9", "1:1", "21:9", "4:5", "4:3"];

/// Allowed input modalities. `text_to_video` is the default; `image_to_video`
/// and `video_to_video` flag prompts that need extra payload columns later.
pub const ALLOWED_INPUT_TYPES: &[&str] = &["text_to_video", "image_to_video", "video_to_video"];

/// Allowed budget tiers. Maps loosely to provider price bands.
pub const ALLOWED_BUDGET_TIERS: &[&str] = &["cheap", "standard", "premium"];

/// Raw prompt record. JSONL on disk, one record per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoPrompt {
    pub schema_version: String,
    pub prompt_id: PromptId,
    pub prompt: String,
    pub use_case: Option<String>,
    pub aspect_ratio: Option<String>,
    pub duration_seconds: Option<u32>,
    pub input_type: Option<String>,
    pub budget_tier: Option<String>,
    pub source: Option<String>,
    pub imported_at: String,
}

impl VideoPrompt {
    /// Compute the deterministic `prompt_id` for a given prompt text by hashing
    /// the trimmed UTF-8 bytes with SHA-256 and hex-encoding the result.
    pub fn derive_id(prompt: &str) -> PromptId {
        let mut hasher = Sha256::new();
        hasher.update(prompt.trim().as_bytes());
        let digest = hasher.finalize();
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        PromptId::new(hex)
    }
}

impl Default for VideoPrompt {
    fn default() -> Self {
        let prompt = "A teal Glacier mascot waving on a snowy mountain".to_string();
        let prompt_id = Self::derive_id(&prompt);
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            prompt_id,
            prompt,
            use_case: Some("general".to_string()),
            aspect_ratio: Some("9:16".to_string()),
            duration_seconds: Some(8),
            input_type: Some("text_to_video".to_string()),
            budget_tier: Some("standard".to_string()),
            source: Some("cli".to_string()),
            imported_at: iso_now(),
        }
    }
}

impl Validate for VideoPrompt {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("prompt", &self.prompt, &mut errors);

        if self.prompt_id.0.len() != 64 || !self.prompt_id.0.chars().all(|c| c.is_ascii_hexdigit())
        {
            errors.push(format!(
                "prompt_id: must be 64 hex chars (sha256), got {}",
                self.prompt_id.0.len()
            ));
        }

        if let Some(d) = self.duration_seconds {
            require_in_range("duration_seconds", d as f64, 1.0, 600.0, &mut errors);
        }

        if let Some(ar) = &self.aspect_ratio {
            if !ALLOWED_ASPECT_RATIOS.iter().any(|a| a == ar) {
                errors.push(format!(
                    "aspect_ratio: must be one of {:?}, got {ar:?}",
                    ALLOWED_ASPECT_RATIOS
                ));
            }
        }

        if let Some(it) = &self.input_type {
            if !ALLOWED_INPUT_TYPES.iter().any(|a| a == it) {
                errors.push(format!(
                    "input_type: must be one of {:?}, got {it:?}",
                    ALLOWED_INPUT_TYPES
                ));
            }
        }

        if let Some(bt) = &self.budget_tier {
            if !ALLOWED_BUDGET_TIERS.iter().any(|a| a == bt) {
                errors.push(format!(
                    "budget_tier: must be one of {:?}, got {bt:?}",
                    ALLOWED_BUDGET_TIERS
                ));
            }
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_default_is_ok() {
        let p = VideoPrompt::default();
        assert!(p.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_prompt_violation() {
        let mut p = VideoPrompt::default();
        p.prompt = "   ".to_string();
        let errs = p.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("prompt:")));
    }

    #[test]
    fn validate_prompt_id_violation() {
        let mut p = VideoPrompt::default();
        p.prompt_id = PromptId::new("not-hex");
        let errs = p.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("prompt_id:")));
    }

    #[test]
    fn validate_duration_violation() {
        let mut p = VideoPrompt::default();
        p.duration_seconds = Some(0);
        let errs = p.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("duration_seconds:")));

        let mut p2 = VideoPrompt::default();
        p2.duration_seconds = Some(601);
        let errs2 = p2.validate().expect_err("expected violation");
        assert!(errs2.iter().any(|e| e.starts_with("duration_seconds:")));
    }

    #[test]
    fn validate_aspect_ratio_violation() {
        let mut p = VideoPrompt::default();
        p.aspect_ratio = Some("3:2".to_string());
        let errs = p.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("aspect_ratio:")));
    }

    #[test]
    fn validate_input_type_violation() {
        let mut p = VideoPrompt::default();
        p.input_type = Some("audio_to_video".to_string());
        let errs = p.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("input_type:")));
    }

    #[test]
    fn validate_budget_tier_violation() {
        let mut p = VideoPrompt::default();
        p.budget_tier = Some("luxury".to_string());
        let errs = p.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("budget_tier:")));
    }

    #[test]
    fn json_round_trip() {
        let p = VideoPrompt::default();
        let wire = serde_json::to_string(&p).expect("serialize");
        let back: VideoPrompt = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(p, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let p = VideoPrompt::default();
        let wire = serde_json::to_string(&p).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"prompt_id\"",
            "\"prompt\"",
            "\"use_case\"",
            "\"aspect_ratio\"",
            "\"duration_seconds\"",
            "\"input_type\"",
            "\"budget_tier\"",
            "\"source\"",
            "\"imported_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }

    #[test]
    fn derive_id_is_deterministic_and_hex_64() {
        let id_a = VideoPrompt::derive_id("a cinematic sunset over the alps");
        let id_b = VideoPrompt::derive_id("  a cinematic sunset over the alps  ");
        assert_eq!(id_a, id_b, "trim should normalize");
        assert_eq!(id_a.0.len(), 64);
        assert!(id_a.0.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
