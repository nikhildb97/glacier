//! Feedback contracts for Glacier RLHF.
//!
//! Two sibling structs live here because they are wire-distinct but share the
//! same FK target (`run_id`) and the same JSONL directory layout:
//!
//! * [`UserFeedback`] mirrors the end-user feedback path — the `feedback`
//!   SQLite rows produced from `/web`, `/cli`, and `/smoke` ingest. It carries
//!   star ratings, free-text comments, the deterministic `rlhf_score` parsed
//!   out of the comment, and a thumbs up/down binary signal.
//! * [`OperatorFeedback`] is the internal reviewer signal: a logged-in
//!   operator marks a run as ideal, flags a policy violation, or manually
//!   overrides the computed reward. It is never produced by end users.
//!
//! Distinguishing the two by struct type at compile time prevents an operator
//! `policy_violation=true` flag from accidentally being read as a 5-star
//! rating, and vice versa.

use serde::{Deserialize, Serialize};

use super::{
    iso_now, require_in_range, require_non_empty, FeedbackId, ModelId, RunId, Validate,
    CURRENT_SCHEMA_VERSION,
};

/// Allowed thumbs values on [`UserFeedback`].
pub const ALLOWED_THUMBS: &[&str] = &["up", "down"];

/// Allowed `category` values on [`OperatorFeedback`]. Ported from the failure
/// taxonomy in CLAUDE.md ("labels carry reviewer intent, not just preferences").
pub const ALLOWED_OPERATOR_CATEGORIES: &[&str] = &[
    "hallucination",
    "off_topic",
    "safety",
    "tone",
    "format",
    "instruction_follow",
    "other",
];

// ---------------------------------------------------------------------------
// UserFeedback
// ---------------------------------------------------------------------------

/// End-user reaction to a generated video. JSONL on disk, one record per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserFeedback {
    pub schema_version: String,
    pub feedback_id: FeedbackId,
    pub run_id: RunId,
    pub rating: Option<u8>,
    #[serde(alias = "comment")]
    pub rlhf_comment: Option<String>,
    pub rlhf_score: Option<f64>,
    pub thumbs: Option<String>,
    /// Boolean mirror of `thumbs`. When set alongside `thumbs`, the two must
    /// agree: `Some(true)` ↔ `"up"`, `Some(false)` ↔ `"down"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbs_up: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_model_id: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected_model_id: Option<ModelId>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quality_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failure_tags: Vec<String>,
    pub source: String,
    pub created_at: String,
}

impl Default for UserFeedback {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            feedback_id: FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1"),
            run_id: RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            rating: Some(5),
            rlhf_comment: Some("loved the lighting".to_string()),
            rlhf_score: Some(0.9),
            thumbs: Some("up".to_string()),
            thumbs_up: None,
            preferred_model_id: None,
            rejected_model_id: None,
            quality_tags: Vec::new(),
            failure_tags: Vec::new(),
            source: "web".to_string(),
            created_at: iso_now(),
        }
    }
}

impl Validate for UserFeedback {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if self.run_id.0.len() != 26 {
            errors.push(format!(
                "run_id: must be 26-char ULID, got len {}",
                self.run_id.0.len()
            ));
        }

        // A feedback row with no signal at all is malformed. The signal set
        // expanded in v1.1: any of rating / comment / thumbs (string or bool)
        // / preferred or rejected model id / non-empty tag lists qualifies.
        let any_signal = self.rating.is_some()
            || self.rlhf_comment.is_some()
            || self.thumbs.is_some()
            || self.thumbs_up.is_some()
            || self.preferred_model_id.is_some()
            || self.rejected_model_id.is_some()
            || !self.quality_tags.is_empty()
            || !self.failure_tags.is_empty();
        if !any_signal {
            errors.push(
                "rating|rlhf_comment|thumbs|thumbs_up|preferred_model_id|rejected_model_id|quality_tags|failure_tags: at least one signal must be Some"
                    .to_string(),
            );
        }

        if let Some(r) = self.rating {
            if !(1..=5).contains(&r) {
                errors.push(format!("rating: must be in 1..=5, got {r}"));
            }
        }

        if let Some(s) = self.rlhf_score {
            require_in_range("rlhf_score", s, 0.0, 1.0, &mut errors);
        }

        if let Some(t) = &self.thumbs {
            if !ALLOWED_THUMBS.iter().any(|a| a == t) {
                errors.push(format!(
                    "thumbs: must be one of {:?}, got {t:?}",
                    ALLOWED_THUMBS
                ));
            }
        }

        // Cross-field consistency: if both forms of thumbs are set, they must
        // agree. ("up" ↔ Some(true), "down" ↔ Some(false))
        if let (Some(t), Some(b)) = (self.thumbs.as_deref(), self.thumbs_up) {
            let agrees = matches!((t, b), ("up", true) | ("down", false));
            if !agrees {
                errors.push(format!(
                    "thumbs_up: disagrees with thumbs (thumbs={t:?}, thumbs_up={b})"
                ));
            }
        }

