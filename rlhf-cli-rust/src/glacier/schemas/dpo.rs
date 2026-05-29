//! [`DpoExample`] is one DPO (Direct Preference Optimization) preference pair
//! produced by Glacier's Phase 2 RLHF bridge. JSONL on disk, written by
//! `glacier export-dpo` (Step B2) by joining `UserFeedback` rows that carry
//! both `preferred_model_id` and `rejected_model_id` against the originating
//! `GenerationRun` and `VideoPrompt` for lineage.
//!
//! Each row preserves provenance via the optional `source_user_feedback_id`
//! field so a downstream `train-dpo` run can be traced back to the human
//! preference that produced it.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_non_empty, DpoId, FeedbackId, ModelId, Validate, CURRENT_SCHEMA_VERSION,
};

/// One DPO preference pair. `chosen_*` is the human-preferred side; `rejected_*`
/// is the explicitly worse side. `label_reason` is the short free-text capture
/// of *why* this preference was recorded — kept distinct from the per-side
/// route explanations so a reviewer can audit "what did we learn?" without
/// re-reading both explanations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DpoExample {
    pub schema_version: String,
    pub dpo_id: DpoId,
    pub prompt: String,
    pub chosen_model_id: ModelId,
    pub rejected_model_id: ModelId,
    pub chosen_route_explanation: String,
    pub rejected_route_explanation: String,
    pub label_reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_case: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_user_feedback_id: Option<FeedbackId>,
    pub created_at: String,
}

impl Default for DpoExample {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            dpo_id: DpoId::new("01J000000000000000000DPO001"),
            prompt: "A drone flyover of a glacier at golden hour".to_string(),
            chosen_model_id: ModelId::new("veo-3"),
            rejected_model_id: ModelId::new("pika-1"),
            chosen_route_explanation:
                "premium cinematic tier, golden-hour lighting → veo-3 best fit".to_string(),
            rejected_route_explanation:
                "pika-1 prioritized speed over cinematic quality on this prompt".to_string(),
            label_reason: "reviewer preferred premium cinematic over fast turnaround".to_string(),
            use_case: Some("cinematic".to_string()),
            source_user_feedback_id: Some(FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1")),
            created_at: iso_now(),
        }
    }
}

impl Validate for DpoExample {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        require_non_empty("dpo_id", &self.dpo_id.0, &mut errors);
        require_non_empty("prompt", &self.prompt, &mut errors);
        require_non_empty("chosen_model_id", &self.chosen_model_id.0, &mut errors);
        require_non_empty("rejected_model_id", &self.rejected_model_id.0, &mut errors);
        require_non_empty(
            "chosen_route_explanation",
            &self.chosen_route_explanation,
            &mut errors,
        );
        require_non_empty(
            "rejected_route_explanation",
            &self.rejected_route_explanation,
            &mut errors,
        );
        require_non_empty("label_reason", &self.label_reason, &mut errors);

        if self.chosen_model_id == self.rejected_model_id {
            errors.push("chosen_model_id: must differ from rejected_model_id".to_string());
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
        let ex = DpoExample::default();
        assert!(ex.validate().is_ok(), "default should validate");
    }

    #[test]
    fn validate_chosen_equals_rejected_violation() {
        let mut ex = DpoExample::default();
        ex.rejected_model_id = ex.chosen_model_id.clone();
        let errs = ex.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("chosen_model_id:")));
    }

    #[test]
    fn validate_blank_prompt_violation() {
        let mut ex = DpoExample::default();
        ex.prompt = "".to_string();
        let errs = ex.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("prompt:")));
    }

    #[test]
    fn validate_blank_explanations_violation() {
        let mut ex = DpoExample::default();
        ex.chosen_route_explanation = "   ".to_string();
        ex.rejected_route_explanation = "".to_string();
        let errs = ex.validate().expect_err("expected violations");
        assert!(errs
            .iter()
            .any(|e| e.starts_with("chosen_route_explanation:")));
        assert!(errs
            .iter()
            .any(|e| e.starts_with("rejected_route_explanation:")));
    }

    #[test]
    fn validate_blank_label_reason_violation() {
        let mut ex = DpoExample::default();
        ex.label_reason = "".to_string();
        let errs = ex.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("label_reason:")));
    }

    #[test]
    fn json_round_trip() {
        let ex = DpoExample::default();
        let wire = serde_json::to_string(&ex).expect("serialize");
        let back: DpoExample = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(ex, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let ex = DpoExample::default();
        let wire = serde_json::to_string(&ex).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"dpo_id\"",
            "\"prompt\"",
            "\"chosen_model_id\"",
            "\"rejected_model_id\"",
            "\"chosen_route_explanation\"",
            "\"rejected_route_explanation\"",
            "\"label_reason\"",
            "\"use_case\"",
            "\"source_user_feedback_id\"",
            "\"created_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }
}
