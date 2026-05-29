//! `glacier export-evals` — derive an `EvalCase` JSONL from `OperatorFeedback`
//! rows flagged `approved_for_eval=true`, joined back to `GenerationRun`,
//! `VideoPrompt`, and `ProviderModel` for lineage.
//!
//! Pipeline:
//!
//! 1. Load `OperatorFeedback` JSONL, keep rows where `approved_for_eval ==
//!    Some(true)`.
//! 2. Join surviving rows against runs / prompts / models. Missing FKs → warn +
//!    skip.
//! 3. Build an `EvalCase` deterministically (eval_id derived from
//!    sha256(run_id + feedback_id + "eval")) with v2 fields populated:
//!    `expected_routing_behavior`, `cost_constraints` (from prompt
//!    `budget_tier`), `quality_constraints` (from model `quality_tier`),
//!    `difficulty` (from mean axis score), `features` (denormalized from the
//!    prompt).
//! 4. Validate every record before writing; skip-and-warn on invalid.
//! 5. Write JSONL to `out` (creating parent dirs).
//! 6. Print a single-line tail summary.
//!
//! Real eval is not invoked here — see `eval_phase2.rs` for the dry-run eval
//! runner.

use crate::cmd::Ctx;
use crate::glacier::schemas::eval::{CostConstraints, EvalCase, QualityConstraints};
use crate::glacier::schemas::{
    feedback::OperatorFeedback, generation_run::GenerationRun, iso_now,
    provider_model::ProviderModel, video_prompt::VideoPrompt, EvalId, ModelId, PromptId, RunId,
    Validate, CURRENT_SCHEMA_VERSION,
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
) -> Result<()> {
    // 1. Load operator feedback rows.
    let op_rows: Vec<OperatorFeedback> = load_jsonl(operator_feedback)
        .with_context(|| format!("loading operator feedback {}", operator_feedback.display()))?;
    let total_op_rows = op_rows.len();

    // 2. Keep rows approved for eval.
    let approved: Vec<OperatorFeedback> = op_rows
        .into_iter()
        .filter(|r| r.approved_for_eval == Some(true))
        .collect();
    let approved_count = approved.len();

    // 3. Build join indexes by id.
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

    // 4. Assemble eval cases.
    let created_at = computed_at();
    let mut cases: Vec<EvalCase> = Vec::with_capacity(approved.len());
    let mut easy = 0usize;
    let mut medium = 0usize;
    let mut hard = 0usize;
    for op in approved {
        let run = match runs_by_id.get(&op.run_id) {
            Some(r) => r,
            None => {
                warn!(
                    feedback_id = %op.feedback_id,
                    run_id = %op.run_id,
                    "export-evals: missing run for feedback row, skipping"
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
                    "export-evals: missing prompt for run, skipping"
                );
                continue;
            }
        };
        let model_opt = models_by_id.get(&run.model_id);

        let use_case = prompt
            .use_case
            .clone()
            .unwrap_or_else(|| "general".to_string());

        // features: denormalize a handful of prompt fields that drive routing.
        let features = build_features(prompt);

        // difficulty bucket from operator's mean axis score.
        let axis_mean = mean_axis_score(&op);
        let difficulty = axis_mean.map(difficulty_bucket);
        match difficulty.as_deref() {
            Some("easy") => easy += 1,
            Some("medium") => medium += 1,
            Some("hard") => hard += 1,
            _ => {}
        }

        // expected_routing_behavior deterministic sentence.
        let (model_name, model_quality_tier) = match model_opt {
            Some(m) => (m.name.clone(), m.quality_tier.clone()),
            None => (run.model_id.0.clone(), None),
        };
        let axis_mean_display = axis_mean.unwrap_or(f64::NAN);
        let expected_routing_behavior = Some(format!(
            "Route to {model_name} ({model_id}) for use_case={uc}; operator approved with mean axis score {score:.2}.",
            model_name = model_name,
            model_id = run.model_id.0,
            uc = use_case,
            score = axis_mean_display,
        ));

        // cost_constraints from prompt budget_tier.
        let cost_constraints = cost_constraints_from_budget(prompt.budget_tier.as_deref());

        // quality_constraints from model's quality_tier (denormalized).
        let quality_constraints = model_quality_tier.as_ref().map(|tier| QualityConstraints {
            min_quality_tier: Some(tier.clone()),
            min_reward: Some(0.7),
        });

        let eval_id = derive_eval_id(&run.run_id, &op.feedback_id);
        let case = EvalCase {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            eval_id,
            prompt: prompt.prompt.clone(),
            use_case,
            features,
            intended_winner: run.model_id.clone(),
            acceptable_alternatives: vec![],
            difficulty,
            // Schema's ALLOWED_SOURCES is {human_curated, synthetic, regression_suite}.
            // "operator_approved_seed" was the originally requested label but it
            // would fail EvalCase::validate(); we record operator-approved rows
            // as `human_curated` (operators are humans, the approval is the
            // curation signal) and surface the upstream link via
            // `expected_routing_behavior` instead.
            source: "human_curated".to_string(),
            created_at: created_at.clone(),
            expected_routing_behavior,
            cost_constraints,
            quality_constraints,
        };
        if let Err(violations) = case.validate() {
            warn!(
                feedback_id = %op.feedback_id,
                violations = %violations.join("; "),
                "export-evals: constructed case failed validate, skipping"
            );
            // Roll back the difficulty bucket bump for this invalid case.
            match case.difficulty.as_deref() {
                Some("easy") => easy = easy.saturating_sub(1),
                Some("medium") => medium = medium.saturating_sub(1),
                Some("hard") => hard = hard.saturating_sub(1),
                _ => {}
            }
            continue;
        }
        cases.push(case);
    }

    // 5. Write JSONL to `out`. Create parents.
    if let Some(parent) = out.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating parent dir {}", parent.display()))?;
        }
    }
    let mut writer =
        std::fs::File::create(out).with_context(|| format!("creating output {}", out.display()))?;
    for c in &cases {
        let line = serde_json::to_string(c)
            .with_context(|| format!("serializing eval case {}", c.eval_id))?;
        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;

    // 6. Tail summary.
    if cases.is_empty() {
        warn!(
            total_op_rows,
            approved_count,
            "export-evals: 0 rows survived the filter (no approved-for-eval rows joined cleanly)"
        );
    }
    println!(
        "exported {} EvalCases (kept {} of {} approved-for-eval rows); difficulty mix: easy={}, medium={}, hard={}; out = {}",
        cases.len(),
        cases.len(),
        approved_count,
        easy,
        medium,
        hard,
        out.display()
    );

    Ok(())
}

