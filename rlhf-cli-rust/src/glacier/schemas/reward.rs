//! [`RewardScore`] is the composite reward computed by `glacier score-rewards`.
//!
//! The reward is decomposed into the three weighted components (RLHF / latency
//! / cost) so dashboards, auditors, and experiment surfaces can attribute the
//! final number to its inputs rather than treat it as opaque. `method`
//! versions the formula so a future formula bump (`composite_v2`) can coexist
//! with `composite_v1` rows.
//!
//! The default [`Validate`] impl is intentionally lenient about reconstruction
//! (it only checks ranges and weight sums) so out-of-order writes — e.g. the
//! components arriving from one worker and the composite from another — do not
//! trip ingest. For strict pre-training gating, callers should use
//! [`RewardScore::validate_strict`], which additionally asserts that the
//! composite reconstructs from its weighted components within 1e-6.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, FeedbackId, RewardId, RunId, Validate,
    CURRENT_SCHEMA_VERSION,
};

/// Default weight for the RLHF component in `composite_v1`.
pub const DEFAULT_RLHF_WEIGHT: f64 = 0.60;
/// Default weight for the latency component in `composite_v1`.
pub const DEFAULT_LATENCY_WEIGHT: f64 = 0.20;
/// Default weight for the cost component in `composite_v1`.
pub const DEFAULT_COST_WEIGHT: f64 = 0.20;

/// Tolerance for weight-sum and (strict) reconstruction checks.
pub const RECONSTRUCTION_EPS: f64 = 1e-6;

/// Canonical formula version label.
pub const METHOD_COMPOSITE_V1: &str = "composite_v1";

/// One reward score row. JSONL on disk, one record per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RewardScore {
    pub schema_version: String,
    pub reward_id: RewardId,
    pub run_id: RunId,
    pub feedback_id: Option<FeedbackId>,
    pub reward: f64,
    pub rlhf_component: f64,
    pub latency_component: f64,
    pub cost_component: f64,
    pub rlhf_weight: f64,
    pub latency_weight: f64,
    pub cost_weight: f64,
    pub use_case: Option<String>,
    pub method: String,
    pub computed_at: String,
}

impl Default for RewardScore {
    fn default() -> Self {
        // Pick component values that reconstruct cleanly under composite_v1
        // defaults so both `validate` and `validate_strict` pass.
        let rlhf = 0.80;
        let latency = 0.60;
        let cost = 0.50;
        let reward = rlhf * DEFAULT_RLHF_WEIGHT
            + latency * DEFAULT_LATENCY_WEIGHT
            + cost * DEFAULT_COST_WEIGHT;
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            reward_id: RewardId::new("01HZX2Y3K4M5N6P7Q8R9S0T1R1"),
            run_id: RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            feedback_id: Some(FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1")),
            reward,
            rlhf_component: rlhf,
            latency_component: latency,
            cost_component: cost,
            rlhf_weight: DEFAULT_RLHF_WEIGHT,
            latency_weight: DEFAULT_LATENCY_WEIGHT,
            cost_weight: DEFAULT_COST_WEIGHT,
            use_case: Some("general".to_string()),
            method: METHOD_COMPOSITE_V1.to_string(),
            computed_at: iso_now(),
        }
    }
}

impl RewardScore {
    /// Recompute the composite from components + weights. Useful for both the
    /// strict-validation reconstruction check and for callers that want to
    /// re-derive the field on the fly without trusting the stored value.
    pub fn reconstruct(&self) -> f64 {
        self.rlhf_component * self.rlhf_weight
            + self.latency_component * self.latency_weight
            + self.cost_component * self.cost_weight
    }

