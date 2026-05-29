//! [`RoutingStats`] is the aggregated per-(model_id, use_case) prior the
//! bandit consumes when answering `glacier recommend`.
//!
//! It mirrors the live `model_priors` SQLite table for non-`__base__` rows and
//! augments it with a denormalized model display name and base-cost / quality
//! / reliability fields so a single JSONL record carries everything a
//! recommender needs without a second lookup.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, ModelId, Validate, CURRENT_SCHEMA_VERSION,
};

/// Aggregated routing prior for one (model_id, use_case) bucket.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingStats {
    pub schema_version: String,
    pub model_id: ModelId,
    pub use_case: String,
    pub avg_reward: Option<f64>,
    pub count: u32,
    pub variance: Option<f64>,
    pub recent_window_mean: Option<f64>,
    pub baseline_window_mean: Option<f64>,
    pub drift_score: Option<f64>,
    pub base_cost: f64,
    pub base_latency_ms: f64,
    pub base_quality: f64,
    pub base_reliability: f64,
    pub name: String,
    pub updated_at: String,
}

impl Default for RoutingStats {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            model_id: ModelId::new("veo-3"),
            use_case: "cinematic".to_string(),
            avg_reward: Some(0.72),
            count: 24,
            variance: Some(0.04),
            recent_window_mean: Some(0.74),
            baseline_window_mean: Some(0.70),
            drift_score: Some(0.057),
            base_cost: 0.40,
            base_latency_ms: 9_500.0,
            base_quality: 8.6,
            base_reliability: 0.93,
            name: "Veo 3".to_string(),
            updated_at: iso_now(),
        }
    }
}

impl Validate for RoutingStats {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("model_id", &self.model_id.0, &mut errors);
        require_non_empty("use_case", &self.use_case, &mut errors);

        if let Some(v) = self.avg_reward {
            require_in_range("avg_reward", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.recent_window_mean {
            require_in_range("recent_window_mean", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.baseline_window_mean {
            require_in_range("baseline_window_mean", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.drift_score {
            require_in_range("drift_score", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.variance {
            if v.is_nan() || v < 0.0 {
                errors.push(format!("variance: must be >= 0, got {v}"));
            }
        }

        // Cross-field invariants between count and avg_reward / variance.
        if self.count == 0 && self.avg_reward.is_some() {
            errors.push("avg_reward: must be None when count == 0".to_string());
        }
        if self.count > 0 && self.avg_reward.is_none() {
            errors.push("avg_reward: must be Some when count > 0".to_string());
        }
        if self.count < 2 && self.variance.is_some() {
            errors.push("variance: must be None when count < 2".to_string());
        }

        if self.base_cost.is_nan() || self.base_cost < 0.0 {
            errors.push(format!("base_cost: must be >= 0, got {}", self.base_cost));
        }
        if self.base_latency_ms.is_nan() || self.base_latency_ms < 0.0 {
            errors.push(format!(
                "base_latency_ms: must be >= 0, got {}",
                self.base_latency_ms
            ));
        }
        require_in_range("base_quality", self.base_quality, 0.0, 10.0, &mut errors);
        require_in_range(
            "base_reliability",
            self.base_reliability,
            0.0,
            1.0,
            &mut errors,
        );
        require_non_empty("name", &self.name, &mut errors);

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
        let s = RoutingStats::default();
        assert!(s.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_use_case_violation() {
        let mut s = RoutingStats::default();
        s.use_case = "".to_string();
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("use_case:")));
    }

    #[test]
    fn validate_avg_reward_range_violation() {
        let mut s = RoutingStats::default();
        s.avg_reward = Some(1.5);
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("avg_reward:")));
    }

    #[test]
    fn validate_drift_score_violation() {
        let mut s = RoutingStats::default();
        s.drift_score = Some(-0.1);
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("drift_score:")));
    }

    #[test]
    fn validate_variance_negative_violation() {
        let mut s = RoutingStats::default();
        s.variance = Some(-0.01);
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("variance:")));
    }

    #[test]
    fn validate_count_zero_requires_no_avg_reward() {
        let mut s = RoutingStats::default();
        s.count = 0;
        s.variance = None;
        // avg_reward still Some -> violation.
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("avg_reward:")));

        // Cleared: count=0, avg_reward=None should pass.
        s.avg_reward = None;
        s.recent_window_mean = None;
        s.baseline_window_mean = None;
        s.drift_score = None;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn validate_count_one_requires_no_variance() {
        let mut s = RoutingStats::default();
        s.count = 1;
        // variance still Some -> violation.
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("variance:")));
    }

    #[test]
    fn validate_base_quality_violation() {
        let mut s = RoutingStats::default();
        s.base_quality = 11.0;
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("base_quality:")));
    }

    #[test]
    fn validate_name_violation() {
        let mut s = RoutingStats::default();
        s.name = "   ".to_string();
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("name:")));
    }

    #[test]
    fn json_round_trip() {
        let s = RoutingStats::default();
        let wire = serde_json::to_string(&s).expect("serialize");
        let back: RoutingStats = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(s, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let s = RoutingStats::default();
        let wire = serde_json::to_string(&s).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"model_id\"",
            "\"use_case\"",
            "\"avg_reward\"",
            "\"count\"",
            "\"variance\"",
            "\"recent_window_mean\"",
            "\"baseline_window_mean\"",
            "\"drift_score\"",
            "\"base_cost\"",
            "\"base_latency_ms\"",
            "\"base_quality\"",
            "\"base_reliability\"",
            "\"name\"",
            "\"updated_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
