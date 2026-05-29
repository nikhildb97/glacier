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
    iso_now, require_in_range, require_non_empty, FeedbackId, ModelId, PromptId, RewardId, RunId,
    Validate, CURRENT_SCHEMA_VERSION,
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
/// v2 composite (8-axis additive) label.
pub const METHOD_COMPOSITE_V2: &str = "composite_v2";

// v2 weights — must sum to 1.0; mirror `workers/python/score_rewards.py`.
pub const V2_W_USER_SAT: f64 = 0.25;
pub const V2_W_PROMPT_ADH: f64 = 0.20;
pub const V2_W_VISUAL: f64 = 0.15;
pub const V2_W_MOTION: f64 = 0.10;
pub const V2_W_COST: f64 = 0.10;
pub const V2_W_LATENCY: f64 = 0.10;
pub const V2_W_RELIABILITY: f64 = 0.05;
pub const V2_W_SAFETY: f64 = 0.05;

/// v2 strict reconstruction tolerance — 4-decimal rounding × 8 components
/// can produce up to ~5e-5 drift, so 1e-4 is the principled bound. The
/// Python worker rounds before writing, and `validate_strict` checks the
/// stored composite against the reconstruction from the same rounded
/// component values.
pub const V2_RECONSTRUCTION_EPS: f64 = 1e-4;

/// One reward score row. JSONL on disk, one record per line.
///
/// The trailing block of `Option`-ish v2 fields is **additive** — when
/// `method == "composite_v2"` the worker populates the 8 per-axis scores,
/// the explanation trace, and the `prompt_id`/`model_id` foreign keys.
/// For v1 rows those fields are absent on the wire (`skip_serializing_if`),
/// so historical example JSONL still parses and re-serializes unchanged.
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

    // -------- v2 additive fields (populated when method=="composite_v2") --
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<PromptId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_reward: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_satisfaction_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_adherence_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_quality_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_quality_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_efficiency_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reliability_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub explanation: Option<String>,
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
            prompt_id: None,
            model_id: None,
            total_reward: None,
            user_satisfaction_score: None,
            prompt_adherence_score: None,
            visual_quality_score: None,
            motion_quality_score: None,
            cost_efficiency_score: None,
            latency_score: None,
            reliability_score: None,
            safety_score: None,
            explanation: None,
        }
    }
}

