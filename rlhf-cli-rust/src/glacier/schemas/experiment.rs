//! [`ExperimentMetadata`] is a versioned tag for one end-to-end run of the
//! Glacier loop (mock generation → feedback → reward → priors → recommendations).
//!
//! It is a first-class JSONL contract, not a mirror of a live SQLite table —
//! the report tooling groups runs into "experiment 1 vs experiment 2" buckets
//! via the `experiment_id`.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, ExperimentId, Validate, CURRENT_SCHEMA_VERSION,
};

/// Allowed lifecycle statuses for an experiment.
pub const ALLOWED_STATUSES: &[&str] = &["running", "completed", "aborted"];

/// One end-to-end experiment run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExperimentMetadata {
    pub schema_version: String,
    pub experiment_id: ExperimentId,
    pub name: String,
    pub description: Option<String>,
    pub policy: String,
    pub ucb_beta: Option<f64>,
    pub drift_rho: Option<f64>,
    pub reliability_floor: Option<f64>,
    pub git_commit: Option<String>,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub status: String,
    pub n_prompts: u32,
    pub n_mock_runs: u32,
    pub n_feedback: u32,
    pub n_recommendations: u32,
    pub tags: Vec<String>,
}

impl Default for ExperimentMetadata {
    fn default() -> Self {
        let now = iso_now();
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            experiment_id: ExperimentId::new("01J000000000000000000EXPMT1"),
            name: "beta-0.25-baseline".to_string(),
            description: Some("UCB1 with drift, baseline beta".to_string()),
            policy: "ucb1+drift".to_string(),
            ucb_beta: Some(0.25),
            drift_rho: Some(0.5),
            reliability_floor: Some(0.85),
            git_commit: Some("abc123def456".to_string()),
            started_at: now.clone(),
            ended_at: Some(now),
            status: "completed".to_string(),
            n_prompts: 50,
            n_mock_runs: 50,
            n_feedback: 48,
            n_recommendations: 50,
            tags: vec!["baseline".to_string(), "stage1".to_string()],
        }
    }
}

impl Validate for ExperimentMetadata {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("experiment_id", &self.experiment_id.0, &mut errors);
        require_non_empty("name", &self.name, &mut errors);
        require_non_empty("policy", &self.policy, &mut errors);
        require_non_empty("status", &self.status, &mut errors);

        if !self.status.trim().is_empty() && !ALLOWED_STATUSES.iter().any(|a| a == &self.status) {
            errors.push(format!(
                "status: must be one of {:?}, got {:?}",
                ALLOWED_STATUSES, self.status
            ));
        }

        if let Some(b) = self.ucb_beta {
            if b.is_nan() || b < 0.0 {
                errors.push(format!("ucb_beta: must be >= 0, got {b}"));
            }
        }
        if let Some(d) = self.drift_rho {
            if d.is_nan() || d < 0.0 {
                errors.push(format!("drift_rho: must be >= 0, got {d}"));
            }
        }
        if let Some(r) = self.reliability_floor {
            require_in_range("reliability_floor", r, 0.0, 1.0, &mut errors);
        }

        if (self.status == "completed" || self.status == "aborted") && self.ended_at.is_none() {
            errors.push(format!(
                "ended_at: must be Some when status == {:?}",
                self.status
            ));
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
        let e = ExperimentMetadata::default();
        assert!(e.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_name_violation() {
        let mut e = ExperimentMetadata::default();
        e.name = "   ".to_string();
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("name:")));
    }

    #[test]
    fn validate_policy_violation() {
        let mut e = ExperimentMetadata::default();
        e.policy = "".to_string();
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("policy:")));
    }

    #[test]
    fn validate_status_value_violation() {
        let mut e = ExperimentMetadata::default();
        e.status = "paused".to_string();
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("status:")));
    }

    #[test]
    fn validate_ucb_beta_violation() {
        let mut e = ExperimentMetadata::default();
        e.ucb_beta = Some(-0.1);
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("ucb_beta:")));
    }

    #[test]
    fn validate_drift_rho_violation() {
        let mut e = ExperimentMetadata::default();
        e.drift_rho = Some(-1.0);
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("drift_rho:")));
    }

    #[test]
    fn validate_reliability_floor_violation() {
        let mut e = ExperimentMetadata::default();
        e.reliability_floor = Some(1.2);
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("reliability_floor:")));
    }

    #[test]
    fn validate_completed_requires_ended_at() {
        let mut e = ExperimentMetadata::default();
        e.status = "completed".to_string();
        e.ended_at = None;
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("ended_at:")));
    }

    #[test]
    fn validate_aborted_requires_ended_at() {
        let mut e = ExperimentMetadata::default();
        e.status = "aborted".to_string();
        e.ended_at = None;
        let errs = e.validate().expect_err("expected violation");
        assert!(errs.iter().any(|err| err.starts_with("ended_at:")));
    }

    #[test]
    fn validate_running_allows_no_ended_at() {
        let mut e = ExperimentMetadata::default();
        e.status = "running".to_string();
        e.ended_at = None;
        assert!(e.validate().is_ok());
    }

    #[test]
    fn json_round_trip() {
        let e = ExperimentMetadata::default();
        let wire = serde_json::to_string(&e).expect("serialize");
        let back: ExperimentMetadata = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(e, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let e = ExperimentMetadata::default();
        let wire = serde_json::to_string(&e).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"experiment_id\"",
            "\"name\"",
            "\"description\"",
            "\"policy\"",
            "\"ucb_beta\"",
            "\"drift_rho\"",
            "\"reliability_floor\"",
            "\"git_commit\"",
            "\"started_at\"",
            "\"ended_at\"",
            "\"status\"",
            "\"n_prompts\"",
            "\"n_mock_runs\"",
            "\"n_feedback\"",
            "\"n_recommendations\"",
            "\"tags\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
