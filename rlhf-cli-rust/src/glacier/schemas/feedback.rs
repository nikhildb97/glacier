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
    iso_now, require_in_range, require_non_empty, FeedbackId, RunId, Validate,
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
    pub rlhf_comment: Option<String>,
    pub rlhf_score: Option<f64>,
    pub thumbs: Option<String>,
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

        // A feedback row with no signal at all is malformed.
        if self.rating.is_none() && self.rlhf_comment.is_none() && self.thumbs.is_none() {
            errors.push("rating|rlhf_comment|thumbs: at least one signal must be Some".to_string());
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
    pub note: Option<String>,
    pub override_reward: Option<f64>,
    pub mark_as_ideal: bool,
    pub policy_violation: bool,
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
        assert!(errs
            .iter()
            .any(|e| e.starts_with("rating|rlhf_comment|thumbs:")));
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
}
