//! [`RecommendationResult`] is the output contract of `glacier recommend`.
//!
//! It mirrors the live `recommendations` SQLite table and adds explicit
//! decomposition of the bandit math (effective beta / epsilon, candidate
//! count, free-form notes) so explanations are auditable from the JSONL alone.
//!
//! ## v2 additive fields
//!
//! The v2 cost-aware recommender (see `glacier::recommend::run_v2`) emits an
//! enriched record with `intent`, `cost_mode`, an explicit `recommended_model_id`
//! alias, a `confidence_score` alias, expected cost/latency on the chosen model,
//! a one-paragraph `reason`, a `tradeoffs` bullet list, and a `candidates_ranked`
//! decomposition. All optional, all `skip_serializing_if = Option::is_none` so
//! v1 example JSONL keeps round-tripping byte-identically.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, ModelId, RecommendationId, Validate,
    CURRENT_SCHEMA_VERSION,
};

/// Allowed values for `cost_mode`.
const COST_MODE_VALUES: &[&str] = &["cheapest", "balanced", "premium"];

/// One row of the per-candidate ranking explanation emitted in v2 mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CandidateRank {
    pub rank: u32,
    pub model_id: ModelId,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_reward: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl Validate for CandidateRank {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();
        if self.rank < 1 {
            errors.push(format!("rank: must be >= 1, got {}", self.rank));
        }
        require_non_empty("model_id", &self.model_id.0, &mut errors);
        if !self.score.is_finite() {
            errors.push(format!("score: must be finite, got {}", self.score));
        }
        if let Some(v) = self.avg_cost {
            if v.is_nan() || v < 0.0 {
                errors.push(format!("avg_cost: must be >= 0, got {v}"));
            }
        }
        if let Some(v) = self.avg_latency_ms {
            if v.is_nan() || v < 0.0 {
                errors.push(format!("avg_latency_ms: must be >= 0, got {v}"));
            }
        }
        if let Some(v) = self.avg_reward {
            require_in_range("avg_reward", v, 0.0, 1.0, &mut errors);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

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

    // ── v2 additive fields ──────────────────────────────────────────────
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_model_id: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_latency_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tradeoffs: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidates_ranked: Vec<CandidateRank>,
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
            intent: None,
            cost_mode: None,
            recommended_model_id: None,
            confidence_score: None,
            expected_cost: None,
            expected_latency_ms: None,
            reason: None,
            tradeoffs: vec![],
            candidates_ranked: vec![],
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

        // ── v2 additive validation ───────────────────────────────────────
        if let Some(cm) = &self.cost_mode {
            if !COST_MODE_VALUES.contains(&cm.as_str()) {
                errors.push(format!(
                    "cost_mode: must be one of cheapest|balanced|premium, got {cm:?}"
                ));
            }
        }
        if let Some(rec) = &self.recommended_model_id {
            if rec != &self.chosen_model_id {
                errors.push(
                    "recommended_model_id: must equal chosen_model_id when present".to_string(),
                );
            }
        }
        if let Some(cs) = self.confidence_score {
            require_in_range("confidence_score", cs, 0.0, 1.0, &mut errors);
        }
        if let Some(c) = self.expected_cost {
            if c.is_nan() || c < 0.0 {
                errors.push(format!("expected_cost: must be >= 0, got {c}"));
            }
        }
        if let Some(l) = self.expected_latency_ms {
            if l.is_nan() || l < 0.0 {
                errors.push(format!("expected_latency_ms: must be >= 0, got {l}"));
            }
        }
        if let Some(intent) = &self.intent {
            if intent.trim().is_empty() {
                errors.push("intent: must not be empty when present".to_string());
            }
        }
        if let Some(reason) = &self.reason {
            if reason.trim().is_empty() {
                errors.push("reason: must not be empty when present".to_string());
            }
        }
        // candidates_ranked monotonic non-increasing in score, ranks 1..=N.
        for (i, c) in self.candidates_ranked.iter().enumerate() {
            if let Err(per_errs) = c.validate() {
                for e in per_errs {
                    errors.push(format!("candidates_ranked[{i}].{e}"));
                }
            }
            let expected_rank = (i as u32) + 1;
            if c.rank != expected_rank {
                errors.push(format!(
                    "candidates_ranked[{i}].rank: must be {expected_rank}, got {}",
                    c.rank
                ));
            }
            if i > 0 {
                let prev = &self.candidates_ranked[i - 1];
                if c.score > prev.score + 1e-9 {
                    errors.push(format!(
                        "candidates_ranked[{i}].score: must be <= predecessor ({} > {})",
                        c.score, prev.score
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

    // ── v2 additive field tests ──────────────────────────────────────────

    #[test]
    fn v2_full_record_validates() {
        let mut r = RecommendationResult::default();
        r.intent = Some("ambient".to_string());
        r.cost_mode = Some("balanced".to_string());
        r.recommended_model_id = Some(r.chosen_model_id.clone());
        r.confidence_score = Some(r.confidence);
        r.expected_cost = Some(85.0);
        r.expected_latency_ms = Some(45_000.0);
        r.reason = Some("test reason".to_string());
        r.tradeoffs = vec!["+ best avg_reward".to_string(), "- slower".to_string()];
        r.candidates_ranked = vec![
            CandidateRank {
                rank: 1,
                model_id: ModelId::new("veo-3"),
                score: 0.82,
                avg_cost: Some(85.0),
                avg_latency_ms: Some(45_000.0),
                avg_reward: Some(0.78),
                sample_count: Some(12),
                note: Some("matches cost-mode budget".to_string()),
            },
            CandidateRank {
                rank: 2,
                model_id: ModelId::new("sora-1"),
                score: 0.70,
                avg_cost: Some(55.0),
                avg_latency_ms: Some(38_000.0),
                avg_reward: Some(0.69),
                sample_count: Some(8),
                note: None,
            },
        ];
        assert!(r.validate().is_ok(), "v2 full record must validate");
    }

    #[test]
    fn v2_invalid_cost_mode_rejected() {
        let mut r = RecommendationResult::default();
        r.cost_mode = Some("speedy".to_string());
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("cost_mode:")));
    }

    #[test]
    fn v2_recommended_must_equal_chosen() {
        let mut r = RecommendationResult::default();
        r.recommended_model_id = Some(ModelId::new("not-the-chosen"));
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("recommended_model_id:")));
    }

    #[test]
    fn v2_candidates_ranked_must_be_monotonic() {
        let mut r = RecommendationResult::default();
        r.candidates_ranked = vec![
            CandidateRank {
                rank: 1,
                model_id: ModelId::new("a"),
                score: 0.5,
                avg_cost: None,
                avg_latency_ms: None,
                avg_reward: None,
                sample_count: None,
                note: None,
            },
            CandidateRank {
                rank: 2,
                model_id: ModelId::new("b"),
                score: 0.9, // wrong: rank 2 must be <= rank 1
                avg_cost: None,
                avg_latency_ms: None,
                avg_reward: None,
                sample_count: None,
                note: None,
            },
        ];
        let errs = r.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("candidates_ranked[1].score:")));
    }

    #[test]
    fn v2_candidates_ranked_must_be_consecutive() {
        let mut r = RecommendationResult::default();
        r.candidates_ranked = vec![
            CandidateRank {
                rank: 1,
                model_id: ModelId::new("a"),
                score: 0.9,
                avg_cost: None,
                avg_latency_ms: None,
                avg_reward: None,
                sample_count: None,
                note: None,
            },
            CandidateRank {
                rank: 3, // gap
                model_id: ModelId::new("b"),
                score: 0.5,
                avg_cost: None,
                avg_latency_ms: None,
                avg_reward: None,
                sample_count: None,
                note: None,
            },
        ];
        let errs = r.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("candidates_ranked[1].rank:")));
    }

    #[test]
    fn v2_expected_cost_negative_rejected() {
        let mut r = RecommendationResult::default();
        r.expected_cost = Some(-0.1);
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("expected_cost:")));
    }

    /// v1 example JSONL (no v2 fields) MUST round-trip cleanly through the
    /// extended struct — additive contract.
    #[test]
    fn v1_example_jsonl_still_parses() {
        let line = r#"{"schema_version":"v1","recommendation_id":"01J5XYZ0000000000000RECCM1","prompt":"Cinematic drone shot soaring over jagged glacier cliffs at golden hour","use_case":"cinematic","chosen_model_id":"veo-3","fallback_model_id":"sora-1","confidence":0.87,"explanation":"veo-3 leads on quality (8.6) and reliability (0.93) with low drift; sora-1 reserved as fallback","policy":"ucb1+drift","effective_beta":0.25,"effective_epsilon":null,"candidates_considered":4,"notes":[],"created_at":"2026-05-21T12:00:00.000Z"}"#;
        let r: RecommendationResult = serde_json::from_str(line).expect("parse v1 line");
        assert!(r.validate().is_ok(), "v1 line must validate");
        // Re-serialize: must not leak v2 keys.
        let wire = serde_json::to_string(&r).unwrap();
        assert!(!wire.contains("\"cost_mode\""), "leaked cost_mode");
        assert!(!wire.contains("\"reason\""), "leaked reason");
        assert!(
            !wire.contains("\"recommended_model_id\""),
            "leaked recommended_model_id"
        );
        assert!(!wire.contains("\"tradeoffs\""), "leaked tradeoffs");
        assert!(
            !wire.contains("\"candidates_ranked\""),
            "leaked candidates_ranked"
        );
    }

    #[test]
    fn candidate_rank_validates() {
        let c = CandidateRank {
            rank: 1,
            model_id: ModelId::new("m"),
            score: 0.5,
            avg_cost: Some(10.0),
            avg_latency_ms: Some(5_000.0),
            avg_reward: Some(0.6),
            sample_count: Some(4),
            note: None,
        };
        assert!(c.validate().is_ok());

        let bad = CandidateRank {
            rank: 0,
            model_id: ModelId::new(""),
            score: f64::NAN,
            avg_cost: Some(-1.0),
            avg_latency_ms: Some(-1.0),
            avg_reward: Some(2.0),
            sample_count: None,
            note: None,
        };
        let errs = bad.validate().expect_err("expected violations");
        assert!(errs.iter().any(|e| e.starts_with("rank:")));
        assert!(errs.iter().any(|e| e.starts_with("model_id:")));
        assert!(errs.iter().any(|e| e.starts_with("score:")));
    }
}
