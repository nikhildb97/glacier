//! [`RecommendationResult`] is the output contract of `glacier recommend`.
//!
//! It mirrors the live `recommendations` SQLite table and adds explicit
//! decomposition of the bandit math (effective beta / epsilon, candidate
//! count, free-form notes) so explanations are auditable from the JSONL alone.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, ModelId, RecommendationId, Validate,
    CURRENT_SCHEMA_VERSION,
};

/// One recommendation decision: chosen model, optional fallback, and the
/// numeric/textual rationale.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecommendationResult {
    pub schema_version: String,
    pub recommendation_id: RecommendationId,
    pub prompt: String,
    pub use_case: String,
    pub chosen_model_id: ModelId,
    pub fallback_model_id: Option<ModelId>,
    pub confidence: f64,
    pub explanation: String,
    pub policy: String,
    pub effective_beta: Option<f64>,
    pub effective_epsilon: Option<f64>,
    pub candidates_considered: u32,
    pub notes: Vec<String>,
    pub created_at: String,
}

impl Default for RecommendationResult {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            recommendation_id: RecommendationId::new("01J000000000000000000RECCMD"),
            prompt: "A cinematic glacier drone shot at golden hour".to_string(),
            use_case: "cinematic".to_string(),
            chosen_model_id: ModelId::new("veo-3"),
            fallback_model_id: Some(ModelId::new("sora-1")),
            confidence: 0.78,
            explanation: "veo-3 leads on quality (8.6) and reliability (0.93) with low drift"
                .to_string(),
            policy: "ucb1+drift".to_string(),
            effective_beta: Some(0.25),
            effective_epsilon: None,
            candidates_considered: 4,
            notes: vec![],
            created_at: iso_now(),
        }
    }
}

impl Validate for RecommendationResult {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("recommendation_id", &self.recommendation_id.0, &mut errors);
        require_non_empty("prompt", &self.prompt, &mut errors);
        require_non_empty("use_case", &self.use_case, &mut errors);
        require_non_empty("chosen_model_id", &self.chosen_model_id.0, &mut errors);
        require_non_empty("explanation", &self.explanation, &mut errors);
        require_non_empty("policy", &self.policy, &mut errors);

        require_in_range("confidence", self.confidence, 0.0, 1.0, &mut errors);

        if let Some(b) = self.effective_beta {
            if b.is_nan() || b < 0.0 {
                errors.push(format!("effective_beta: must be >= 0, got {b}"));
            }
        }
        if let Some(e) = self.effective_epsilon {
            require_in_range("effective_epsilon", e, 0.0, 1.0, &mut errors);
        }

        if self.candidates_considered < 1 {
            errors.push(format!(
                "candidates_considered: must be >= 1, got {}",
                self.candidates_considered
            ));
        }

        if let Some(fb) = &self.fallback_model_id {
            if fb == &self.chosen_model_id {
                errors.push("fallback_model_id: must differ from chosen_model_id".to_string());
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
        let r = RecommendationResult::default();
        assert!(r.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_prompt_violation() {
        let mut r = RecommendationResult::default();
        r.prompt = "   ".to_string();
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("prompt:")));
    }

    #[test]
    fn validate_use_case_violation() {
        let mut r = RecommendationResult::default();
        r.use_case = "".to_string();
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("use_case:")));
    }

    #[test]
    fn validate_policy_violation() {
        let mut r = RecommendationResult::default();
        r.policy = "".to_string();
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("policy:")));
    }

    #[test]
    fn validate_confidence_violation() {
        let mut r = RecommendationResult::default();
        r.confidence = 1.5;
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("confidence:")));
    }

    #[test]
    fn validate_effective_beta_violation() {
        let mut r = RecommendationResult::default();
        r.effective_beta = Some(-0.1);
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("effective_beta:")));
    }

    #[test]
    fn validate_effective_epsilon_violation() {
        let mut r = RecommendationResult::default();
        r.effective_epsilon = Some(1.1);
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("effective_epsilon:")));
    }

    #[test]
    fn validate_candidates_considered_violation() {
        let mut r = RecommendationResult::default();
        r.candidates_considered = 0;
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("candidates_considered:")));
    }

    #[test]
    fn validate_self_fallback_violation() {
        let mut r = RecommendationResult::default();
        r.fallback_model_id = Some(r.chosen_model_id.clone());
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("fallback_model_id:")));
    }

    #[test]
    fn json_round_trip() {
        let r = RecommendationResult::default();
        let wire = serde_json::to_string(&r).expect("serialize");
        let back: RecommendationResult = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(r, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let r = RecommendationResult::default();
        let wire = serde_json::to_string(&r).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"recommendation_id\"",
            "\"prompt\"",
            "\"use_case\"",
            "\"chosen_model_id\"",
            "\"fallback_model_id\"",
            "\"confidence\"",
            "\"explanation\"",
            "\"policy\"",
            "\"effective_beta\"",
            "\"effective_epsilon\"",
            "\"candidates_considered\"",
            "\"notes\"",
            "\"created_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