    /// Strict variant of [`Validate::validate`] that also asserts the stored
    /// `reward` reconstructs from its weighted components within
    /// [`RECONSTRUCTION_EPS`]. The verifier agent uses this; the default
    /// `validate` skips it so partial / out-of-order writes can still flow
    /// through ingest before the final composite settles.
    pub fn validate_strict(&self) -> Result<(), Vec<String>> {
        let mut errors = match self.validate() {
            Ok(()) => Vec::new(),
            Err(e) => e,
        };

        let expected = self.reconstruct();
        if (self.reward - expected).abs() > RECONSTRUCTION_EPS {
            errors.push(format!(
                "reward: must reconstruct from components within {RECONSTRUCTION_EPS}, \
                 stored={}, expected={expected}",
                self.reward
            ));
        }

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

impl Validate for RewardScore {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if self.run_id.0.len() != 26 {
            errors.push(format!(
                "run_id: must be 26-char ULID, got len {}",
                self.run_id.0.len()
            ));
        }

        require_in_range("reward", self.reward, 0.0, 1.0, &mut errors);
        require_in_range("rlhf_component", self.rlhf_component, 0.0, 1.0, &mut errors);
        require_in_range(
            "latency_component",
            self.latency_component,
            0.0,
            1.0,
            &mut errors,
        );
        require_in_range("cost_component", self.cost_component, 0.0, 1.0, &mut errors);

        let weight_sum = self.rlhf_weight + self.latency_weight + self.cost_weight;
        if (weight_sum - 1.0).abs() > RECONSTRUCTION_EPS {
            errors.push(format!(
                "rlhf_weight+latency_weight+cost_weight: must sum to 1.0 +/- {RECONSTRUCTION_EPS}, got {weight_sum}"
            ));
        }

        require_non_empty("method", &self.method, &mut errors);

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_default_is_ok() {
        let r = RewardScore::default();
        assert!(r.validate().is_ok(), "default should validate");
        assert!(
            r.validate_strict().is_ok(),
            "default should also pass strict validation"
        );
    }

    #[test]
    fn validate_run_id_violation() {
        let mut r = RewardScore::default();
        r.run_id = RunId::new("too-short");
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("run_id:")));
    }

    #[test]
    fn validate_reward_range_violation() {
        let mut r = RewardScore::default();
        r.reward = 1.5;
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("reward:")));
    }

    #[test]
    fn validate_component_range_violation() {
        let mut r = RewardScore::default();
        r.rlhf_component = -0.1;
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("rlhf_component:")));

        let mut r2 = RewardScore::default();
        r2.latency_component = 1.1;
        let errs2 = r2.validate().expect_err("expected violation");
        assert!(errs2.iter().any(|e| e.starts_with("latency_component:")));

        let mut r3 = RewardScore::default();
        r3.cost_component = f64::NAN;
        let errs3 = r3.validate().expect_err("expected violation");
        assert!(errs3.iter().any(|e| e.starts_with("cost_component:")));
    }

    #[test]
    fn validate_weight_sum_violation() {
        let mut r = RewardScore::default();
        r.rlhf_weight = 0.5;
        r.latency_weight = 0.2;
        r.cost_weight = 0.2; // sums to 0.9
        let errs = r.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("rlhf_weight+latency_weight+cost_weight:")));
    }

    #[test]
    fn validate_method_violation() {
        let mut r = RewardScore::default();
        r.method = "  ".to_string();
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("method:")));
    }

    #[test]
    fn validate_strict_catches_reconstruction_drift() {
        let mut r = RewardScore::default();
        // Default validate must still pass (range + weight sum unchanged).
        r.reward = 0.123;
        assert!(
            r.validate().is_ok(),
            "default validate must ignore reconstruction"
        );
        let errs = r
            .validate_strict()
            .expect_err("expected strict reconstruction violation");
        assert!(errs.iter().any(|e| e.starts_with("reward:")));
    }

    #[test]
    fn json_round_trip() {
        let r = RewardScore::default();
        let wire = serde_json::to_string(&r).expect("serialize");
        let back: RewardScore = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(r, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let r = RewardScore::default();
        let wire = serde_json::to_string(&r).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"reward_id\"",
            "\"run_id\"",
            "\"feedback_id\"",
            "\"reward\"",
            "\"rlhf_component\"",
            "\"latency_component\"",
            "\"cost_component\"",
            "\"rlhf_weight\"",
            "\"latency_weight\"",
            "\"cost_weight\"",
            "\"use_case\"",
            "\"method\"",
            "\"computed_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