/// Mean of the 7 per-axis operator quality scores, ignoring `None` / NaN.
fn mean_axis_score(op: &OperatorFeedback) -> Option<f64> {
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

/// Coarse difficulty bucket from the operator's mean axis score.
fn difficulty_bucket(mean: f64) -> String {
    if mean >= 0.85 {
        "easy".to_string()
    } else if mean >= 0.65 {
        "medium".to_string()
    } else {
        "hard".to_string()
    }
}

/// Denormalize the prompt's routing-driving fields into the `features` map.
fn build_features(prompt: &VideoPrompt) -> Option<HashMap<String, serde_json::Value>> {
    let mut feats: HashMap<String, serde_json::Value> = HashMap::new();
    if let Some(ar) = &prompt.aspect_ratio {
        feats.insert(
            "aspect_ratio".to_string(),
            serde_json::Value::String(ar.clone()),
        );
    }
    if let Some(d) = prompt.duration_seconds {
        feats.insert(
            "duration_seconds".to_string(),
            serde_json::Value::Number((d as u64).into()),
        );
    }
    if let Some(it) = &prompt.input_type {
        feats.insert(
            "input_type".to_string(),
            serde_json::Value::String(it.clone()),
        );
    }
    if let Some(bt) = &prompt.budget_tier {
        feats.insert(
            "budget_tier".to_string(),
            serde_json::Value::String(bt.clone()),
        );
    }
    if feats.is_empty() {
        None
    } else {
        Some(feats)
    }
}

/// Map a prompt `budget_tier` to a `CostConstraints` row.
fn cost_constraints_from_budget(budget_tier: Option<&str>) -> Option<CostConstraints> {
    match budget_tier {
        Some("cheap") => Some(CostConstraints {
            max_cost: Some(50.0),
            tier: Some("cheapest".to_string()),
        }),
        Some("standard") => Some(CostConstraints {
            max_cost: Some(100.0),
            tier: Some("balanced".to_string()),
        }),
        Some("premium") => Some(CostConstraints {
            max_cost: None,
            tier: Some("premium".to_string()),
        }),
        _ => None,
    }
}

/// 26-char Crockford-base32 deterministic id from (run_id + feedback_id + "eval").
fn derive_eval_id(run_id: &RunId, feedback_id: &crate::glacier::schemas::FeedbackId) -> EvalId {
    const ALPHA: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut hasher = Sha256::new();
    hasher.update(run_id.0.as_bytes());
    hasher.update(b":");
    hasher.update(feedback_id.0.as_bytes());
    hasher.update(b":eval");
    let digest = hasher.finalize();
    let mut out = String::with_capacity(26);
    for i in 0..26 {
        let byte = digest[i % digest.len()];
        let idx = ((byte as usize).wrapping_add(i.wrapping_mul(31))) & 0x1F;
        out.push(ALPHA[idx] as char);
    }
    EvalId::new(out)
}

/// `$GLACIER_COMPUTED_AT` override falls back to `iso_now()`.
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
            let p = std::env::temp_dir().join(format!("glacier-export-evals-{pid}-{tag}-{n}"));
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
        approved_for_eval: Option<bool>,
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
            approved_for_training: None,
            approved_for_eval,
            created_at: "2026-05-29T00:00:00.000Z".to_string(),
        }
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
        budget_tier: Option<&str>,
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
            aspect_ratio: Some("16:9".to_string()),
            duration_seconds: Some(8),
            input_type: Some("text_to_video".to_string()),
            budget_tier: budget_tier.map(|s| s.to_string()),
            ..VideoPrompt::default()
        };
        let model = ProviderModel {
            model_id: model_id.clone(),
            name: "Runway Gen3 Style".to_string(),
            strengths: vec!["photorealism".to_string()],
            quality_tier: Some("high".to_string()),
            cost_tier: Some("high".to_string()),
            ..ProviderModel::default()
        };
        let mut runs: Vec<GenerationRun> = Vec::new();
        for op in ops {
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
    fn not_approved_for_eval_excluded() {
        let tmp = TmpDir::new("not-approved");
        // High axis scores but approved_for_eval is None or false.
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
        let (op_p, runs_p, prompts_p, models_p) =
            fixtures(tmp.path(), &[op_none, op_false], Some("standard"));
        let out_p = tmp.path().join("eval.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &op_p, &runs_p, &prompts_p, &models_p, &out_p).expect("run ok");
        let text = std::fs::read_to_string(&out_p).unwrap();
        assert_eq!(
            text.lines().filter(|l| !l.trim().is_empty()).count(),
            0,
            "expected no rows, got {:?}",
            text
        );
    }

    #[test]
    fn difficulty_buckets_from_axis_mean() {
        // hard = mean < 0.65
        assert_eq!(difficulty_bucket(0.5), "hard");
        assert_eq!(difficulty_bucket(0.0), "hard");
        // medium = 0.65 <= mean < 0.85
        assert_eq!(difficulty_bucket(0.65), "medium");
        assert_eq!(difficulty_bucket(0.84999), "medium");
        // easy = mean >= 0.85
        assert_eq!(difficulty_bucket(0.85), "easy");
        assert_eq!(difficulty_bucket(0.95), "easy");

        // Round-trip through the export so the bucket actually lands on the
        // emitted EvalCase.difficulty field.
        let tmp = TmpDir::new("difficulty");
        let op = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1FA",
            "01HZX2Y3K4M5N6P7Q8R9S0T1VA",
            Some(true),
            &[Some(0.95), Some(0.92), Some(0.90), None, None, None, None],
        );
        let (op_p, runs_p, prompts_p, models_p) = fixtures(tmp.path(), &[op], Some("standard"));
        let out_p = tmp.path().join("eval.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &op_p, &runs_p, &prompts_p, &models_p, &out_p).expect("run ok");
        let text = std::fs::read_to_string(&out_p).unwrap();
        let line = text.lines().next().expect("one row");
        let case: EvalCase = serde_json::from_str(line).expect("parse");
        assert_eq!(case.difficulty.as_deref(), Some("easy"));
    }

    #[test]
    fn cost_constraints_derived_from_budget_tier() {
        // unit table on the mapper itself
        let cheap = cost_constraints_from_budget(Some("cheap")).expect("cheap maps");
        assert_eq!(cheap.tier.as_deref(), Some("cheapest"));
        assert_eq!(cheap.max_cost, Some(50.0));

        let standard = cost_constraints_from_budget(Some("standard")).expect("standard maps");
        assert_eq!(standard.tier.as_deref(), Some("balanced"));
        assert_eq!(standard.max_cost, Some(100.0));

        let premium = cost_constraints_from_budget(Some("premium")).expect("premium maps");
        assert_eq!(premium.tier.as_deref(), Some("premium"));
        assert_eq!(premium.max_cost, None);

        assert!(cost_constraints_from_budget(None).is_none());
        assert!(cost_constraints_from_budget(Some("other")).is_none());

        // Round-trip through the export so the emitted EvalCase carries the
        // mapped tier + max_cost.
        let tmp = TmpDir::new("cost");
        let op = make_op_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1FB",
            "01HZX2Y3K4M5N6P7Q8R9S0T1VB",
            Some(true),
            &[Some(0.7), Some(0.7), Some(0.7), None, None, None, None],
        );
        let (op_p, runs_p, prompts_p, models_p) = fixtures(tmp.path(), &[op], Some("premium"));
        let out_p = tmp.path().join("eval.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &op_p, &runs_p, &prompts_p, &models_p, &out_p).expect("run ok");
        let text = std::fs::read_to_string(&out_p).unwrap();
        let line = text.lines().next().expect("one row");
        let case: EvalCase = serde_json::from_str(line).expect("parse");
        let cc = case.cost_constraints.expect("populated");
        assert_eq!(cc.tier.as_deref(), Some("premium"));
        assert_eq!(cc.max_cost, None);
        // quality_constraints derived from model's quality_tier ("high").
        let qc = case.quality_constraints.expect("populated");
        assert_eq!(qc.min_quality_tier.as_deref(), Some("high"));
        assert_eq!(qc.min_reward, Some(0.7));
    }

    #[test]
    fn roundtrip_on_inline_jsonl_yields_at_least_one_eval() {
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
        let (op_p, runs_p, prompts_p, models_p) = fixtures(tmp.path(), &[op], Some("standard"));
        let out_p = tmp.path().join("eval.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &op_p, &runs_p, &prompts_p, &models_p, &out_p).expect("run ok");
        let text = std::fs::read_to_string(&out_p).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert!(!lines.is_empty(), "expected at least one row");
        let case: EvalCase = serde_json::from_str(lines[0]).expect("deserialize");
        case.validate().expect("emitted case must validate");
        assert_eq!(case.intended_winner.as_str(), "runway_gen3_style");
        assert_eq!(case.use_case, "cinematic_scene");
        assert_eq!(case.eval_id.0.len(), 26);
        assert!(case.expected_routing_behavior.is_some());
        assert!(case
            .expected_routing_behavior
            .as_deref()
            .unwrap()
            .contains("Runway Gen3 Style"));
        assert!(case.features.is_some());
        let feats = case.features.as_ref().unwrap();
        assert_eq!(
            feats.get("aspect_ratio"),
            Some(&serde_json::Value::String("16:9".to_string()))
        );
        assert_eq!(
            feats.get("budget_tier"),
            Some(&serde_json::Value::String("standard".to_string()))
        );
        // Quality constraints carry the model's denormalized tier.
        let qc = case.quality_constraints.expect("populated");
        assert_eq!(qc.min_quality_tier.as_deref(), Some("high"));
    }

    #[test]
    fn derive_eval_id_is_deterministic_and_shaped() {
        let id1 = derive_eval_id(
            &RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            &FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1"),
        );
        let id2 = derive_eval_id(
            &RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            &FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1"),
        );
        assert_eq!(id1, id2);
        assert_eq!(id1.0.len(), 26);
        const ALPHA: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        for c in id1.0.chars() {
            assert!(ALPHA.contains(c), "char {c} not in Crockford base32");
        }
        // Different from SFT-derived id (uses "eval" suffix).
        let other = derive_eval_id(
            &RunId::new("01HZX2Y3K4M5N6P7Q8R9S0T1V2"),
            &FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F2"),
        );
        assert_ne!(id1, other);
    }
}
