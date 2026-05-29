//! `glacier export-sft` — derive an SFT JSONL from `OperatorFeedback` rows that
//! pass the `--min-score` threshold, joined back to `GenerationRun`,
//! `VideoPrompt`, and `ProviderModel` for lineage.
//!
//! The export pipeline:
//!
//! 1. Load `OperatorFeedback` JSONL, skip rows where `approved_for_training !=
//!    Some(true)`.
//! 2. Compute a per-row quality score = mean of the 7 per-axis scores (skipping
//!    `None`). Drop rows with mean < `min_score`.
//! 3. Join surviving rows against runs / prompts / models. Missing FKs → warn +
//!    skip the row.
//! 4. Build an `SftExample` deterministically (sft_id derived from
//!    sha256(run_id + feedback_id)) and validate it before writing.
//! 5. Write the result JSONL to `out`. Print a single-line tail summary.
//!
//! This module owns no training side effects — see `train_sft.rs` for the
//! dry-run trainer entry point.

use crate::cmd::Ctx;
use crate::glacier::schemas::{
    feedback::OperatorFeedback,
    generation_run::GenerationRun,
    iso_now,
    provider_model::ProviderModel,
    sft::{SftExample, SftIdealResponse},
    video_prompt::VideoPrompt,
    ModelId, PromptId, RunId, SftId, Validate, CURRENT_SCHEMA_VERSION,
};
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use tracing::warn;

/// Public entry point — wired from `bin/glacier.rs`.
pub fn run(
    _ctx: &Ctx,
    operator_feedback: &Path,
    runs: &Path,
    prompts: &Path,
    models: &Path,
    out: &Path,
    min_score: f64,
) -> Result<()> {
    // 1. Load operator feedback rows.
    let op_rows: Vec<OperatorFeedback> = load_jsonl(operator_feedback)
        .with_context(|| format!("loading operator feedback {}", operator_feedback.display()))?;
    let total_op_rows = op_rows.len();

    // 2. Filter to approved-for-training rows above min_score.
    let mut approved: Vec<(OperatorFeedback, f64)> = Vec::new();
    let mut score_sum = 0.0;
    for row in op_rows.into_iter() {
        if row.approved_for_training != Some(true) {
            continue;
        }
        let qs = match quality_score(&row) {
            Some(s) => s,
            None => continue, // No axis scores at all — skip.
        };
        if qs < min_score {
            continue;
        }
        score_sum += qs;
        approved.push((row, qs));
    }
    let mean_quality = if approved.is_empty() {
        0.0
    } else {
        score_sum / (approved.len() as f64)
    };

    // 3. Build join indexes.
    let runs_vec: Vec<GenerationRun> =
        load_jsonl(runs).with_context(|| format!("loading runs {}", runs.display()))?;
    let prompts_vec: Vec<VideoPrompt> =
        load_jsonl(prompts).with_context(|| format!("loading prompts {}", prompts.display()))?;
    let models_vec: Vec<ProviderModel> =
        load_jsonl(models).with_context(|| format!("loading models {}", models.display()))?;

    let runs_by_id: HashMap<RunId, GenerationRun> = runs_vec
        .into_iter()
        .map(|r| (r.run_id.clone(), r))
        .collect();
    let prompts_by_id: HashMap<PromptId, VideoPrompt> = prompts_vec
        .into_iter()
        .map(|p| (p.prompt_id.clone(), p))
        .collect();
    let models_by_id: HashMap<ModelId, ProviderModel> = models_vec
        .into_iter()
        .map(|m| (m.model_id.clone(), m))
        .collect();

    // 4. Assemble SFT examples.
    let created_at = computed_at();
    let mut examples: Vec<SftExample> = Vec::with_capacity(approved.len());
    for (op, qs) in approved {
        let run = match runs_by_id.get(&op.run_id) {
            Some(r) => r,
            None => {
                warn!(
                    feedback_id = %op.feedback_id,
                    run_id = %op.run_id,
                    "export-sft: missing run for feedback row, skipping"
                );
                continue;
            }
        };
        let prompt = match prompts_by_id.get(&run.prompt_id) {
            Some(p) => p,
            None => {
                warn!(
                    feedback_id = %op.feedback_id,
                    run_id = %run.run_id,
                    prompt_id = %run.prompt_id,
                    "export-sft: missing prompt for run, skipping"
                );
                continue;
            }
        };
        let model_opt = models_by_id.get(&run.model_id);

        let use_case = prompt
            .use_case
            .clone()
            .unwrap_or_else(|| "general".to_string());
        let (model_name, strengths_joined) = match model_opt {
            Some(m) => {
                let joined = if m.strengths.is_empty() {
                    "n/a".to_string()
                } else {
                    m.strengths.join(", ")
                };
                (m.name.clone(), joined)
            }
            None => (run.model_id.0.clone(), "n/a".to_string()),
        };
        let rationale = format!(
            "Route to {} ({}) for use_case={}; operator approved with quality score {:.2}. Model strengths: {}.",
            model_name, run.model_id.0, use_case, qs, strengths_joined
        );
        let reasoning_summary = format!(
            "Operator notes: {}. Axis scores: prompt_adherence={:.2}, visual_quality={:.2}, motion_quality={:.2}, safety={:.2}. Approved for training because mean score >= {:.2}.",
            op.note.as_deref().unwrap_or("").trim(),
            op.prompt_adherence_score.unwrap_or(f64::NAN),
            op.visual_quality_score.unwrap_or(f64::NAN),
            op.motion_quality_score.unwrap_or(f64::NAN),
            op.brand_safety_score.unwrap_or(f64::NAN),
            min_score
        );

        let sft_id = derive_sft_id(&run.run_id, &op.feedback_id);
        let example = SftExample {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            sft_id,
            prompt: prompt.prompt.clone(),
            ideal_response: SftIdealResponse {
                chosen_model: run.model_id.clone(),
                fallback_model: None,
                expected_cost: Some(run.cost),
                expected_latency_ms: Some(run.latency_ms),
                rationale,
            },
            use_case,
            reasoning_summary,
            source_run_id: Some(run.run_id.clone()),
            source_feedback_id: Some(op.feedback_id.clone()),
            created_at: created_at.clone(),
        };

        // 5. Validate before queueing.
        if let Err(violations) = example.validate() {
            warn!(
                feedback_id = %op.feedback_id,
                violations = %violations.join("; "),
                "export-sft: constructed example failed validate, skipping"
            );
            continue;
        }
        examples.push(example);
    }

    // 6. Write JSONL to `out`. Create parents.
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating parent dir {}", parent.display()))?;
        }
    }
    let mut writer =
        std::fs::File::create(out).with_context(|| format!("creating output {}", out.display()))?;
    for ex in &examples {
        let line = serde_json::to_string(ex)
            .with_context(|| format!("serializing sft example {}", ex.sft_id))?;
        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;

    // 7. Tail summary.
    if examples.is_empty() {
        warn!(
            min_score,
            total_op_rows,
            "export-sft: 0 rows survived the filter (no approved-for-training rows above min_score)"
        );
    }
    println!(
        "exported {} SFT examples (kept {} of {} operator-approved rows; mean quality {:.2}); out = {}",
        examples.len(),
        examples.len(),
        total_op_rows,
        mean_quality,
        out.display()
    );

    Ok(())
}

