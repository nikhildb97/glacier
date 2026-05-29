//! [`RoutingStats`] is the aggregated per-(model_id, use_case) prior the
//! bandit consumes when answering `glacier recommend`.
//!
//! It mirrors the live `model_priors` SQLite table for non-`__base__` rows and
//! augments it with a denormalized model display name and base-cost / quality
//! / reliability fields so a single JSONL record carries everything a
//! recommender needs without a second lookup.
//!
//! ## v2 additive fields
//!
//! The v2 aggregator (`workers/python/aggregate_routing_stats.py`) emits a
//! richer per-bucket row that carries `intent`, `quality_tier`, `cost_tier`,
//! per-axis means, success rate, and an explicit `last_updated`. Each is
//! `Option<…>` + `#[serde(default, skip_serializing_if = "Option::is_none")]`
//! so v1 example JSONL still parses byte-identically.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, ModelId, Validate, CURRENT_SCHEMA_VERSION,
};

/// Allowed tier values, used by `quality_tier` and `cost_tier`.
const TIER_VALUES: &[&str] = &["low", "medium", "high", "premium"];

/// Aggregated routing prior for one (model_id, use_case[, intent]) bucket.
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

    // ── v2 additive fields (skip_serializing_if = none so v1 stays clean) ──
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avg_latency_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success_rate: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_satisfaction_avg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_adherence_avg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_quality_avg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_quality_avg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_avg: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_updated: Option<String>,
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
            intent: None,
            quality_tier: None,
            cost_tier: None,
            avg_cost: None,
            avg_latency_ms: None,
            success_rate: None,
            sample_count: None,
            user_satisfaction_avg: None,
            prompt_adherence_avg: None,
            visual_quality_avg: None,
            motion_quality_avg: None,
            safety_avg: None,
            last_updated: None,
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

        // ── v2 additive validation ───────────────────────────────────────
        if let Some(intent) = &self.intent {
            if intent.trim().is_empty() {
                errors.push("intent: must not be empty when present".to_string());
            }
        }
        if let Some(t) = &self.quality_tier {
            if !TIER_VALUES.contains(&t.as_str()) {
                errors.push(format!(
                    "quality_tier: must be one of low|medium|high|premium, got {t:?}"
                ));
            }
        }
        if let Some(t) = &self.cost_tier {
            if !TIER_VALUES.contains(&t.as_str()) {
                errors.push(format!(
                    "cost_tier: must be one of low|medium|high|premium, got {t:?}"
                ));
            }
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
        if let Some(v) = self.success_rate {
            require_in_range("success_rate", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.user_satisfaction_avg {
            require_in_range("user_satisfaction_avg", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.prompt_adherence_avg {
            require_in_range("prompt_adherence_avg", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.visual_quality_avg {
            require_in_range("visual_quality_avg", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.motion_quality_avg {
            require_in_range("motion_quality_avg", v, 0.0, 1.0, &mut errors);
        }
        if let Some(v) = self.safety_avg {
            require_in_range("safety_avg", v, 0.0, 1.0, &mut errors);
        }
        if let Some(n) = self.sample_count {
            if n < self.count {
                errors.push(format!(
                    "sample_count: must be >= count ({}), got {n}",
                    self.count
                ));
            }
        }
        if let Some(lu) = &self.last_updated {
            if lu.trim().is_empty() {
                errors.push("last_updated: must not be empty when present".to_string());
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

    // ── v2 additive field tests ──────────────────────────────────────────

    #[test]
    fn v2_default_is_ok_with_optional_fields_set() {
        let mut s = RoutingStats::default();
        s.intent = Some("showcase".to_string());
        s.quality_tier = Some("high".to_string());
        s.cost_tier = Some("medium".to_string());
        s.avg_cost = Some(42.0);
        s.avg_latency_ms = Some(9_500.0);
        s.success_rate = Some(0.85);
        s.sample_count = Some(40);
        s.user_satisfaction_avg = Some(0.78);
        s.prompt_adherence_avg = Some(0.81);
        s.visual_quality_avg = Some(0.74);
        s.motion_quality_avg = Some(0.70);
        s.safety_avg = Some(0.95);
        s.last_updated = Some(iso_now());
        assert!(s.validate().is_ok(), "v2 fields must validate");
    }

    #[test]
    fn v2_invalid_quality_tier_rejected() {
        let mut s = RoutingStats::default();
        s.quality_tier = Some("ultra".to_string());
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("quality_tier:")));
    }

    #[test]
    fn v2_invalid_cost_tier_rejected() {
        let mut s = RoutingStats::default();
        s.cost_tier = Some("budget".to_string());
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("cost_tier:")));
    }

    #[test]
    fn v2_avg_cost_negative_rejected() {
        let mut s = RoutingStats::default();
        s.avg_cost = Some(-1.0);
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("avg_cost:")));
    }

    #[test]
    fn v2_sample_count_must_be_at_least_count() {
        let mut s = RoutingStats::default();
        // default count == 24; sample_count smaller is illegal.
        s.sample_count = Some(10);
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("sample_count:")));
    }

    #[test]
    fn v2_user_satisfaction_avg_out_of_range_rejected() {
        let mut s = RoutingStats::default();
        s.user_satisfaction_avg = Some(1.4);
        let errs = s.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("user_satisfaction_avg:")));
    }

    /// v1 example JSONL (no v2 fields) MUST round-trip cleanly through the
    /// extended struct — additive contract.
    #[test]
    fn v1_example_jsonl_still_parses() {
        let line = r#"{"schema_version":"v1","model_id":"veo-3","use_case":"cinematic","avg_reward":0.72,"count":24,"variance":0.04,"recent_window_mean":0.74,"baseline_window_mean":0.70,"drift_score":0.057,"base_cost":0.40,"base_latency_ms":9500.0,"base_quality":8.6,"base_reliability":0.93,"name":"Veo 3","updated_at":"2026-05-21T12:00:00.000Z"}"#;
        let r: RoutingStats = serde_json::from_str(line).expect("parse v1 line");
        assert!(r.validate().is_ok(), "v1 line must validate");
        assert_eq!(r.intent, None);
        assert_eq!(r.quality_tier, None);
        // Round-trip: re-serialized must NOT add v2 keys (skip-serializing-if).
        let wire = serde_json::to_string(&r).unwrap();
        assert!(!wire.contains("\"intent\""), "v1 reserialize leaked intent");
        assert!(
            !wire.contains("\"quality_tier\""),
            "v1 reserialize leaked quality_tier"
        );
    }
}
