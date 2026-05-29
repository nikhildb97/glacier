//! [`SftExample`] is one supervised-fine-tuning row produced by Glacier's
//! Phase 2 RLHF bridge. The wire shape is JSONL on disk; the file is written
//! by `glacier export-sft` (Step B1) from `OperatorFeedback` rows that pass
//! the score threshold, joined back to the originating `GenerationRun` and
//! `VideoPrompt` for lineage.
//!
//! Every SFT row preserves provenance via the optional `source_run_id` and
//! `source_feedback_id` fields. Pre-flight training (`glacier train-sft`)
//! refuses to start when any row in the dataset fails [`SftExample::validate`].

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_non_empty, FeedbackId, ModelId, RunId, SftId, Validate, CURRENT_SCHEMA_VERSION,
};

/// Nested ideal-response payload — the trainer-visible "answer" that the
/// model is being supervised toward. Capturing the routing decision (chosen
/// model + fallback + expected cost/latency) gives the SFT objective a
/// richer label than a free-text response alone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SftIdealResponse {
    pub chosen_model: ModelId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_model: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_cost: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_latency_ms: Option<f64>,
    pub rationale: String,
}

impl Default for SftIdealResponse {
    fn default() -> Self {
        Self {
            chosen_model: ModelId::new("veo-3"),
            fallback_model: Some(ModelId::new("sora-1")),
            expected_cost: Some(0.12),
            expected_latency_ms: Some(85_000.0),
            rationale: "premium cinematic tier, sub-90s latency target".to_string(),
        }
    }
}

/// One SFT training example. `sft_id` is the stable record id; lineage flows
/// back through `source_run_id` and `source_feedback_id` whenever the row
/// originated from a real run + operator review (the common case).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SftExample {
    pub schema_version: String,
    pub sft_id: SftId,
    pub prompt: String,
    pub ideal_response: SftIdealResponse,
    pub use_case: String,
    pub reasoning_summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_run_id: Option<RunId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_feedback_id: Option<FeedbackId>,
    pub created_at: String,
}

impl Default for SftExample {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            sft_id: SftId::new("01J000000000000000000SFT001"),
            prompt: "A drone flyover of a glacier at golden hour".to_string(),
            ideal_response: SftIdealResponse::default(),
            use_case: "cinematic".to_string(),
            reasoning_summary:
                "premium cinematic intent with golden-hour lighting → veo-3 chosen, sora-1 fallback"
                    .to_string(),
            source_run_id: Some(RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2")),
            source_feedback_id: Some(FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1")),
            created_at: iso_now(),
        }
    }
}

impl Validate for SftExample {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("sft_id", &self.sft_id.0, &mut errors);
        require_non_empty("prompt", &self.prompt, &mut errors);
        require_non_empty("use_case", &self.use_case, &mut errors);
        require_non_empty("reasoning_summary", &self.reasoning_summary, &mut errors);
        require_non_empty(
            "ideal_response.rationale",
            &self.ideal_response.rationale,
            &mut errors,
        );
        require_non_empty(
            "ideal_response.chosen_model",
            &self.ideal_response.chosen_model.0,
            &mut errors,
        );

        if let Some(cost) = self.ideal_response.expected_cost {
            if cost.is_nan() || cost < 0.0 {
                errors.push(format!(
                    "ideal_response.expected_cost: must be >= 0, got {cost}"
                ));
            }
        }
        if let Some(latency) = self.ideal_response.expected_latency_ms {
            if latency.is_nan() || latency < 0.0 {
                errors.push(format!(
                    "ideal_response.expected_latency_ms: must be >= 0, got {latency}"
                ));
            }
        }

        if let Some(fallback) = &self.ideal_response.fallback_model {
            if fallback == &self.ideal_response.chosen_model {
                errors.push(
                    "ideal_response.fallback_model: must differ from chosen_model".to_string(),
                );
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
        let ex = SftExample::default();
        assert!(ex.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_blank_rationale_violation() {
        let mut ex = SftExample::default();
        ex.ideal_response.rationale = "   ".to_string();
        let errs = ex.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("ideal_response.rationale:")));
    }

    #[test]
    fn validate_chosen_equals_fallback_violation() {
        let mut ex = SftExample::default();
        ex.ideal_response.fallback_model = Some(ex.ideal_response.chosen_model.clone());
        let errs = ex.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("ideal_response.fallback_model:")));
    }

    #[test]
    fn validate_negative_cost_violation() {
        let mut ex = SftExample::default();
        ex.ideal_response.expected_cost = Some(-0.01);
        let errs = ex.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("ideal_response.expected_cost:")));
    }

    #[test]
    fn validate_negative_latency_violation() {
        let mut ex = SftExample::default();
        ex.ideal_response.expected_latency_ms = Some(-1.0);
        let errs = ex.validate().expect_err("expected violation");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("ideal_response.expected_latency_ms:")));
    }

    #[test]
    fn validate_blank_prompt_and_use_case() {
        let mut ex = SftExample::default();
        ex.prompt = "".to_string();
        ex.use_case = "".to_string();
        ex.reasoning_summary = "".to_string();
        let errs = ex.validate().expect_err("expected violations");
        assert!(errs.iter().any(|e| e.starts_with("prompt:")));
        assert!(errs.iter().any(|e| e.starts_with("use_case:")));
        assert!(errs.iter().any(|e| e.starts_with("reasoning_summary:")));
    }

    #[test]
    fn json_round_trip() {
        let ex = SftExample::default();
        let wire = serde_json::to_string(&ex).expect("serialize");
        let back: SftExample = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(ex, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let ex = SftExample::default();
        let wire = serde_json::to_string(&ex).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"sft_id\"",
            "\"prompt\"",
            "\"ideal_response\"",
            "\"use_case\"",
            "\"reasoning_summary\"",
            "\"source_run_id\"",
            "\"source_feedback_id\"",
            "\"created_at\"",
            "\"chosen_model\"",
            "\"fallback_model\"",
            "\"expected_cost\"",
            "\"expected_latency_ms\"",
            "\"rationale\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