        if let (Some(p), Some(r)) = (&self.preferred_model_id, &self.rejected_model_id) {
            if p == r {
                errors.push(format!(
                    "rejected_model_id: must differ from preferred_model_id, both are {:?}",
                    p.as_str()
                ));
            }
        }

        require_non_empty("source", &self.source, &mut errors);

        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

// ---------------------------------------------------------------------------
// OperatorFeedback
// ---------------------------------------------------------------------------

/// Internal reviewer signal for a generation run. JSONL on disk, one per line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OperatorFeedback {
    pub schema_version: String,
    pub feedback_id: FeedbackId,
    pub run_id: RunId,
    pub operator_id: String,
    pub category: Option<String>,
    #[serde(alias = "notes")]
    pub note: Option<String>,
    pub override_reward: Option<f64>,
    pub mark_as_ideal: bool,
    pub policy_violation: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_adherence_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visual_quality_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motion_quality_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand_safety_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realism_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_acceptability_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_acceptability_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_for_training: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved_for_eval: Option<bool>,
    pub created_at: String,
}

impl Default for OperatorFeedback {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            feedback_id: FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1O1"),
            run_id: RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            operator_id: "reviewer_alice".to_string(),
            category: Some("other".to_string()),
            note: Some("baseline reviewer note".to_string()),
            override_reward: None,
            mark_as_ideal: false,
            policy_violation: false,
            prompt_adherence_score: None,
            visual_quality_score: None,
            motion_quality_score: None,
            brand_safety_score: None,
            realism_score: None,
            cost_acceptability_score: None,
            latency_acceptability_score: None,
            approved_for_training: None,
            approved_for_eval: None,
            created_at: iso_now(),
        }
    }
}

