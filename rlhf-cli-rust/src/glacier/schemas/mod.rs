//! Canonical schema layer for Glacier's video-routing RLHF pipeline.
//!
//! Wire format is JSONL on disk (one record per line), SQLite is the runtime
//! mirror, and the structs in this module are the Rust contract between them.
//! Each public schema struct under this module implements [`Validate`]; the
//! returned error vector is one human-readable string per failed field, ordered
//! top-to-bottom as the fields appear in the struct definition.
//!
//! ID newtypes (`PromptId`, `RunId`, ...) are `#[serde(transparent)]` so they
//! serialize as bare JSON strings; in Rust they give us per-ID type safety so
//! a `RunId` can never be mistakenly passed where a `PromptId` is expected.
//!
//! The individual schema modules (`video_prompt`, `provider_model`, ...) land
//! in Steps B1-B3; their `pub mod` lines below are intentionally commented out
//! until the corresponding files exist.

use chrono::SecondsFormat;
use serde::{Deserialize, Serialize};

pub mod dpo;
pub mod eval;
pub mod experiment;
pub mod feedback;
pub mod generation_run;
pub mod provider_model;
pub mod recommendation;
pub mod reward;
pub mod routing;
pub mod sft;
pub mod video_prompt;

/// Schema version embedded in every record's `schema_version` field by default.
///
/// Bump this only on a wire-incompatible change; additive fields keep the same
/// version and use `#[serde(default)]` on the new field.
pub const CURRENT_SCHEMA_VERSION: &str = "v1";

/// Validation contract for every public schema struct in this module.
///
/// Implementations return `Ok(())` for a valid record or `Err(violations)`
/// where each entry is a human-readable per-field error in struct-declaration
/// order. Callers (validation CLI, ingest paths, training pre-flight) treat a
/// non-empty error vec as a hard block.
pub trait Validate {
    fn validate(&self) -> Result<(), Vec<String>>;
}

/// Push a violation if `value` is empty after trimming. Use for required
/// string fields.
pub fn require_non_empty(field: &str, value: &str, errors: &mut Vec<String>) {
    if value.trim().is_empty() {
        errors.push(format!("{field}: must not be empty"));
    }
}

/// Push a violation if `value` is NaN or outside the inclusive `[min, max]`
/// range. Use for bounded floats like rewards, confidences, scores.
pub fn require_in_range(field: &str, value: f64, min: f64, max: f64, errors: &mut Vec<String>) {
    if value.is_nan() {
        errors.push(format!("{field}: must not be NaN"));
        return;
    }
    if value < min || value > max {
        errors.push(format!(
            "{field}: must be in range [{min}, {max}], got {value}"
        ));
    }
}

