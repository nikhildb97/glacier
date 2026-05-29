//! `glacier validate [--dir <path>] [--strict]` — walk a directory of JSONL
//! fixtures matching `example-<schema>.jsonl` and validate each line against
//! its schema's `Validate` impl.
//!
//! - Per-file summary: `[ok] <path>: N valid` or `[err] <path>: line K: <msg>`.
//! - Files with unknown filenames are skipped (`[skip]`); with `--strict`,
//!   skipped files count as violations and the command exits non-zero.
//! - Final summary: `validate: N files, V valid records, E errors`.

use crate::cmd::Ctx;
use crate::glacier::schemas::{
    dpo::DpoExample, eval::EvalCase, experiment::ExperimentMetadata, feedback::OperatorFeedback,
    feedback::UserFeedback, generation_run::GenerationRun, provider_model::ProviderModel,
    recommendation::RecommendationResult, reward::RewardScore, routing::RoutingStats,
    sft::SftExample, video_prompt::VideoPrompt, Validate,
};
use anyhow::{anyhow, Context, Result};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};
use tracing::info;

/// Walk `dir` for files matching `example-*.jsonl`, validate each known one,
/// print per-file + final summary, and exit non-zero on any error.
pub fn run(ctx: &Ctx, dir: &Path, strict: bool) -> Result<()> {
    let abs_dir = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        ctx.root.join(dir)
    };
    info!(
        dir = %abs_dir.display(),
        strict,
        "validating example JSONL fixtures…"
    );

    let mut paths = collect_example_jsonl(&abs_dir)
        .with_context(|| format!("walking {}", abs_dir.display()))?;
    // Also pick up the canonical seed files written by `seed-demo-data`
    // and the Phase 2 training/* files written by `glacier export-*`.
    for rel in [
        "seed/prompts.jsonl",
        "seed/models.jsonl",
        "seed/runs.jsonl",
        "seed/user_feedback.jsonl",
        "seed/operator_feedback.jsonl",
        "training/sft.jsonl",
        "training/dpo.jsonl",
        "training/eval.jsonl",
    ] {
        let p = abs_dir.join(rel);
        if p.exists() {
            paths.push(p);
        }
    }
    paths.sort();

    let mut total_files = 0_usize;
    let mut total_valid = 0_usize;
    let mut total_errors = 0_usize;

    for path in &paths {
        total_files += 1;
        let rel = path
            .strip_prefix(&ctx.root)
            .unwrap_or(path.as_path())
            .display()
            .to_string();
        let filename = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let parent_name = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or_default();

        match schema_for_path(parent_name, filename) {
            None => {
                println!("[skip] {} (unknown schema)", rel);
                if strict {
                    total_errors += 1;
                }
            }
            Some(kind) => {
                let (valid, errs) = validate_file(path, kind)?;
                if errs.is_empty() {
                    println!("[ok] {}: {} valid", rel, valid);
                    total_valid += valid;
                } else {
                    for (line_no, msg) in &errs {
                        println!("[err] {}: line {}: {}", rel, line_no, msg);
                    }
                    total_valid += valid;
                    total_errors += errs.len();
                }
            }
        }
    }

    println!(
        "validate: {} files, {} valid records, {} errors",
        total_files, total_valid, total_errors
    );
    info!(
        files = total_files,
        valid = total_valid,
        errors = total_errors,
        "validate complete"
    );

    if total_errors > 0 {
        return Err(anyhow!(
            "validation failed: {} error(s) across {} file(s)",
            total_errors,
            total_files
        ));
    }
    Ok(())
}

/// All schema kinds the validator can dispatch to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SchemaKind {
    VideoPrompt,
    ProviderModel,
    GenerationRun,
    UserFeedback,
    OperatorFeedback,
    RewardScore,
    RoutingStats,
    RecommendationResult,
    EvalCase,
    ExperimentMetadata,
    SftExample,
    DpoExample,
}