impl Validate for OperatorFeedback {
    fn validate(&self) -> Result<(), Vec<String>> {
        let mut errors = Vec::new();

        if self.run_id.0.len() != 26 {
            errors.push(format!(
                "run_id: must be 26-char ULID, got len {}",
                self.run_id.0.len()
            ));
        }

        require_non_empty("operator_id", &self.operator_id, &mut errors);

        if let Some(c) = &self.category {
            if !ALLOWED_OPERATOR_CATEGORIES.iter().any(|a| a == c) {
                errors.push(format!(
                    "category: must be one of {:?}, got {c:?}",
                    ALLOWED_OPERATOR_CATEGORIES
                ));
            }
        }

        if let Some(o) = self.override_reward {
            require_in_range("override_reward", o, 0.0, 1.0, &mut errors);
        }

        // Per-axis quality scores, each in [0, 1] when present.
        for (name, val) in [
            ("prompt_adherence_score", self.prompt_adherence_score),
            ("visual_quality_score", self.visual_quality_score),
            ("motion_quality_score", self.motion_quality_score),
            ("brand_safety_score", self.brand_safety_score),
            ("realism_score", self.realism_score),
            ("cost_acceptability_score", self.cost_acceptability_score),
            (
                "latency_acceptability_score",
                self.latency_acceptability_score,
            ),
        ] {
            if let Some(v) = val {
                require_in_range(name, v, 0.0, 1.0, &mut errors);
            }
        }

        // "At least one signal" rule: any score Some, note non-empty, category
        // Some, mark_as_ideal true, policy_violation true, override_reward Some,
        // approved_for_training/eval Some.
        let note_non_empty = self
            .note
            .as_ref()
            .map(|n| !n.trim().is_empty())
            .unwrap_or(false);
        let any_score = self.prompt_adherence_score.is_some()
            || self.visual_quality_score.is_some()
            || self.motion_quality_score.is_some()
            || self.brand_safety_score.is_some()
            || self.realism_score.is_some()
            || self.cost_acceptability_score.is_some()
            || self.latency_acceptability_score.is_some();
        let any_signal = any_score
            || note_non_empty
            || self.category.is_some()
            || self.mark_as_ideal
            || self.policy_violation
            || self.override_reward.is_some()
            || self.approved_for_training.is_some()
            || self.approved_for_eval.is_some();
        if !any_signal {
            errors.push(
                "category|note|scores|mark_as_ideal|policy_violation|override_reward|approved_for_training|approved_for_eval: at least one signal must be present"
                    .to_string(),
            );
        }

        if self.policy_violation {
            match &self.note {
                Some(n) if !n.trim().is_empty() => {}
                _ => errors
                    .push("note: must be set and non-empty when policy_violation=true".to_string()),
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

    // ---- UserFeedback -----------------------------------------------------

    #[test]
    fn validate_default_is_ok() {
        let u = UserFeedback::default();
        assert!(
            u.validate().is_ok(),
            "default user feedback should validate"
        );

        let o = OperatorFeedback::default();
        assert!(
            o.validate().is_ok(),
            "default operator feedback should validate"
        );
    }

    #[test]
    fn validate_run_id_violation() {
        let mut u = UserFeedback::default();
        u.run_id = RunId::new("too-short");
        let errs = u.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("run_id:")));
    }

    #[test]
    fn validate_no_signal_violation() {
        let mut u = UserFeedback::default();
        u.rating = None;
        u.rlhf_comment = None;
        u.thumbs = None;
        let errs = u.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("rating|rlhf_comment|")));
    }

    #[test]
    fn validate_rating_violation() {
        let mut u = UserFeedback::default();
        u.rating = Some(0);
        let errs = u.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("rating:")));

        let mut u2 = UserFeedback::default();
        u2.rating = Some(6);
        let errs2 = u2.validate().expect_err("expected violation");
        assert!(errs2.iter().any(|e| e.starts_with("rating:")));
    }

    #[test]
    fn validate_rlhf_score_violation() {
        let mut u = UserFeedback::default();
        u.rlhf_score = Some(1.5);
        let errs = u.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("rlhf_score:")));
    }

    #[test]
    fn validate_thumbs_violation() {
        let mut u = UserFeedback::default();
        u.thumbs = Some("sideways".to_string());
        let errs = u.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("thumbs:")));
    }

    #[test]
    fn validate_source_violation() {
        let mut u = UserFeedback::default();
        u.source = "   ".to_string();
        let errs = u.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("source:")));
    }

    #[test]
    fn json_round_trip() {
        let u = UserFeedback::default();
        let wire = serde_json::to_string(&u).expect("serialize");
        let back: UserFeedback = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(u, back);

        let o = OperatorFeedback::default();
        let wire = serde_json::to_string(&o).expect("serialize");
        let back: OperatorFeedback = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(o, back);
    }

    #[test]
    fn json_keys_are_snake_case() {
        let u = UserFeedback::default();
        let wire = serde_json::to_string(&u).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"feedback_id\"",
            "\"run_id\"",
            "\"rating\"",
            "\"rlhf_comment\"",
            "\"rlhf_score\"",
            "\"thumbs\"",
            "\"source\"",
            "\"created_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }

        let o = OperatorFeedback::default();
        let wire = serde_json::to_string(&o).expect("serialize");
        for key in [
            "\"schema_version\"",
            "\"feedback_id\"",
            "\"run_id\"",
            "\"operator_id\"",
            "\"category\"",
            "\"note\"",
            "\"override_reward\"",
            "\"mark_as_ideal\"",
            "\"policy_violation\"",
            "\"created_at\"",
        ] {
            assert!(wire.contains(key), "missing snake_case key {key} in {wire}");
        }
    }

    // ---- OperatorFeedback -------------------------------------------------

    #[test]
    fn validate_operator_id_violation() {
        let mut o = OperatorFeedback::default();
        o.operator_id = "   ".to_string();
        let errs = o.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("operator_id:")));
    }

    #[test]
    fn validate_category_violation() {
        let mut o = OperatorFeedback::default();
        o.category = Some("vibes".to_string());
        let errs = o.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("category:")));
    }

    #[test]
    fn validate_override_reward_violation() {
        let mut o = OperatorFeedback::default();
        o.override_reward = Some(2.0);
        let errs = o.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("override_reward:")));
    }

    #[test]
    fn validate_policy_violation_requires_note() {
        let mut o = OperatorFeedback::default();
        o.policy_violation = true;
        o.note = None;
        let errs = o.validate().expect_err("expected violation");
        assert!(errs.iter().any(|e| e.starts_with("note:")));

        let mut ok = OperatorFeedback::default();
        ok.policy_violation = true;
        ok.note = Some("explicit policy fail explanation".to_string());
        assert!(ok.validate().is_ok());
    }

    // ---- v1.1 additive-field tests ---------------------------------------

    #[test]
    fn user_feedback_thumbs_string_and_bool_agree_round_trip() {
        let mut u = UserFeedback::default();
        u.thumbs = Some("up".to_string());
        u.thumbs_up = Some(true);
        assert!(u.validate().is_ok(), "up+true should validate");
        let wire = serde_json::to_string(&u).expect("serialize");
        let back: UserFeedback = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(u, back);

        let mut d = UserFeedback::default();
        d.thumbs = Some("down".to_string());
        d.thumbs_up = Some(false);
        d.rating = None;
        d.rlhf_comment = None;
        assert!(d.validate().is_ok(), "down+false should validate");
    }

    #[test]
    fn user_feedback_thumbs_mismatch_rejected() {
        let mut u = UserFeedback::default();
        u.thumbs = Some("up".to_string());
        u.thumbs_up = Some(false);
        let errs = u.validate().expect_err("expected mismatch");
        assert!(
            errs.iter().any(|e| e.starts_with("thumbs_up:")),
            "expected thumbs_up disagreement, got {errs:?}"
        );
    }

    #[test]
    fn user_feedback_preferred_equals_rejected_rejected() {
        let mut u = UserFeedback::default();
        u.preferred_model_id = Some(ModelId::new("runway_gen3_style"));
        u.rejected_model_id = Some(ModelId::new("runway_gen3_style"));
        let errs = u.validate().expect_err("expected equality violation");
        assert!(
            errs.iter().any(|e| e.starts_with("rejected_model_id:")),
            "expected rejected_model_id error, got {errs:?}"
        );
    }

    #[test]
    fn user_feedback_quality_failure_tags_round_trip() {
        let mut u = UserFeedback::default();
        u.rating = None;
        u.rlhf_comment = None;
        u.thumbs = None;
        u.quality_tags = vec!["sharp".to_string(), "on-brand".to_string()];
        u.failure_tags = vec!["audio-clip".to_string()];
        assert!(u.validate().is_ok(), "tag-only signal should validate");
        let wire = serde_json::to_string(&u).expect("serialize");
        assert!(wire.contains("quality_tags"));
        assert!(wire.contains("failure_tags"));
        let back: UserFeedback = serde_json::from_str(&wire).expect("deserialize");
        assert_eq!(u, back);
    }

    #[test]
    fn user_feedback_existing_example_jsonl_still_parses() {
        // Pre-v1.1 JSONL lines (no thumbs_up / tags / preferred_*) must still
        // parse cleanly thanks to #[serde(default)] on the new fields.
        let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf();
        let path = repo_root.join("data/glacier/feedback/example-user-feedback.jsonl");
        let text = std::fs::read_to_string(&path).expect("read example");
        let mut count = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let r: UserFeedback = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("legacy line failed to parse: {e}; line={line}"));
            r.validate().unwrap_or_else(|v| {
                panic!("legacy line failed to validate: {}", v.join("; "));
            });
            count += 1;
        }
        assert!(count > 0, "expected at least one example record");
    }

    #[test]
    fn user_feedback_comment_alias_parses() {
        // `comment` is a serde alias for `rlhf_comment` so older callers work.
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            "rating":null,
            "comment":"loved the lighting",
            "rlhf_score":null,
            "thumbs":null,
            "source":"web",
            "created_at":"2026-05-21T12:01:00.000Z"
        }"#;
        let r: UserFeedback = serde_json::from_str(line).expect("alias parses");
        assert_eq!(r.rlhf_comment.as_deref(), Some("loved the lighting"));
    }

    #[test]
    fn operator_feedback_score_out_of_range_rejected() {
        let mut o = OperatorFeedback::default();
        o.visual_quality_score = Some(1.5);
        let errs = o.validate().expect_err("expected range violation");
        assert!(
            errs.iter().any(|e| e.starts_with("visual_quality_score:")),
            "expected visual_quality_score error, got {errs:?}"
        );

        let mut o2 = OperatorFeedback::default();
        o2.realism_score = Some(-0.1);
        let errs2 = o2.validate().expect_err("expected range violation");
        assert!(errs2.iter().any(|e| e.starts_with("realism_score:")));
    }

    #[test]
    fn operator_feedback_notes_alias_parses() {
        let line = r#"{
            "schema_version":"v1",
            "feedback_id":"01HZX2Y3K4M5N6P7Q8R9S0T1O1",
            "run_id":"01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            "operator_id":"reviewer_alice",
            "category":null,
            "notes":"plural-form notes spelling",
            "override_reward":null,
            "mark_as_ideal":true,
            "policy_violation":false,
            "created_at":"2026-05-21T12:02:00.000Z"
        }"#;
        let r: OperatorFeedback = serde_json::from_str(line).expect("alias parses");
        assert_eq!(r.note.as_deref(), Some("plural-form notes spelling"));
        assert!(r.validate().is_ok());
    }

    #[test]
    fn operator_feedback_existing_example_jsonl_still_parses() {
        let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf();
        let path = repo_root.join("data/glacier/feedback/example-operator-feedback.jsonl");
        let text = std::fs::read_to_string(&path).expect("read example");
        let mut count = 0;
        for line in text.lines().filter(|l| !l.trim().is_empty()) {
            let r: OperatorFeedback = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("legacy line failed to parse: {e}; line={line}"));
            r.validate().unwrap_or_else(|v| {
                panic!("legacy line failed to validate: {}", v.join("; "));
            });
            count += 1;
        }
        assert!(count > 0, "expected at least one example record");
    }
}