/// Recompose the v2 8-axis composite from its components and the canonical
/// v2 weights. The Python worker and the Rust `validate_strict` path both
/// call this so a single source of truth defines the formula.
pub fn v2_total(scores: [f64; 8]) -> f64 {
    let [user_sat, prompt_adh, visual, motion, cost_eff, latency, reliability, safety] = scores;
    user_sat * V2_W_USER_SAT
        + prompt_adh * V2_W_PROMPT_ADH
        + visual * V2_W_VISUAL
        + motion * V2_W_MOTION
        + cost_eff * V2_W_COST
        + latency * V2_W_LATENCY
        + reliability * V2_W_RELIABILITY
        + safety * V2_W_SAFETY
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
    ///
    /// For `composite_v2` the reconstruction is performed against the 8
    /// per-axis scores × v2 weights and uses [`V2_RECONSTRUCTION_EPS`] —
    /// the wider tolerance is required because the worker rounds every
    /// axis and `total_reward` to 4 decimals before writing.
    pub fn validate_strict(&self) -> Result<(), Vec<String>> {
        let mut errors = match self.validate() {
            Ok(()) => Vec::new(),
            Err(e) => e,
        };

        if self.method == METHOD_COMPOSITE_V2 {
            if let (
                Some(total),
                Some(user_sat),
                Some(prompt_adh),
                Some(visual),
                Some(motion),
                Some(cost_eff),
                Some(latency),
                Some(reliability),
                Some(safety),
            ) = (
                self.total_reward,
                self.user_satisfaction_score,
                self.prompt_adherence_score,
                self.visual_quality_score,
                self.motion_quality_score,
                self.cost_efficiency_score,
                self.latency_score,
                self.reliability_score,
                self.safety_score,
            ) {
                let expected = v2_total([
                    user_sat,
                    prompt_adh,
                    visual,
                    motion,
                    cost_eff,
                    latency,
                    reliability,
                    safety,
                ]);
                if (total - expected).abs() > V2_RECONSTRUCTION_EPS {
                    errors.push(format!(
                        "total_reward: v2 reconstruction outside +/-{V2_RECONSTRUCTION_EPS}, \
                         stored={total}, expected={expected}"
                    ));
                }
            }
        } else {
            let expected = self.reconstruct();
            if (self.reward - expected).abs() > RECONSTRUCTION_EPS {
                errors.push(format!(
                    "reward: must reconstruct from components within {RECONSTRUCTION_EPS}, \
                     stored={}, expected={expected}",
                    self.reward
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

        // The v1 weight invariant remains a hard equality. v2 rows may carry
        // the v2 axis weights (0.25/0.10/0.10 in the rlhf/latency/cost slots)
        // for dashboard back-compat — those individually do not sum to 1.0,
        // so we relax the check to v2 rows whose weights still sum to the
        // sum of those three v2 weights (0.45). We keep both checks simple by
        // requiring "weights sum to 1.0" only when method != composite_v2.
        if self.method != METHOD_COMPOSITE_V2 {
            let weight_sum = self.rlhf_weight + self.latency_weight + self.cost_weight;
            if (weight_sum - 1.0).abs() > RECONSTRUCTION_EPS {
                errors.push(format!(
                    "rlhf_weight+latency_weight+cost_weight: must sum to 1.0 +/- {RECONSTRUCTION_EPS}, got {weight_sum}"
                ));
            }
        }

        require_non_empty("method", &self.method, &mut errors);

        // Per-axis range validation for any populated v2 score.
        for (name, val) in [
            ("user_satisfaction_score", self.user_satisfaction_score),
            ("prompt_adherence_score", self.prompt_adherence_score),
            ("visual_quality_score", self.visual_quality_score),
            ("motion_quality_score", self.motion_quality_score),
            ("cost_efficiency_score", self.cost_efficiency_score),
            ("latency_score", self.latency_score),
            ("reliability_score", self.reliability_score),
            ("safety_score", self.safety_score),
            ("total_reward", self.total_reward),
        ] {
            if let Some(v) = val {
                require_in_range(name, v, 0.0, 1.0, &mut errors);
            }
        }

        // v2 method => every axis, total_reward, explanation, prompt_id,
        // model_id required, AND total_reward must equal `reward` exactly.
        if self.method == METHOD_COMPOSITE_V2 {
            for (name, present) in [
                (
                    "user_satisfaction_score",
                    self.user_satisfaction_score.is_some(),
                ),
                (
                    "prompt_adherence_score",
                    self.prompt_adherence_score.is_some(),
                ),
                ("visual_quality_score", self.visual_quality_score.is_some()),
                ("motion_quality_score", self.motion_quality_score.is_some()),
                (
                    "cost_efficiency_score",
                    self.cost_efficiency_score.is_some(),
                ),
                ("latency_score", self.latency_score.is_some()),
                ("reliability_score", self.reliability_score.is_some()),
                ("safety_score", self.safety_score.is_some()),
                ("total_reward", self.total_reward.is_some()),
                ("explanation", self.explanation.is_some()),
                ("prompt_id", self.prompt_id.is_some()),
                ("model_id", self.model_id.is_some()),
            ] {
                if !present {
                    errors.push(format!("{name}: required when method=composite_v2"));
                }
            }
            if let Some(t) = self.total_reward {
                if (t - self.reward).abs() > f64::EPSILON {
                    errors.push(format!(
                        "total_reward: must equal reward exactly under composite_v2, \
                         total_reward={t}, reward={}",
                        self.reward
                    ));
                }
            }
            if let Some(ref e) = self.explanation {
                if e.trim().is_empty() {
                    errors.push("explanation: must not be empty".to_string());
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

    // ---- v2 composite tests ---------------------------------------------

    fn full_v2_record() -> RewardScore {
        // Pick axis values that sum cleanly under the v2 weights so both
        // `validate` and `validate_strict` pass without 4dp rounding drift.
        let user_sat = 0.80;
        let prompt_adh = 0.70;
        let visual = 0.60;
        let motion = 0.50;
        let cost_eff = 0.40;
        let latency = 0.90;
        let reliability = 0.80;
        let safety = 0.95;
        let total = v2_total([
            user_sat,
            prompt_adh,
            visual,
            motion,
            cost_eff,
            latency,
            reliability,
            safety,
        ]);
        RewardScore {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            reward_id: RewardId::new("01HZX2Y3K4M5N6P7Q8R9S0T1R7"),
            run_id: RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V7"),
            feedback_id: Some(FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F7")),
            reward: total,
            rlhf_component: user_sat,
            latency_component: latency,
            cost_component: cost_eff,
            rlhf_weight: V2_W_USER_SAT,
            latency_weight: V2_W_LATENCY,
            cost_weight: V2_W_COST,
            use_case: Some("creator_short".to_string()),
            method: METHOD_COMPOSITE_V2.to_string(),
            computed_at: iso_now(),
            prompt_id: Some(PromptId::new("seed-prompt-1")),
            model_id: Some(ModelId::new("pika_creator_style")),
            total_reward: Some(total),
            user_satisfaction_score: Some(user_sat),
            prompt_adherence_score: Some(prompt_adh),
            visual_quality_score: Some(visual),
            motion_quality_score: Some(motion),
            cost_efficiency_score: Some(cost_eff),
            latency_score: Some(latency),
            reliability_score: Some(reliability),
            safety_score: Some(safety),
            explanation: Some("test record; v2 axes wired manually".to_string()),
        }
    }

    #[test]
    fn v2_default_values_validate() {
        let r = full_v2_record();
        r.validate().expect("full v2 record validates");
        r.validate_strict()
            .expect("full v2 record passes strict reconstruction");
    }

    #[test]
    fn v2_missing_component_rejected() {
        let mut r = full_v2_record();
        r.motion_quality_score = None;
        let errs = r.validate().expect_err("missing axis must fail validate");
        assert!(
            errs.iter().any(|e| e.starts_with("motion_quality_score:")),
            "expected motion_quality_score error, got {errs:?}"
        );
    }

    #[test]
    fn v2_formula_reconstruction_strict() {
        let mut r = full_v2_record();
        // Perturb total_reward away from the formula by 0.05 — well above
        // V2_RECONSTRUCTION_EPS (1e-4). The mirror `reward` field is updated
        // in lockstep so the default `validate` "total_reward == reward"
        // invariant doesn't trip first; we want `validate_strict` to fire.
        let bumped = (r.reward + 0.05).min(1.0);
        r.reward = bumped;
        r.total_reward = Some(bumped);
        let errs = r.validate_strict().expect_err("strict must catch drift");
        assert!(
            errs.iter().any(|e| e.starts_with("total_reward:")),
            "expected total_reward strict error, got {errs:?}"
        );
    }

    #[test]
    fn v1_example_jsonl_still_round_trips() {
        use std::path::PathBuf;
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .join("data/glacier/rewards/example-reward-score.jsonl");
        let text = std::fs::read_to_string(&path).expect("read example reward jsonl");
        let mut n = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let r: RewardScore = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("v1 example failed to parse after v2 add: {e}"));
            r.validate().expect("v1 example must still validate");
            // Re-serialize and re-parse to confirm no field drift.
            let wire = serde_json::to_string(&r).expect("serialize");
            let back: RewardScore = serde_json::from_str(&wire).expect("deserialize");
            assert_eq!(back, r);
            // v2 fields must be absent on the wire for v1 rows.
            assert!(!wire.contains("\"total_reward\""));
            assert!(!wire.contains("\"user_satisfaction_score\""));
            assert!(!wire.contains("\"explanation\""));
            n += 1;
        }
        assert!(n > 0);
    }

    #[test]
    fn v2_total_matches_python_formula_fixed_input() {
        // Axes chosen so the weighted sum lands on an exact 4dp number:
        // every axis = 0.5 -> total = 0.5.
        let t = v2_total([0.5; 8]);
        assert!((t - 0.5).abs() < 1e-12, "expected 0.5, got {t}");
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
