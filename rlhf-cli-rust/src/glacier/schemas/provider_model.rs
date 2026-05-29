//! [`ProviderModel`] is the canonical video-model catalog entry.
//!
//! Ports the `__base__` rows of `model_priors` (see
//! `rlhf-cli-rust/src/db.rs::SEED_GLACIER_MODEL_PRIORS`) into a typed JSONL
//! contract so the catalog can be diffed, validated, and shipped independently
//! of the live SQLite seed. New providers register a row here first; the seed
//! is the runtime mirror.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, ModelId, Validate, CURRENT_SCHEMA_VERSION,
};

/// Allowed values for `ProviderModel::status`. Transitions:
/// `experimental → active → retired`.
pub const ALLOWED_STATUSES: &[&str] = &["active", "experimental", "retired"];

/// Catalog entry for a single video-generation model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderModel {
    pub schema_version: String,
    pub model_id: ModelId,
    pub name: String,
    pub provider: Option<String>,
    pub base_cost: f64,
    pub base_latency_ms: f64,
    pub base_quality: f64,
    pub base_reliability: f64,
    pub supported_aspect_ratios: Vec<String>,
    pub supported_input_types: Vec<String>,
    pub status: String,
    pub registered_at: String,
}

impl Default for ProviderModel {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            model_id: ModelId::new("fal_kling_video"),
            name: "Kling Video 1".to_string(),
            provider: Some("fal".to_string()),
            base_cost: 72.0,
            base_latency_ms: 90_000.0,
            base_quality: 8.7,
            base_reliability: 0.94,
            supported_aspect_ratios: vec![
                "9:16".to_string(),
                "16:9".to_string(),
                "1:1".to_string(),
            ],
            supported_input_types: vec!["text_to_video".to_string()],
            status: "active".to_string(),
            registered_at: iso_now(),
        }
    }
}

impl Validate for ProviderModel {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("model_id", &self.model_id.0, &mut errors);
        require_non_empty("name", &self.name, &mut errors);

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

        if !ALLOWED_STATUSES.iter().any(|s| *s == self.status) {
            errors.push(format!(
                "status: must be one of {:?}, got {:?}",
                ALLOWED_STATUSES, self.status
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
        let m = ProviderModel::default();
        assert!(m.validate().is_ok());
    }

    #[test]
    fn validate_model_id_violation() {
        let mut m = ProviderModel::default();
        m.model_id = ModelId::new("");
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("model_id:")));
    }

    #[test]
    fn validate_name_violation() {
        let mut m = ProviderModel::default();
        m.name = "   ".to_string();
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("name:")));
    }

    #[test]
    fn validate_base_cost_violation() {
        let mut m = ProviderModel::default();
        m.base_cost = -1.0;
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("base_cost:")));
    }

    #[test]
    fn validate_base_latency_violation() {
        let mut m = ProviderModel::default();
        m.base_latency_ms = -10.0;
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("base_latency_ms:")));
    }

    #[test]
    fn validate_base_quality_violation() {
        let mut m = ProviderModel::default();
        m.base_quality = 11.0;
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("base_quality:")));
    }

    #[test]
    fn validate_base_reliability_violation() {
        let mut m = ProviderModel::default();
        m.base_reliability = 1.5;
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("base_reliability:")));
    }

    #[test]
    fn validate_status_violation() {
        let mut m = ProviderModel::default();
        m.status = "draft".to_string();
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("status:")));
    }

    #[test]
    fn json_round_trip() {
        let m = ProviderModel::default();
        let wire = serde_json::to_string(&m).expect("serialize");
        let back: ProviderModel = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(m, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let m = ProviderModel::default();
        let wire = serde_json::to_string(&m).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"model_id\"",
            "\"name\"",
            "\"provider\"",
            "\"base_cost\"",
            "\"base_latency_ms\"",
            "\"base_quality\"",
            "\"base_reliability\"",
            "\"supported_aspect_ratios\"",
            "\"supported_input_types\"",
            "\"status\"",
            "\"registered_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