/// RFC 3339 / ISO-8601 UTC timestamp with millisecond precision.
///
/// Matches the convention in `rlhf/workers/common.py::iso_now` so events
/// written by Python workers and records written by Rust handlers sort
/// lexicographically.
pub fn iso_now() -> String {
    chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Declarative macro to define a `#[serde(transparent)]` newtype wrapper
/// around a `String` ID. Keeps the JSON wire format as a bare string while
/// giving each ID kind its own Rust type.
macro_rules! id_newtype {
    ($name:ident) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(s: impl Into<String>) -> Self {
                Self(s.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(s: String) -> Self {
                Self(s)
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_newtype!(PromptId);
id_newtype!(RunId);
id_newtype!(SftId);
id_newtype!(DpoId);
id_newtype!(ModelId);
id_newtype!(FeedbackId);
id_newtype!(RewardId);
id_newtype!(RecommendationId);
id_newtype!(EvalId);
id_newtype!(ExperimentId);

#[cfg(test)]
mod tests {
    use super::*;

    /// Tiny inline stub to exercise the `Validate` trait round-trip.
    struct StubRecord {
        name: String,
        score: f64,
    }

    impl Validate for StubRecord {
        fn validate(&self) -> Result<(), Vec<String>> {
            let mut errors = Vec::new();
            require_non_empty("name", &self.name, &mut errors);
            require_in_range("score", self.score, 0.0, 1.0, &mut errors);
            if errors.is_empty() {
                Ok(())
            } else {
                Err(errors)
            }
        }
    }

    #[test]
    fn validate_trait_ok_and_err() {
        let good = StubRecord {
            name: "ok".to_string(),
            score: 0.5,
        };
        assert!(good.validate().is_ok());

        let bad = StubRecord {
            name: "  ".to_string(),
            score: 2.0,
        };
        let errs = bad.validate().expect_err("expected violations");
        assert_eq!(errs.len(), 2);
        assert!(errs[0].starts_with("name:"));
        assert!(errs[1].starts_with("score:"));
    }

    #[test]
    fn require_non_empty_paths() {
        let mut errors = Vec::new();
        require_non_empty("field", "value", &mut errors);
        assert!(errors.is_empty());

        require_non_empty("field", "", &mut errors);
        require_non_empty("field", "   ", &mut errors);
        assert_eq!(errors.len(), 2);
    }

    #[test]
    fn require_in_range_paths() {
        let mut errors = Vec::new();
        require_in_range("r", 0.5, 0.0, 1.0, &mut errors);
        require_in_range("r", 0.0, 0.0, 1.0, &mut errors);
        require_in_range("r", 1.0, 0.0, 1.0, &mut errors);
        assert!(errors.is_empty());

        require_in_range("r", -0.1, 0.0, 1.0, &mut errors);
        require_in_range("r", 1.1, 0.0, 1.0, &mut errors);
        require_in_range("r", f64::NAN, 0.0, 1.0, &mut errors);
        assert_eq!(errors.len(), 3);
    }

    #[test]
    fn prompt_id_serializes_as_bare_string() {
        let id = PromptId::new("abc123");
        let wire = serde_json::to_string(&id).unwrap();
        assert_eq!(wire, "\"abc123\"");

        let round: PromptId = serde_json::from_str(&wire).unwrap();
        assert_eq!(round, id);
        assert_eq!(round.as_str(), "abc123");
    }

    #[test]
    fn iso_now_is_rfc3339() {
        let ts = iso_now();
        let parsed = chrono::DateTime::parse_from_rfc3339(&ts);
        assert!(parsed.is_ok(), "iso_now() produced unparseable: {ts}");
    }

    #[test]
    fn current_schema_version_is_v1() {
        assert_eq!(CURRENT_SCHEMA_VERSION, "v1");
    }

    /// Cross-schema integration test (Step B1): every example JSONL file ships
    /// real, validate-passing records — not stylized snippets. The repo-root
    /// path is computed from `CARGO_MANIFEST_DIR` so the test is hermetic.
    #[test]
    fn b1_example_jsonl_files_validate() {
        use super::generation_run::GenerationRun;
        use super::provider_model::ProviderModel;
        use super::video_prompt::VideoPrompt;
        use std::path::PathBuf;

        let repo_root: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf();

        let cases: Vec<(&str, fn(&str) -> Result<(), String>)> = vec![
            ("data/glacier/prompts/example-video-prompt.jsonl", |line| {
                let r: VideoPrompt =
                    serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                r.validate().map_err(|v| v.join("; "))
            }),
            ("data/glacier/models/example-provider-model.jsonl", |line| {
                let r: ProviderModel =
                    serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                r.validate().map_err(|v| v.join("; "))
            }),
            ("data/glacier/runs/example-generation-run.jsonl", |line| {
                let r: GenerationRun =
                    serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                r.validate().map_err(|v| v.join("; "))
            }),
        ];

        for (rel, check) in cases {
            let path = repo_root.join(rel);
            let contents = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
            assert_eq!(
                lines.len(),
                3,
                "{} must have exactly 3 records, got {}",
                rel,
                lines.len()
            );
            for (i, line) in lines.iter().enumerate() {
                if let Err(err) = check(line) {
                    panic!("{rel} line {} failed: {err}", i + 1);
                }
            }
        }
    }

    /// Cross-schema integration test (Step B2): every example JSONL file for
    /// the three B2 schemas (`UserFeedback`, `OperatorFeedback`, `RewardScore`)
    /// ships real, validate-passing records.
    #[test]
    fn b2_example_jsonl_files_validate() {
        use super::feedback::{OperatorFeedback, UserFeedback};
        use super::reward::RewardScore;
        use std::path::PathBuf;

        let repo_root: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf();

        let cases: Vec<(&str, fn(&str) -> Result<(), String>)> = vec![
            (
                "data/glacier/feedback/example-user-feedback.jsonl",
                |line| {
                    let r: UserFeedback =
                        serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                    r.validate().map_err(|v| v.join("; "))
                },
            ),
            (
                "data/glacier/feedback/example-operator-feedback.jsonl",
                |line| {
                    let r: OperatorFeedback =
                        serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                    r.validate().map_err(|v| v.join("; "))
                },
            ),
            ("data/glacier/rewards/example-reward-score.jsonl", |line| {
                let r: RewardScore =
                    serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                r.validate().map_err(|v| v.join("; "))
            }),
        ];

        for (rel, check) in cases {
            let path = repo_root.join(rel);
            let contents = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
            assert_eq!(
                lines.len(),
                3,
                "{} must have exactly 3 records, got {}",
                rel,
                lines.len()
            );
            for (i, line) in lines.iter().enumerate() {
                if let Err(err) = check(line) {
                    panic!("{rel} line {} failed: {err}", i + 1);
                }
            }
        }
    }

    /// Cross-schema integration test (Step B3): every example JSONL file for
    /// the four B3 schemas (`RoutingStats`, `RecommendationResult`, `EvalCase`,
    /// `ExperimentMetadata`) ships real, validate-passing records.
    #[test]
    fn b3_example_jsonl_files_validate() {
        use super::eval::EvalCase;
        use super::experiment::ExperimentMetadata;
        use super::recommendation::RecommendationResult;
        use super::routing::RoutingStats;
        use std::path::PathBuf;

        let repo_root: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf();

        let cases: Vec<(&str, fn(&str) -> Result<(), String>)> = vec![
            ("data/glacier/routing/example-routing-stats.jsonl", |line| {
                let r: RoutingStats =
                    serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                r.validate().map_err(|v| v.join("; "))
            }),
            (
                "data/glacier/reports/example-recommendation-result.jsonl",
                |line| {
                    let r: RecommendationResult =
                        serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                    r.validate().map_err(|v| v.join("; "))
                },
            ),
            ("data/glacier/evals/example-eval-case.jsonl", |line| {
                let r: EvalCase = serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                r.validate().map_err(|v| v.join("; "))
            }),
            (
                "data/glacier/experiments/example-experiment.jsonl",
                |line| {
                    let r: ExperimentMetadata =
                        serde_json::from_str(line).map_err(|e| format!("parse: {e}"))?;
                    r.validate().map_err(|v| v.join("; "))
                },
            ),
        ];

        for (rel, check) in cases {
            let path = repo_root.join(rel);
            let contents = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
            assert_eq!(
                lines.len(),
                3,
                "{} must have exactly 3 records, got {}",
                rel,
                lines.len()
            );
            for (i, line) in lines.iter().enumerate() {
                if let Err(err) = check(line) {
                    panic!("{rel} line {} failed: {err}", i + 1);
                }
            }
        }
    }

    /// Final-verifier integration test: parse every example JSONL line via its
    /// matching schema, re-serialize back to JSON, and assert the round-trip is
    /// structurally equivalent (key set + value equality) using `serde_json::Value`.
    /// Catches silent field drops / renames that a parse-only validation would
    /// miss.
    #[test]
    fn all_example_jsonl_files_round_trip() {
        use super::eval::EvalCase;
        use super::experiment::ExperimentMetadata;
        use super::feedback::{OperatorFeedback, UserFeedback};
        use super::generation_run::GenerationRun;
        use super::provider_model::ProviderModel;
        use super::recommendation::RecommendationResult;
        use super::reward::RewardScore;
        use super::routing::RoutingStats;
        use super::video_prompt::VideoPrompt;
        use std::path::PathBuf;

        let repo_root: PathBuf = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root")
            .to_path_buf();

        // Each entry: (relative path, name, round-trip closure).
        // Closure deserializes one line as T, validates, re-serializes, and
        // confirms the original-JSON serde_json::Value equals the re-serialized
        // Value (which checks key set + value equality independent of key order).
        type Roundtrip = fn(&str) -> Result<(), String>;
        fn rt<T: serde::de::DeserializeOwned + Serialize + Validate>(
            line: &str,
        ) -> Result<(), String> {
            let v1: serde_json::Value =
                serde_json::from_str(line).map_err(|e| format!("parse value: {e}"))?;
            let r: T = serde_json::from_str(line).map_err(|e| format!("parse typed: {e}"))?;
            r.validate().map_err(|v| v.join("; "))?;
            let wire = serde_json::to_string(&r).map_err(|e| format!("reserialize: {e}"))?;
            let v2: serde_json::Value =
                serde_json::from_str(&wire).map_err(|e| format!("parse reserialized: {e}"))?;
            if v1 != v2 {
                return Err(format!("round-trip drift: original={v1} reserialized={v2}"));
            }
            Ok(())
        }

        let cases: Vec<(&str, Roundtrip)> = vec![
            (
                "data/glacier/prompts/example-video-prompt.jsonl",
                rt::<VideoPrompt>,
            ),
            (
                "data/glacier/models/example-provider-model.jsonl",
                rt::<ProviderModel>,
            ),
            (
                "data/glacier/runs/example-generation-run.jsonl",
                rt::<GenerationRun>,
            ),
            (
                "data/glacier/feedback/example-user-feedback.jsonl",
                rt::<UserFeedback>,
            ),
            (
                "data/glacier/feedback/example-operator-feedback.jsonl",
                rt::<OperatorFeedback>,
            ),
            (
                "data/glacier/rewards/example-reward-score.jsonl",
                rt::<RewardScore>,
            ),
            (
                "data/glacier/routing/example-routing-stats.jsonl",
                rt::<RoutingStats>,
            ),
            (
                "data/glacier/reports/example-recommendation-result.jsonl",
                rt::<RecommendationResult>,
            ),
            ("data/glacier/evals/example-eval-case.jsonl", rt::<EvalCase>),
            (
                "data/glacier/experiments/example-experiment.jsonl",
                rt::<ExperimentMetadata>,
            ),
        ];

        let mut total_records = 0_usize;
        for (rel, check) in cases {
            let path = repo_root.join(rel);
            let contents = std::fs::read_to_string(&path)
                .unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
            let lines: Vec<&str> = contents.lines().filter(|l| !l.trim().is_empty()).collect();
            assert_eq!(
                lines.len(),
                3,
                "{} must have exactly 3 records, got {}",
                rel,
                lines.len()
            );
            for (i, line) in lines.iter().enumerate() {
                if let Err(err) = check(line) {
                    panic!("{rel} line {} round-trip failed: {err}", i + 1);
                }
                total_records += 1;
            }
        }
        assert_eq!(total_records, 30, "expected 10 files * 3 lines = 30");
    }

    /// Final-verifier integration test: construct an in-memory chain of every
    /// schema, with FK fields wired across them, serialize-then-deserialize each
    /// in isolation, then assert IDs that should match in fact match. This is
    /// the contract-level proof that the schemas compose into a coherent loop.
    #[test]
    fn referential_chain_smoke() {
        use super::eval::EvalCase;
        use super::experiment::ExperimentMetadata;
        use super::feedback::UserFeedback;
        use super::generation_run::GenerationRun;
        use super::provider_model::ProviderModel;
        use super::recommendation::RecommendationResult;
        use super::reward::RewardScore;
        use super::routing::RoutingStats;
        use super::video_prompt::VideoPrompt;

        // 1. Prompt — derived id so VideoPrompt validates.
        let prompt_text = "A drone flyover of a glacier at golden hour";
        let prompt_id = VideoPrompt::derive_id(prompt_text);
        let prompt = VideoPrompt {
            prompt: prompt_text.to_string(),
            prompt_id: prompt_id.clone(),
            ..VideoPrompt::default()
        };
        prompt.validate().expect("prompt validates");

        // 2. Model.
        let model_id = ModelId::new("veo-3");
        let model = ProviderModel {
            model_id: model_id.clone(),
            ..ProviderModel::default()
        };
        model.validate().expect("model validates");

        // 3. Generation run — references prompt + model.
        let run_id = RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2");
        let run = GenerationRun {
            run_id: run_id.clone(),
            prompt_id: prompt_id.clone(),
            model_id: model_id.clone(),
            ..GenerationRun::default()
        };
        run.validate().expect("run validates");

        // 4. UserFeedback — references run.
        let feedback_id = FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1");
        let feedback = UserFeedback {
            feedback_id: feedback_id.clone(),
            run_id: run_id.clone(),
            ..UserFeedback::default()
        };
        feedback.validate().expect("feedback validates");

        // 5. RewardScore — references run + feedback.
        let reward = RewardScore {
            run_id: run_id.clone(),
            feedback_id: Some(feedback_id.clone()),
            ..RewardScore::default()
        };
        reward.validate().expect("reward validates");

        // 6. RoutingStats — references model.
        let routing = RoutingStats {
            model_id: model_id.clone(),
            ..RoutingStats::default()
        };
        routing.validate().expect("routing validates");

        // 7. RecommendationResult — chooses model for use_case. Picks a
        //    distinct fallback to satisfy the != invariant.
        let rec = RecommendationResult {
            chosen_model_id: model_id.clone(),
            fallback_model_id: Some(ModelId::new("sora-1")),
            use_case: routing.use_case.clone(),
            ..RecommendationResult::default()
        };
        rec.validate().expect("recommendation validates");

        // 8. EvalCase — uses model as intended_winner. Clear alternatives so
        //    the != invariant on acceptable_alternatives holds.
        let eval_case = EvalCase {
            intended_winner: model_id.clone(),
            acceptable_alternatives: vec![],
            ..EvalCase::default()
        };
        eval_case.validate().expect("eval validates");

        // 9. ExperimentMetadata — encloses the chain.
        let experiment = ExperimentMetadata::default();
        experiment.validate().expect("experiment validates");

        // Round-trip every record through JSON to prove wire stability.
        macro_rules! roundtrip {
            ($t:ty, $val:expr) => {{
                let wire = serde_json::to_string(&$val).expect("serialize");
                let back: $t = serde_json::from_str(&wire).expect("deserialize");
                assert_eq!(back, $val, "round-trip mismatch");
                back
            }};
        }
        let prompt_back = roundtrip!(VideoPrompt, prompt);
        let model_back = roundtrip!(ProviderModel, model);
        let run_back = roundtrip!(GenerationRun, run);
        let feedback_back = roundtrip!(UserFeedback, feedback);
        let reward_back = roundtrip!(RewardScore, reward);
        let routing_back = roundtrip!(RoutingStats, routing);
        let rec_back = roundtrip!(RecommendationResult, rec);
        let eval_back = roundtrip!(EvalCase, eval_case);
        let _experiment_back = roundtrip!(ExperimentMetadata, experiment);

        // FK assertions: every ID that crosses the chain matches end-to-end.
        assert_eq!(run_back.prompt_id, prompt_back.prompt_id, "prompt FK");
        assert_eq!(run_back.model_id, model_back.model_id, "model FK on run");
        assert_eq!(feedback_back.run_id, run_back.run_id, "run FK on feedback");
        assert_eq!(reward_back.run_id, run_back.run_id, "run FK on reward");
        assert_eq!(
            reward_back.feedback_id.as_ref(),
            Some(&feedback_back.feedback_id),
            "feedback FK on reward"
        );
        assert_eq!(
            routing_back.model_id, model_back.model_id,
            "model FK on routing"
        );
        assert_eq!(
            rec_back.chosen_model_id, model_back.model_id,
            "model FK on recommendation"
        );
        assert_eq!(
            rec_back.use_case, routing_back.use_case,
            "use_case FK on recommendation"
        );
        assert_eq!(
            eval_back.intended_winner, model_back.model_id,
            "model FK on eval intended_winner"
        );
    }
}
