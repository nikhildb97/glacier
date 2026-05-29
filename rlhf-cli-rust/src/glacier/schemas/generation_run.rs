//! [`GenerationRun`] is the canonical record of a single model-on-prompt
//! generation attempt.
//!
//! Mirrors the live `mock_runs` SQLite table (run_id, prompt_id, model_id,
//! mock_video_url, cost, latency_ms, quality, created_at) and adds an explicit
//! `outcome` discriminator (`"success"` | `"failure"`) plus `failure_reason`
//! so downstream rewarders and dashboards do not have to re-derive intent from
//! a `reliability_ok` boolean. `reward` is left `None` until the rewarder runs.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, ModelId, PromptId, RunId, Validate, CURRENT_SCHEMA_VERSION,
};

/// Allowed values for `GenerationRun::outcome`.
pub const ALLOWED_OUTCOMES: &[&str] = &["success", "failure"];

/// One generation attempt. JSONL on disk, one record per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GenerationRun {
    pub schema_version: String,
    pub run_id: RunId,
    pub prompt_id: PromptId,
    pub model_id: ModelId,
    pub mock_video_url: Option<String>,
    pub cost: f64,
    pub latency_ms: f64,
    pub quality: f64,
    pub outcome: String,
    pub failure_reason: Option<String>,
    pub reward: Option<f64>,
    pub created_at: String,
}

impl Default for GenerationRun {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            // Static-length placeholder ULID (26 Crockford-base32 chars).
            run_id: RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            prompt_id: PromptId::new(
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            model_id: ModelId::new("fal_kling_video"),
            mock_video_url: Some("mock://fal_kling_video/default.mp4".to_string()),
            cost: 72.0,
            latency_ms: 90_000.0,
            quality: 8.7,
            outcome: "success".to_string(),
            failure_reason: None,
            reward: None,
            created_at: iso_now(),
        }
    }
}

impl Validate for GenerationRun {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        // ULID length check (26 Crockford-base32 chars). Cheap sanity check;
        // no ULID crate dependency.
        if self.run_id.0.len() != 26 {
            errors.push(format!(
                "run_id: must be 26-char ULID, got len {}",
                self.run_id.0.len()
            ));
        }

        if self.cost.is_nan() || self.cost < 0.0 {
            errors.push(format!("cost: must be >= 0, got {}", self.cost));
        }
        if self.latency_ms.is_nan() || self.latency_ms < 0.0 {
            errors.push(format!("latency_ms: must be >= 0, got {}", self.latency_ms));
        }

        require_in_range("quality", self.quality, 0.0, 10.0, &mut errors);

        if let Some(r) = self.reward {
            require_in_range("reward", r, 0.0, 1.0, &mut errors);
        }

        if !ALLOWED_OUTCOMES.iter().any(|s| *s == self.outcome) {
            errors.push(format!(
                "outcome: must be one of {:?}, got {:?}",
                ALLOWED_OUTCOMES, self.outcome
            ));
        }

        if self.outcome == "failure" {
            match &self.failure_reason {
                Some(reason) if !reason.trim().is_empty() => {}
                _ => errors.push(
                    "failure_reason: must be set and non-empty when outcome=\"failure\""
                        .to_string(),
                ),
            }
            if self.mock_video_url.is_some() {
                errors.push("mock_video_url: must be None when outcome=\"failure\"".to_string());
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
        let r = GenerationRun::default();
        assert!(r.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_run_id_violation() {
        let mut r = GenerationRun::default();
        r.run_id = RunId::new("too-short");
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("run_id:")));
    }

    #[test]
    fn validate_cost_violation() {
        let mut r = GenerationRun::default();
        r.cost = -1.0;
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("cost:")));
    }

    #[test]
    fn validate_latency_violation() {
        let mut r = GenerationRun::default();
        r.latency_ms = -10.0;
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("latency_ms:")));
    }

    #[test]
    fn validate_quality_violation() {
        let mut r = GenerationRun::default();
        r.quality = 11.0;
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("quality:")));
    }

    #[test]
    fn validate_reward_violation() {
        let mut r = GenerationRun::default();
        r.reward = Some(1.2);
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("reward:")));
    }

    #[test]
    fn validate_outcome_violation() {
        let mut r = GenerationRun::default();
        r.outcome = "pending".to_string();
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("outcome:")));
    }

    #[test]
    fn validate_failure_requires_reason_and_no_url() {
        // Failure without a reason or with a url is invalid.
        let mut r = GenerationRun::default();
        r.outcome = "failure".to_string();
        // failure_reason is still None and mock_video_url still Some(...).
        let errs = r.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("failure_reason:")));
        assert!(errs.iter().any(|e| e.starts_with("mock_video_url:")));

        // Failure with reason and no url is valid.
        let mut ok = GenerationRun::default();
        ok.outcome = "failure".to_string();
        ok.failure_reason = Some("fail substring trigger".to_string());
        ok.mock_video_url = None;
        assert!(ok.validate().is_ok());
    }

    #[test]
    fn json_round_trip() {
        let r = GenerationRun::default();
        let wire = serde_json::to_string(&r).expect("serialize");
        let back: GenerationRun = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(r, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let r = GenerationRun::default();
        let wire = serde_json::to_string(&r).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"run_id\"",
            "\"prompt_id\"",
            "\"model_id\"",
            "\"mock_video_url\"",
            "\"cost\"",
            "\"latency_ms\"",
            "\"quality\"",
            "\"outcome\"",
            "\"failure_reason\"",
            "\"reward\"",
            "\"created_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
