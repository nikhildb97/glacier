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

/// Allowed values for `ProviderModel::quality_tier` / `cost_tier` when `Some`.
pub const ALLOWED_TIERS: &[&str] = &["low", "medium", "high", "premium"];

/// Catalog entry for a single video-generation model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderModel {
    pub schema_version: String,
    pub model_id: ModelId,
    pub name: String,
    #[serde(alias = "provider_name")]
    pub provider: Option<String>,
    #[serde(alias = "average_cost")]
    pub base_cost: f64,
    #[serde(alias = "average_latency_ms")]
    pub base_latency_ms: f64,
    pub base_quality: f64,
    #[serde(alias = "reliability_score")]
    pub base_reliability: f64,
    pub supported_aspect_ratios: Vec<String>,
    pub supported_input_types: Vec<String>,
    pub status: String,
    pub registered_at: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub strengths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weaknesses: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_use_cases: Vec<String>,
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
            strengths: vec![],
            weaknesses: vec![],
            quality_tier: None,
            cost_tier: None,
            supported_use_cases: vec![],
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

        if let Some(qt) = &self.quality_tier {
            if !ALLOWED_TIERS.iter().any(|t| t == qt) {
                errors.push(format!(
                    "quality_tier: must be one of {:?}, got {:?}",
                    ALLOWED_TIERS, qt
                ));
            }
        }

        if let Some(ct) = &self.cost_tier {
            if !ALLOWED_TIERS.iter().any(|t| t == ct) {
                errors.push(format!(
                    "cost_tier: must be one of {:?}, got {:?}",
                    ALLOWED_TIERS, ct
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
    fn validate_quality_tier_violation() {
        let mut m = ProviderModel::default();
        m.quality_tier = Some("ultra".to_string());
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("quality_tier:")));
    }

    #[test]
    fn validate_cost_tier_violation() {
        let mut m = ProviderModel::default();
        m.cost_tier = Some("free".to_string());
        let errs = m.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("cost_tier:")));
    }

    #[test]
    fn json_round_trip() {
        let m = ProviderModel::default();
        let wire = serde_json::to_string(&m).expect("serialize");
        let back: ProviderModel = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(m, back);
    }

    #[test]
    fn json_round_trip_with_new_fields() {
        let mut m = ProviderModel::default();
        m.strengths = vec!["photorealism".to_string(), "motion fidelity".to_string()];
        m.weaknesses = vec!["high cost".to_string()];
        m.quality_tier = Some("high".to_string());
        m.cost_tier = Some("high".to_string());
        m.supported_use_cases = vec!["cinematic_scene".to_string(), "brand_campaign".to_string()];
        let wire = serde_json::to_string(&m).expect("serialize");
        let back: ProviderModel = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(m, back);
    }

    #[test]
    fn serde_alias_average_cost_parses() {
        let line = r#"{
            "schema_version":"v1",
            "model_id":"alias_test",
            "name":"Alias Test",
            "provider_name":"acme",
            "average_cost":42.5,
            "average_latency_ms":12345.0,
            "base_quality":8.0,
            "reliability_score":0.9,
            "supported_aspect_ratios":["9:16"],
            "supported_input_types":["text_to_video"],
            "status":"active",
            "registered_at":"2026-05-29T00:00:00.000Z"
        }"#;
        let m: ProviderModel = serde_json::from_str(line).expect("parse aliases");
        assert_eq!(m.provider.as_deref(), Some("acme"));
        assert_eq!(m.base_cost, 42.5);
        assert_eq!(m.base_latency_ms, 12345.0);
        assert_eq!(m.base_reliability, 0.9);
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

    #[test]
    fn existing_example_jsonl_still_parses() {
        let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf();
        let path = repo_root.join("data/glacier/models/example-provider-model.jsonl");
        let contents = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 3, "expected 3 example records");
        for (i, line) in lines.iter().enumerate() {
            let m: ProviderModel =
                serde_json::from_str(line).unwrap_or_else(|e| panic!("parse line {}: {e}", i + 1));
            m.validate()
                .unwrap_or_else(|v| panic!("validate line {}: {}", i + 1, v.join("; ")));
            // New fields default to empty / None when absent.
            assert!(m.strengths.is_empty());
            assert!(m.weaknesses.is_empty());
            assert!(m.quality_tier.is_none());
            assert!(m.cost_tier.is_none());
            assert!(m.supported_use_cases.is_empty());
        }
    }
}