/// Mean of the 7 per-axis operator quality scores, ignoring `None`. Returns
/// `None` when no axis is populated at all.
fn quality_score(op: &OperatorFeedback) -> Option<f64> {
    let axes = [
        op.prompt_adherence_score,
        op.visual_quality_score,
        op.motion_quality_score,
        op.brand_safety_score,
        op.realism_score,
        op.cost_acceptability_score,
        op.latency_acceptability_score,
    ];
    let mut sum = 0.0;
    let mut n = 0_usize;
    for axis in axes {
        if let Some(v) = axis {
            if v.is_nan() {
                continue;
            }
            sum += v;
            n += 1;
        }
    }
    if n == 0 {
        None
    } else {
        Some(sum / (n as f64))
    }
}

/// Build a stable 26-character Crockford-base32 ULID-shaped id from a (run_id +
/// feedback_id) pair by hashing with sha256 and truncating into the alphabet.
/// Deterministic for replays; collisions across distinct pairs are astronomically
/// unlikely at the dataset sizes we care about.
fn derive_sft_id(run_id: &RunId, feedback_id: &crate::glacier::schemas::FeedbackId) -> SftId {
    const ALPHA: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut hasher = Sha256::new();
    hasher.update(run_id.0.as_bytes());
    hasher.update(b":");
    hasher.update(feedback_id.0.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(26);
    for i in 0..26 {
        let byte = digest[i % digest.len()];
        let idx = ((byte as usize).wrapping_add(i.wrapping_mul(31))) & 0x1F;
        out.push(ALPHA[idx] as char);
    }
    SftId::new(out)
}

/// `$GLACIER_COMPUTED_AT` override falls back to `iso_now()`. The env knob keeps
/// goldens byte-stable in tests that need it.
fn computed_at() -> String {
    std::env::var("GLACIER_COMPUTED_AT").unwrap_or_else(|_| iso_now())
}

/// Tolerant JSONL loader: blank lines skipped; one parse error fails the load.
fn load_jsonl<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Vec<T>> {
    let file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let reader = BufReader::new(file);
    let mut out: Vec<T> = Vec::new();
    for (idx, line_res) in reader.lines().enumerate() {
        let line =
            line_res.with_context(|| format!("reading {} line {}", path.display(), idx + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: T = serde_json::from_str(trimmed)
            .with_context(|| format!("parsing {} line {}", path.display(), idx + 1))?;
        out.push(row);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glacier::schemas::FeedbackId;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TmpDir(std::path::PathBuf);
    impl TmpDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let p = std::env::temp_dir().join(format!("glacier-export-sft-{pid}-{tag}-{n}"));
            std::fs::create_dir_all(&p).expect("mkdir tmpdir");
            Self(p)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TmpDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn make_op_row(
        feedback_id: &str,
        run_id: &str,
        approved: Option<bool>,
        scores: &[Option<f64>; 7],
    ) -> OperatorFeedback {
        OperatorFeedback {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            feedback_id: FeedbackId::new(feedback_id),
            run_id: RunId::new(run_id),
            operator_id: "reviewer_alice".to_string(),
            category: None,
            note: Some("auto test note".to_string()),
            override_reward: None,
            mark_as_ideal: false,
            policy_violation: false,
            prompt_adherence_score: scores[0],
            visual_quality_score: scores[1],
            motion_quality_score: scores[2],
            brand_safety_score: scores[3],
            realism_score: scores[4],
            cost_acceptability_score: scores[5],
            latency_acceptability_score: scores[6],
            approved_for_training: approved,
            approved_for_eval: None,
            created_at: "2026-05-29T00:00:00.000Z".to_string(),
        }
    }

    #[test]
    fn quality_score_skips_none_axes() {
        // Only 3 axes populated → mean over those 3.
        let row = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            Some(true),
            &[Some(0.8), Some(0.6), Some(1.0), None, None, None, None],
        );
        let qs = quality_score(&row).expect("non-empty");
        assert!((qs - 0.8).abs() < 1e-9, "expected 0.8, got {qs}");

        // All None → None.
        let empty = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1F2",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            Some(true),
            &[None; 7],
        );
        assert!(quality_score(&empty).is_none());
    }

    fn write_jsonl<T: serde::Serialize>(path: &Path, rows: &[T]) {
        let mut f = std::fs::File::create(path).expect("create file");
        for r in rows {
            let line = serde_json::to_string(r).expect("serialize");
            f.write_all(line.as_bytes()).unwrap();
            f.write_all(b"\n").unwrap();
        }
    }

    /// Build a minimal (op + run + prompt + model) corpus that an export can
    /// join cleanly. Returns the paths to the four JSONL files inside `dir`.
    fn fixtures(
        dir: &Path,
        ops: &[OperatorFeedback],
    ) -> (
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
        std::path::PathBuf,
    ) {
        let model_id = ModelId::new("runway_gen3_style");
        let prompt = VideoPrompt {
            prompt: "a cinematic sunset over a fjord".to_string(),
            prompt_id: VideoPrompt::derive_id("a cinematic sunset over a fjord"),
            use_case: Some("cinematic_scene".to_string()),
            ..VideoPrompt::default()
        };
        let model = ProviderModel {
            model_id: model_id.clone(),
            name: "Runway Gen3 Style".to_string(),
            strengths: vec!["photorealism".to_string(), "motion fidelity".to_string()],
            ..ProviderModel::default()
        };
        let mut runs: Vec<GenerationRun> = Vec::new();
        for op in ops {
            // One run row per distinct op.run_id.
            if runs.iter().any(|r| r.run_id == op.run_id) {
                continue;
            }
            runs.push(GenerationRun {
                run_id: op.run_id.clone(),
                prompt_id: prompt.prompt_id.clone(),
                model_id: model_id.clone(),
                cost: 95.0,
                latency_ms: 85_000.0,
                quality: 8.7,
                outcome: "success".to_string(),
                failure_reason: None,
                mock_video_url: Some("mock://runway_gen3_style/x.mp4".to_string()),
                ..GenerationRun::default()
            });
        }

        let op_path = dir.join("operator_feedback.jsonl");
        let runs_path = dir.join("runs.jsonl");
        let prompts_path = dir.join("prompts.jsonl");
        let models_path = dir.join("models.jsonl");
        write_jsonl(&op_path, ops);
        write_jsonl(&runs_path, &runs);
        write_jsonl(&prompts_path, &[prompt]);
        write_jsonl(&models_path, &[model]);
        (op_path, runs_path, prompts_path, models_path)
    }

    fn ctx_for(dir: &Path) -> Ctx {
        Ctx::new(dir.to_path_buf()).expect("ctx")
    }

    #[test]
    fn filter_below_min_score_excluded() {
        let tmp = TmpDir::new("low-score");
        // Approved=true but mean axis score = 0.3 < min_score (0.5).
        let op = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            Some(true),
            &[Some(0.3), Some(0.3), Some(0.3), None, None, None, None],
        );
        let (op_p, runs_p, prompts_p, models_p) = fixtures(tmp.path(), &[op]);
        let out_p = tmp.path().join("sft.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &op_p, &runs_p, &prompts_p, &models_p, &out_p, 0.5)
            .expect("run ok even with 0 rows");
        let text = std::fs::read_to_string(&out_p).unwrap();
        assert!(
            text.lines().filter(|l| !l.trim().is_empty()).count() == 0,
            "expected no rows in output, got {:?}",
            text
        );
    }

    #[test]
    fn not_approved_for_training_excluded() {
        let tmp = TmpDir::new("not-approved");
        // High axis scores but approved_for_training is None / false.
        let op_none = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1FN",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            None,
            &[Some(0.9), Some(0.9), Some(0.9), None, None, None, None],
        );
        let op_false = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1FF",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V3",
            Some(false),
            &[Some(0.9), Some(0.9), Some(0.9), None, None, None, None],
        );
        let (op_p, runs_p, prompts_p, models_p) = fixtures(tmp.path(), &[op_none, op_false]);
        let out_p = tmp.path().join("sft.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &op_p, &runs_p, &prompts_p, &models_p, &out_p, 0.5).expect("run ok");
        let text = std::fs::read_to_string(&out_p).unwrap();
        assert!(
            text.lines().filter(|l| !l.trim().is_empty()).count() == 0,
            "expected no rows, got {:?}",
            text
        );
    }

    #[test]
    fn roundtrip_on_seed_yields_at_least_one_example() {
        let tmp = TmpDir::new("roundtrip");
        let op = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1FA",
            "01HZX2Y3K4M5N6P7Q8R9S0T1VA",
            Some(true),
            &[
                Some(0.9),
                Some(0.85),
                Some(0.8),
                Some(0.95),
                None,
                None,
                None,
            ],
        );
        let (op_p, runs_p, prompts_p, models_p) = fixtures(tmp.path(), &[op]);
        let out_p = tmp.path().join("sft.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &op_p, &runs_p, &prompts_p, &models_p, &out_p, 0.5).expect("run ok");
        let text = std::fs::read_to_string(&out_p).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert!(!lines.is_empty(), "expected at least one row");
        // Deserialize + validate the first row.
        let ex: SftExample = serde_json::from_str(lines[0]).expect("deserialize sft example");
        ex.validate().expect("emitted example must validate");
        assert_eq!(ex.ideal_response.chosen_model.as_str(), "runway_gen3_style");
        assert_eq!(ex.use_case, "cinematic_scene");
        assert!(ex.ideal_response.rationale.contains("Runway Gen3 Style"));
        assert!(ex.reasoning_summary.contains("Approved for training"));
        assert!(ex.source_run_id.is_some());
        assert!(ex.source_feedback_id.is_some());
        assert_eq!(ex.sft_id.0.len(), 26);
    }

    #[test]
    fn derive_sft_id_is_deterministic_and_shaped() {
        let id1 = derive_sft_id(
            &RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            &FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1"),
        );
        let id2 = derive_sft_id(
            &RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            &FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1"),
        );
        assert_eq!(id1, id2);
        assert_eq!(id1.0.len(), 26);
        const ALPHA: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        for c in id1.0.chars() {
            assert!(ALPHA.contains(c), "char {c} not in Crockford base32");
        }
    }
}
