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

/// Allowed `cost_constraints.tier` values for Phase 2 cost-aware eval cases.
pub const ALLOWED_COST_TIERS: &[&str] = &["cheapest", "balanced", "premium"];

/// Allowed `quality_constraints.min_quality_tier` values.
pub const ALLOWED_QUALITY_TIERS: &[&str] = &["low", "medium", "high", "premium"];

/// Cost-side constraints a routing decision must satisfy for the eval case
/// to be considered "passed". Added in Phase 2; all fields are optional and
/// the struct itself is `Option<…>` on [`EvalCase`] for backward compat with
/// pre-Phase-2 example JSONL files.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CostConstraints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
}

/// Quality-side constraints a routing decision must satisfy. Same Phase 2
/// additive convention as [`CostConstraints`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct QualityConstraints {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_quality_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_reward: Option<f64>,
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_routing_behavior: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_constraints: Option<CostConstraints>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_constraints: Option<QualityConstraints>,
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
            expected_routing_behavior: None,
            cost_constraints: None,
            quality_constraints: None,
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

        if let Some(cc) = &self.cost_constraints {
            if let Some(max_cost) = cc.max_cost {
                if max_cost.is_nan() || max_cost < 0.0 {
                    errors.push(format!(
                        "cost_constraints.max_cost: must be >= 0, got {max_cost}"
                    ));
                }
            }
            if let Some(tier) = &cc.tier {
                if !ALLOWED_COST_TIERS.iter().any(|a| a == tier) {
                    errors.push(format!(
                        "cost_constraints.tier: must be one of {:?}, got {tier:?}",
                        ALLOWED_COST_TIERS
                    ));
                }
            }
        }

        if let Some(qc) = &self.quality_constraints {
            if let Some(tier) = &qc.min_quality_tier {
                if !ALLOWED_QUALITY_TIERS.iter().any(|a| a == tier) {
                    errors.push(format!(
                        "quality_constraints.min_quality_tier: must be one of {:?}, got {tier:?}",
                        ALLOWED_QUALITY_TIERS
                    ));
                }
            }
            if let Some(min_reward) = qc.min_reward {
                if min_reward.is_nan() || !(0.0..=1.0).contains(&min_reward) {
                    errors.push(format!(
                        "quality_constraints.min_reward: must be in range [0, 1], got {min_reward}"
                    ));
                }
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

    #[test]
    fn validate_extended_fields_round_trip() {
        let mut c = EvalCase::default();
        c.expected_routing_behavior =
            Some("must route to a premium-tier model with avg_latency < 90s".to_string());
        c.cost_constraints = Some(CostConstraints {
            max_cost: Some(0.20),
            tier: Some("premium".to_string()),
        });
        c.quality_constraints = Some(QualityConstraints {
            min_quality_tier: Some("high".to_string()),
            min_reward: Some(0.75),
        });
        c.validate().expect("extended fields validate");
        let wire = serde_json::to_string(&c).expect("serialize");
        let back: EvalCase = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(c, back);
        assert!(wire.contains("\"expected_routing_behavior\""));
        assert!(wire.contains("\"cost_constraints\""));
        assert!(wire.contains("\"quality_constraints\""));
        assert!(wire.contains("\"max_cost\""));
        assert!(wire.contains("\"min_quality_tier\""));
        assert!(wire.contains("\"min_reward\""));
    }

    #[test]
    fn validate_invalid_cost_tier_rejected() {
        let mut c = EvalCase::default();
        c.cost_constraints = Some(CostConstraints {
            max_cost: Some(0.10),
            tier: Some("luxury".to_string()),
        });
        let errs = c.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("cost_constraints.tier:")));
    }

    #[test]
    fn validate_existing_example_jsonl_still_parses() {
        // Read the canonical fixture from disk to prove pre-Phase-2 records
        // (without the three new fields) still deserialize and validate.
        let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let path = repo_root.join("data/glacier/evals/example-eval-case.jsonl");
        let text = std::fs::read_to_string(&path).expect("fixture readable");
        for (idx, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let rec: EvalCase = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("line {} parse: {e}", idx + 1));
            rec.validate()
                .unwrap_or_else(|v| panic!("line {} validate: {}", idx + 1, v.join("; ")));
        }
    }

    #[test]
    fn validate_min_reward_out_of_range_rejected() {
        let mut c = EvalCase::default();
        c.quality_constraints = Some(QualityConstraints {
            min_quality_tier: None,
            min_reward: Some(1.5),
        });
        let errs = c.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("quality_constraints.min_reward:")));

        let mut c2 = EvalCase::default();
        c2.quality_constraints = Some(QualityConstraints {
            min_quality_tier: Some("not-a-tier".to_string()),
            min_reward: Some(-0.1),
        });
        let errs2 = c2.validate().expect_err("expected violations");
        assert!(errs2
            .iter()
            .any(|e| e.starts_with("quality_constraints.min_quality_tier:")));
        assert!(errs2
            .iter()
            .any(|e| e.starts_with("quality_constraints.min_reward:")));
    }
}