/// Map a bare filename (no directory) to its schema kind. Returns `None` if
/// the filename does not match any known `example-<schema>.jsonl` pattern.
pub(crate) fn schema_for_filename(filename: &str) -> Option<SchemaKind> {
    match filename {
        "example-video-prompt.jsonl" => Some(SchemaKind::VideoPrompt),
        "example-provider-model.jsonl" => Some(SchemaKind::ProviderModel),
        "example-generation-run.jsonl" => Some(SchemaKind::GenerationRun),
        "example-user-feedback.jsonl" => Some(SchemaKind::UserFeedback),
        "example-operator-feedback.jsonl" => Some(SchemaKind::OperatorFeedback),
        "example-reward-score.jsonl" => Some(SchemaKind::RewardScore),
        "example-routing-stats.jsonl" => Some(SchemaKind::RoutingStats),
        "example-recommendation-result.jsonl" => Some(SchemaKind::RecommendationResult),
        "example-eval-case.jsonl" => Some(SchemaKind::EvalCase),
        "example-eval-case-extended.jsonl" => Some(SchemaKind::EvalCase),
        "example-experiment.jsonl" => Some(SchemaKind::ExperimentMetadata),
        "example-sft-example.jsonl" => Some(SchemaKind::SftExample),
        "example-dpo-example.jsonl" => Some(SchemaKind::DpoExample),
        _ => None,
    }
}

/// Map a `(parent_dirname, filename)` pair to a schema kind. Extends
/// [`schema_for_filename`] with the three `seed/{prompts,models,runs}.jsonl`
/// files written by `glacier seed-demo-data`.
pub(crate) fn schema_for_path(parent: &str, filename: &str) -> Option<SchemaKind> {
    if parent == "seed" {
        match filename {
            "prompts.jsonl" => return Some(SchemaKind::VideoPrompt),
            "models.jsonl" => return Some(SchemaKind::ProviderModel),
            "runs.jsonl" => return Some(SchemaKind::GenerationRun),
            "user_feedback.jsonl" => return Some(SchemaKind::UserFeedback),
            "operator_feedback.jsonl" => return Some(SchemaKind::OperatorFeedback),
            _ => {}
        }
    }
    if parent == "training" {
        match filename {
            "sft.jsonl" => return Some(SchemaKind::SftExample),
            "dpo.jsonl" => return Some(SchemaKind::DpoExample),
            "eval.jsonl" => return Some(SchemaKind::EvalCase),
            _ => {}
        }
    }
    schema_for_filename(filename)
}

/// Dispatch to the correct generic helper per schema kind. Returns
/// `(valid_count, errors)` where each error is `(line_no, message)`.
fn validate_file(path: &Path, kind: SchemaKind) -> Result<(usize, Vec<(usize, String)>)> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let result = match kind {
        SchemaKind::VideoPrompt => validate_lines::<VideoPrompt>(&text),
        SchemaKind::ProviderModel => validate_lines::<ProviderModel>(&text),
        SchemaKind::GenerationRun => validate_lines::<GenerationRun>(&text),
        SchemaKind::UserFeedback => validate_lines::<UserFeedback>(&text),
        SchemaKind::OperatorFeedback => validate_lines::<OperatorFeedback>(&text),
        SchemaKind::RewardScore => validate_lines::<RewardScore>(&text),
        SchemaKind::RoutingStats => validate_lines::<RoutingStats>(&text),
        SchemaKind::RecommendationResult => validate_lines::<RecommendationResult>(&text),
        SchemaKind::EvalCase => validate_lines::<EvalCase>(&text),
        SchemaKind::ExperimentMetadata => validate_lines::<ExperimentMetadata>(&text),
        SchemaKind::SftExample => validate_lines::<SftExample>(&text),
        SchemaKind::DpoExample => validate_lines::<DpoExample>(&text),
    };
    Ok(result)
}

/// Parse + validate every non-empty line as `T`. Per-line errors do not abort
/// the file; we collect them all so the operator sees a complete picture.
pub(crate) fn validate_lines<T>(text: &str) -> (usize, Vec<(usize, String)>)
where
    T: DeserializeOwned + Validate,
{
    let mut valid = 0_usize;
    let mut errors: Vec<(usize, String)> = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<T>(line) {
            Err(e) => errors.push((line_no, format!("parse: {e}"))),
            Ok(rec) => match rec.validate() {
                Ok(()) => valid += 1,
                Err(violations) => errors.push((line_no, violations.join("; "))),
            },
        }
    }
    (valid, errors)
}

