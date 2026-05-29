//! [`EvalCase`] is a held-out evaluation case: a prompt with an `intended_winner`
//! model so we can compute top-1 accuracy and top-K hit rate on `glacier recommend`.
//!
//! Unlike the routing / recommendation contracts, there is no live SQLite table
//! backing eval cases yet — this is a fresh JSONL-first contract owned by the
//! schema layer.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::{iso_now, require_non_empty, EvalId, ModelId, Validate, CURRENT_SCHEMA_VERSION};

/// Allowed difficulty stratification values.
pub const ALLOWED_DIFFICULTIES: &[&str] = &["easy", "medium", "hard"];

/// Allowed `source` values: how the case entered the eval set.
pub const ALLOWED_SOURCES: &[&str] = &["human_curated", "synthetic", "regression_suite"];

/// One held-out evaluation case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalCase {
    pub schema_version: String,
    pub eval_id: EvalId,
    pub prompt: String,
    pub use_case: String,
    pub features: Option<HashMap<String, serde_json::Value>>,
    pub intended_winner: ModelId,
    pub acceptable_alternatives: Vec<ModelId>,
    pub difficulty: Option<String>,
    pub source: String,
    pub created_at: String,
}

impl Default for EvalCase {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            eval_id: EvalId::new("01J000000000000000000EVAL01"),
            prompt: "A dramatic glacier calving into the sea at sunrise".to_string(),
            use_case: "cinematic".to_string(),
            features: None,
            intended_winner: ModelId::new("veo-3"),
            acceptable_alternatives: vec![ModelId::new("sora-1")],
            difficulty: Some("medium".to_string()),
            source: "human_curated".to_string(),
            created_at: iso_now(),
        }
    }
}

impl Validate for EvalCase {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("eval_id", &self.eval_id.0, &mut errors);
        require_non_empty("prompt", &self.prompt, &mut errors);
        require_non_empty("use_case", &self.use_case, &mut errors);
        require_non_empty("intended_winner", &self.intended_winner.0, &mut errors);
        require_non_empty("source", &self.source, &mut errors);

        if let Some(d) = &self.difficulty {
            if !ALLOWED_DIFFICULTIES.iter().any(|a| a == d) {
                errors.push(format!(
                    "difficulty: must be one of {:?}, got {d:?}",
                    ALLOWED_DIFFICULTIES
                ));
            }
        }

        if !self.source.trim().is_empty() && !ALLOWED_SOURCES.iter().any(|a| a == &self.source) {
            errors.push(format!(
                "source: must be one of {:?}, got {:?}",
                ALLOWED_SOURCES, self.source
            ));
        }

        if self
            .acceptable_alternatives
            .iter()
            .any(|m| m == &self.intended_winner)
        {
            errors.push("acceptable_alternatives: must not contain intended_winner".to_string());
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
        let c = EvalCase::default();
        assert!(c.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_prompt_violation() {
        let mut c = EvalCase::default();
        c.prompt = "".to_string();
        let errs = c.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("prompt:")));
    }

    #[test]
    fn validate_use_case_violation() {
        let mut c = EvalCase::default();
        c.use_case = "   ".to_string();
        let errs = c.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("use_case:")));
    }

    #[test]
    fn validate_intended_winner_violation() {
        let mut c = EvalCase::default();
        c.intended_winner = ModelId::new("");
        let errs = c.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("intended_winner:")));
    }

    #[test]
    fn validate_difficulty_violation() {
        let mut c = EvalCase::default();
        c.difficulty = Some("trivial".to_string());
        let errs = c.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("difficulty:")));
    }

    #[test]
    fn validate_source_violation() {
        let mut c = EvalCase::default();
        c.source = "vendor_submitted".to_string();
        let errs = c.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("source:")));
    }

    #[test]
    fn validate_intended_winner_in_alternatives_violation() {
        let mut c = EvalCase::default();
        c.acceptable_alternatives = vec![c.intended_winner.clone()];
        let errs = c.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("acceptable_alternatives:")));
    }

    #[test]
    fn json_round_trip() {
        let c = EvalCase::default();
        let wire = serde_json::to_string(&c).expect("serialize");
        let back: EvalCase = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(c, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let c = EvalCase::default();
        let wire = serde_json::to_string(&c).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"eval_id\"",
            "\"prompt\"",
            "\"use_case\"",
            "\"features\"",
            "\"intended_winner\"",
            "\"acceptable_alternatives\"",
            "\"difficulty\"",
            "\"source\"",
            "\"created_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