/// Recursively collect every `example-*.jsonl` file under `dir`. Returns an
/// empty vec when `dir` doesn't exist.
fn collect_example_jsonl(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    walk(dir, &mut out)?;
    Ok(out)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let entries = std::fs::read_dir(dir).with_context(|| format!("read_dir {}", dir.display()))?;
    for entry in entries {
        let entry = entry.context("dir entry")?;
        let path = entry.path();
        let ft = entry.file_type().context("file type")?;
        if ft.is_dir() {
            walk(&path, out)?;
        } else if ft.is_file() {
            if let Some(name) = path.file_name().and_then(|s| s.to_str()) {
                if name.starts_with("example-") && name.ends_with(".jsonl") {
                    out.push(path);
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_map_covers_all_ten_known_files() {
        let known = [
            "example-video-prompt.jsonl",
            "example-provider-model.jsonl",
            "example-generation-run.jsonl",
            "example-user-feedback.jsonl",
            "example-operator-feedback.jsonl",
            "example-reward-score.jsonl",
            "example-routing-stats.jsonl",
            "example-recommendation-result.jsonl",
            "example-eval-case.jsonl",
            "example-experiment.jsonl",
        ];
        for k in known {
            assert!(
                schema_for_filename(k).is_some(),
                "expected {k} to map to a SchemaKind"
            );
        }
    }

    #[test]
    fn schema_map_recognizes_training_files() {
        assert_eq!(
            schema_for_path("training", "sft.jsonl"),
            Some(SchemaKind::SftExample)
        );
        assert_eq!(
            schema_for_path("training", "dpo.jsonl"),
            Some(SchemaKind::DpoExample)
        );
        assert_eq!(
            schema_for_path("training", "eval.jsonl"),
            Some(SchemaKind::EvalCase)
        );
        // Plain sft.jsonl outside training/ is still unknown.
        assert_eq!(schema_for_path("misc", "sft.jsonl"), None);
        // Phase 2 example-* names are mapped.
        assert_eq!(
            schema_for_filename("example-sft-example.jsonl"),
            Some(SchemaKind::SftExample)
        );
        assert_eq!(
            schema_for_filename("example-dpo-example.jsonl"),
            Some(SchemaKind::DpoExample)
        );
    }

    #[test]
    fn schema_map_recognizes_seed_files() {
        assert_eq!(
            schema_for_path("seed", "prompts.jsonl"),
            Some(SchemaKind::VideoPrompt)
        );
        assert_eq!(
            schema_for_path("seed", "models.jsonl"),
            Some(SchemaKind::ProviderModel)
        );
        assert_eq!(
            schema_for_path("seed", "runs.jsonl"),
            Some(SchemaKind::GenerationRun)
        );
        // Plain prompts.jsonl outside seed/ is still unknown.
        assert_eq!(schema_for_path("prompts", "prompts.jsonl"), None);
    }

    #[test]
    fn schema_map_returns_none_for_unknown() {
        assert!(schema_for_filename("example-unknown.jsonl").is_none());
        assert!(schema_for_filename("totally-unrelated.txt").is_none());
        assert!(schema_for_filename("example-video-prompt.json").is_none());
    }

    #[test]
    fn validate_lines_happy_path_one_valid_video_prompt() {
        // Use the canonical fixture from disk to dodge struct-shape drift.
        let repo_root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .to_path_buf();
        let path = repo_root.join("data/glacier/prompts/example-video-prompt.jsonl");
        let text = std::fs::read_to_string(&path).expect("fixture readable");
        let one_line = text.lines().next().expect("at least one line").to_string();
        let (valid, errors) = validate_lines::<VideoPrompt>(&one_line);
        assert_eq!(valid, 1);
        assert!(errors.is_empty(), "unexpected errors: {errors:?}");
    }

    #[test]
    fn validate_lines_reports_parse_error_with_line_number() {
        let text = "{this is not json}\n";
        let (valid, errors) = validate_lines::<VideoPrompt>(text);
        assert_eq!(valid, 0);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].0, 1);
        assert!(
            errors[0].1.starts_with("parse:"),
            "expected parse error, got {}",
            errors[0].1
        );
    }

    #[test]
    fn validate_lines_skips_blank_lines() {
        // Two blank lines surrounding zero records → no valid, no errors.
        let text = "\n   \n\n";
        let (valid, errors) = validate_lines::<VideoPrompt>(text);
        assert_eq!(valid, 0);
        assert!(errors.is_empty());
    }
}
