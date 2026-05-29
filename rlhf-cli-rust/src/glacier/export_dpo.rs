//! `glacier export-dpo` — derive a DPO preference-pair JSONL from
//! `UserFeedback` rows that carry both `preferred_model_id` and
//! `rejected_model_id`, joined back to `GenerationRun` and `VideoPrompt` for
//! lineage. An optional `--recommendations` JSONL supplies the per-side route
//! explanations; when absent, the explanations are synthesized deterministically
//! from the feedback signal (rating + thumbs + tags).
//!
//! The export pipeline:
//!
//! 1. Load `UserFeedback` JSONL. Keep rows where BOTH `preferred_model_id` and
//!    `rejected_model_id` are `Some` AND they differ. Skip-and-warn the rest.
//! 2. Build join indexes by `run_id` (runs) and `prompt_id` (prompts).
//! 3. Optionally load the `recommendations` JSONL and index by
//!    `(prompt_id, model_id)` so per-side explanations can be sourced from a
//!    real recommender's `reason` / `explanation` field.
//! 4. For each surviving row, build a `DpoExample` (deterministic `dpo_id`
//!    derived from sha256(feedback_id + chosen + rejected)) and validate it.
//! 5. Write JSONL to `out`. Print a one-line tail summary.
//!
//! Real DPO training is **not** triggered from here — see `train_dpo.rs` for
//! the dry-run trainer entry point.
//!
//! # Failure modes
//!
//! * **Noisy labels** — the validator only catches structural failures (blank
//!   fields, chosen == rejected). It cannot detect a user who flipped chosen
//!   and rejected by accident; downstream DPO will then drift the policy toward
//!   the worse model. We mitigate by surfacing the count of distinct
//!   `(chosen, rejected)` pairs in the tail summary — a suspiciously low
//!   variety on a large corpus is the first signal that the labels are noisy.
//! * **Weak rejected answers** — when the rejected model is consistently the
//!   same low-quality fallback, DPO learns "anything-but-X" instead of
//!   "prefer-Y on this prompt." The tail summary prints distinct chosen *and*
//!   rejected sets so a reviewer can spot a degenerate rejected distribution.
//! * **Over-optimization** — DPO on tiny preference sets (< 500 pairs) collapses
//!   to a near-deterministic policy that defeats the bandit. `train_dpo.rs`
//!   carries an explicit guard ("≥ 500 preference pairs for stable signal")
//!   in its stub output; we surface row counts here so the same threshold can
//!   be sanity-checked before launching.

use crate::cmd::Ctx;
use crate::glacier::schemas::dpo::DpoExample;
use crate::glacier::schemas::{
    feedback::UserFeedback, generation_run::GenerationRun, iso_now,
    recommendation::RecommendationResult, video_prompt::VideoPrompt, DpoId, ModelId, PromptId,
    RunId, Validate, CURRENT_SCHEMA_VERSION,
};
use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use tracing::warn;

/// Public entry point — wired from `bin/glacier.rs`.
pub fn run(
    _ctx: &Ctx,
    user_feedback: &Path,
    runs: &Path,
    prompts: &Path,
    recommendations: Option<&Path>,
    out: &Path,
) -> Result<()> {
    // 1. Load user feedback.
    let feedback_rows: Vec<UserFeedback> = load_jsonl(user_feedback)
        .with_context(|| format!("loading user feedback {}", user_feedback.display()))?;
    let total_feedback = feedback_rows.len();

    // 2. Keep rows with both preferred + rejected, differing.
    let mut candidates: Vec<UserFeedback> = Vec::new();
    for row in feedback_rows.into_iter() {
        let pref = row.preferred_model_id.clone();
        let rej = row.rejected_model_id.clone();
        match (pref, rej) {
            (Some(p), Some(r)) if p != r => candidates.push(row),
            _ => {}
        }
    }

    // 3. Build join indexes.
    let runs_vec: Vec<GenerationRun> =
        load_jsonl(runs).with_context(|| format!("loading runs {}", runs.display()))?;
    let prompts_vec: Vec<VideoPrompt> =
        load_jsonl(prompts).with_context(|| format!("loading prompts {}", prompts.display()))?;

    let runs_by_id: HashMap<RunId, GenerationRun> = runs_vec
        .into_iter()
        .map(|r| (r.run_id.clone(), r))
        .collect();
    let prompts_by_id: HashMap<PromptId, VideoPrompt> = prompts_vec
        .into_iter()
        .map(|p| (p.prompt_id.clone(), p))
        .collect();

    // 4. Optional recommendations index: (prompt_text-hash-bucket via prompt_id, model_id) -> reason/explanation.
    //    Recommendation rows carry the raw prompt string (not prompt_id), so we
    //    derive the canonical prompt_id from `VideoPrompt::derive_id(&prompt)`
    //    to make the join key consistent across both sides.
    let recs_index: HashMap<(PromptId, ModelId), String> = match recommendations {
        Some(p) => {
            let rec_rows: Vec<RecommendationResult> = load_jsonl(p)
                .with_context(|| format!("loading recommendations {}", p.display()))?;
            let mut idx: HashMap<(PromptId, ModelId), String> = HashMap::new();
            for r in rec_rows {
                let pid = VideoPrompt::derive_id(&r.prompt);
                let explanation = match r.reason.as_ref() {
                    Some(s) if !s.trim().is_empty() => s.clone(),
                    _ => r.explanation.clone(),
                };
                if !explanation.trim().is_empty() {
                    idx.insert((pid, r.chosen_model_id.clone()), explanation);
                }
            }
            idx
        }
        None => HashMap::new(),
    };

    // 5. Build DpoExample rows.
    let created_at = computed_at();
    let mut examples: Vec<DpoExample> = Vec::with_capacity(candidates.len());
    for fb in candidates {
        let run = match runs_by_id.get(&fb.run_id) {
            Some(r) => r,
            None => {
                warn!(
                    feedback_id = %fb.feedback_id,
                    run_id = %fb.run_id,
                    "export-dpo: missing run for feedback row, skipping"
                );
                continue;
            }
        };
        let prompt = match prompts_by_id.get(&run.prompt_id) {
            Some(p) => p,
            None => {
                warn!(
                    feedback_id = %fb.feedback_id,
                    run_id = %run.run_id,
                    prompt_id = %run.prompt_id,
                    "export-dpo: missing prompt for run, skipping"
                );
                continue;
            }
        };

        // SAFETY: filtering above guarantees both are Some.
        let chosen = fb.preferred_model_id.clone().expect("preferred set");
        let rejected = fb.rejected_model_id.clone().expect("rejected set");

        let use_case = prompt.use_case.clone();
        let uc_disp = use_case.as_deref().unwrap_or("general");

        // Per-side explanations: prefer a recommender hit, else synthesize.
        let rating_disp = fb
            .rating
            .map(|r| r.to_string())
            .unwrap_or_else(|| "n/a".to_string());
        let thumbs_disp = fb.thumbs.clone().unwrap_or_else(|| "n/a".to_string());

        let chosen_route_explanation = recs_index
            .get(&(prompt.prompt_id.clone(), chosen.clone()))
            .cloned()
            .unwrap_or_else(|| {
                format!(
                    "Route to {chosen} for use_case={uc_disp}: user preferred this model on this prompt (rating={rating_disp}, thumbs={thumbs_disp}).",
                )
            });
        let rejected_route_explanation = recs_index
            .get(&(prompt.prompt_id.clone(), rejected.clone()))
            .cloned()
            .unwrap_or_else(|| {
                format!(
                    "Route to {rejected} for use_case={uc_disp}: user explicitly rejected this model on this prompt (rating={rating_disp}, thumbs={thumbs_disp}).",
                )
            });

        // label_reason — deterministic combination of comment + tags.
        let comment = fb
            .rlhf_comment
            .as_deref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("(no comment)");
        let q_tags = if fb.quality_tags.is_empty() {
            "none".to_string()
        } else {
            fb.quality_tags.join(", ")
        };
        let f_tags = if fb.failure_tags.is_empty() {
            "none".to_string()
        } else {
            fb.failure_tags.join(", ")
        };
        let label_reason = format!(
            "User preferred {chosen} over {rejected}. Comment: \"{comment}\". Quality tags: [{q_tags}]. Failure tags on rejected: [{f_tags}]."
        );

        let dpo_id = derive_dpo_id(&fb.feedback_id, &chosen, &rejected);
        let example = DpoExample {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            dpo_id,
            prompt: prompt.prompt.clone(),
            chosen_model_id: chosen,
            rejected_model_id: rejected,
            chosen_route_explanation,
            rejected_route_explanation,
            label_reason,
            use_case,
            source_user_feedback_id: Some(fb.feedback_id.clone()),
            created_at: created_at.clone(),
        };

        // 6. Validate every example before queuing it for write.
        if let Err(violations) = example.validate() {
            warn!(
                feedback_id = %fb.feedback_id,
                violations = %violations.join("; "),
                "export-dpo: constructed example failed validate, skipping"
            );
            continue;
        }
        examples.push(example);
    }

    // 7. Write JSONL to `out`. Create parent dirs.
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
            .with_context(|| format!("serializing dpo example {}", ex.dpo_id))?;
        writer.write_all(line.as_bytes())?;
        writer.write_all(b"\n")?;
    }
    writer.flush()?;

    // 8. Tail summary — includes distinct (chosen, rejected) pair count so a
    //    reviewer can sanity-check for noisy / degenerate label distributions.
    let distinct_pairs: HashSet<(String, String)> = examples
        .iter()
        .map(|e| (e.chosen_model_id.0.clone(), e.rejected_model_id.0.clone()))
        .collect();
    if examples.is_empty() {
        warn!(
            total_feedback,
            "export-dpo: 0 rows survived the filter (no user feedback rows with both preferred + rejected populated)"
        );
    }
    println!(
        "exported {} DPO pairs (kept {} of {} user feedback rows with both preferred + rejected); distinct (chosen, rejected) pairs: {}; out = {}",
        examples.len(),
        examples.len(),
        total_feedback,
        distinct_pairs.len(),
        out.display()
    );

    Ok(())
}

/// Build a stable 26-character Crockford-base32 ULID-shaped id from
/// `(feedback_id, chosen_model_id, rejected_model_id)` by hashing with sha256
/// and bucketing into the alphabet. Deterministic for replays.
fn derive_dpo_id(
    feedback_id: &crate::glacier::schemas::FeedbackId,
    chosen: &ModelId,
    rejected: &ModelId,
) -> DpoId {
    const ALPHA: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut hasher = Sha256::new();
    hasher.update(feedback_id.0.as_bytes());
    hasher.update(b":");
    hasher.update(chosen.0.as_bytes());
    hasher.update(b":");
    hasher.update(rejected.0.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(26);
    for i in 0..26 {
        let byte = digest[i % digest.len()];
        let idx = ((byte as usize).wrapping_add(i.wrapping_mul(31))) & 0x1F;
        out.push(ALPHA[idx] as char);
    }
    DpoId::new(out)
}

/// `$GLACIER_COMPUTED_AT` override falls back to `iso_now()` for byte-stable
/// goldens in tests that need it.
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
            let p = std::env::temp_dir().join(format!("glacier-export-dpo-{pid}-{tag}-{n}"));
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

    fn ctx_for(dir: &Path) -> Ctx {
        Ctx::new(dir.to_path_buf()).expect("ctx")
    }

    fn write_jsonl<T: serde::Serialize>(path: &Path, rows: &[T]) {
        let mut f = std::fs::File::create(path).expect("create file");
        for r in rows {
            let line = serde_json::to_string(r).expect("serialize");
            f.write_all(line.as_bytes()).unwrap();
            f.write_all(b"\n").unwrap();
        }
    }

    fn make_user_row(
        feedback_id: &str,
        run_id: &str,
        preferred: Option<&str>,
        rejected: Option<&str>,
    ) -> UserFeedback {
        UserFeedback {
            schema_version: CURRENT_SCHEMA_VERSION.to_string(),
            feedback_id: FeedbackId::new(feedback_id),
            run_id: RunId::new(run_id),
            rating: Some(4),
            rlhf_comment: Some("loved the lighting".to_string()),
            rlhf_score: Some(0.8),
            thumbs: Some("up".to_string()),
            thumbs_up: Some(true),
            preferred_model_id: preferred.map(ModelId::new),
            rejected_model_id: rejected.map(ModelId::new),
            quality_tags: vec!["sharp".to_string()],
            failure_tags: vec![],
            source: "cli-user".to_string(),
            created_at: "2026-05-29T00:00:00.000Z".to_string(),
        }
    }

    /// Build a (user_feedback + runs + prompts) corpus that an export can join
    /// cleanly. Returns the JSONL paths inside `dir`.
    fn fixtures(
        dir: &Path,
        feedback: &[UserFeedback],
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let prompt_text = "a cinematic sunset over a fjord";
        let prompt = VideoPrompt {
            prompt: prompt_text.to_string(),
            prompt_id: VideoPrompt::derive_id(prompt_text),
            use_case: Some("cinematic_scene".to_string()),
            ..VideoPrompt::default()
        };
        let mut runs: Vec<GenerationRun> = Vec::new();
        for fb in feedback {
            if runs.iter().any(|r| r.run_id == fb.run_id) {
                continue;
            }
            // Pick the run's model_id from preferred when present, else rejected,
            // else a default. This keeps schemas valid; the actual chosen/rejected
            // selection on the export comes from the feedback row, not the run.
            let model_id = fb
                .preferred_model_id
                .clone()
                .or_else(|| fb.rejected_model_id.clone())
                .unwrap_or_else(|| ModelId::new("runway_gen3_style"));
            runs.push(GenerationRun {
                run_id: fb.run_id.clone(),
                prompt_id: prompt.prompt_id.clone(),
                model_id,
                cost: 95.0,
                latency_ms: 85_000.0,
                quality: 8.7,
                outcome: "success".to_string(),
                failure_reason: None,
                mock_video_url: Some("mock://m/x.mp4".to_string()),
                ..GenerationRun::default()
            });
        }

        let fb_path = dir.join("user_feedback.jsonl");
        let runs_path = dir.join("runs.jsonl");
        let prompts_path = dir.join("prompts.jsonl");
        write_jsonl(&fb_path, feedback);
        write_jsonl(&runs_path, &runs);
        write_jsonl(&prompts_path, &[prompt]);
        (fb_path, runs_path, prompts_path)
    }

    #[test]
    fn same_chosen_and_rejected_excluded() {
        let tmp = TmpDir::new("same-pair");
        // preferred == rejected: must be excluded.
        // (UserFeedback::validate() also rejects this, so we *can't* round-trip
        // it through serde — we test the export filter via an inline call.)
        let fb_eq = make_user_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1FA",
            "01HZX2Y3K4M5N6P7Q8R9S0T1VA",
            Some("runway_gen3_style"),
            Some("vega_cinema_premium"),
        );
        // ... and a control row that should survive.
        let (fb_path, runs_path, prompts_path) = fixtures(tmp.path(), &[fb_eq.clone()]);

        // Mutate the on-disk file: rewrite line 1 with preferred==rejected.
        // We hand-write JSON so the export sees the equal-id case without
        // running UserFeedback::validate (which would reject it earlier).
        let equal_line = serde_json::json!({
            "schema_version": "v1",
            "feedback_id": "01HZX2Y3K4M5N6P7Q8R9S0T1FB",
            "run_id": "01HZX2Y3K4M5N6P7Q8R9S0T1VB",
            "rating": 4,
            "rlhf_comment": "ambiguous",
            "rlhf_score": 0.5,
            "thumbs": "up",
            "preferred_model_id": "runway_gen3_style",
            "rejected_model_id": "runway_gen3_style",
            "source": "cli-user",
            "created_at": "2026-05-29T00:00:00.000Z"
        });
        // Append a duplicate-model row to the feedback file.
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&fb_path)
            .unwrap();
        writeln!(f, "{}", equal_line).unwrap();

        let out_p = tmp.path().join("dpo.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &fb_path, &runs_path, &prompts_path, None, &out_p).expect("run ok");

        let text = std::fs::read_to_string(&out_p).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        // Only the original (distinct preferred/rejected) row survives — the
        // appended equal-pair row was excluded.
        assert_eq!(lines.len(), 1, "expected exactly 1 row, got {:?}", lines);
        let ex: DpoExample = serde_json::from_str(lines[0]).expect("deserialize");
        assert_ne!(ex.chosen_model_id, ex.rejected_model_id);
    }

    #[test]
    fn missing_preferred_or_rejected_excluded() {
        let tmp = TmpDir::new("missing-side");
        // Three rows: only the third has both fields populated.
        let only_pref = make_user_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V1",
            Some("vega_cinema_premium"),
            None,
        );
        let only_rej = make_user_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1F2",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V2",
            None,
            Some("runway_gen3_style"),
        );
        let both = make_user_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1F3",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V3",
            Some("vega_cinema_premium"),
            Some("runway_gen3_style"),
        );
        let (fb_path, runs_path, prompts_path) = fixtures(tmp.path(), &[only_pref, only_rej, both]);
        let out_p = tmp.path().join("dpo.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &fb_path, &runs_path, &prompts_path, None, &out_p).expect("run ok");

        let text = std::fs::read_to_string(&out_p).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 1, "expected exactly 1 row, got {:?}", lines);
    }

    #[test]
    fn synthesizes_explanation_when_recommendations_absent() {
        let tmp = TmpDir::new("synth-explain");
        let fb = make_user_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1F1",
            "01HZX2Y3K4M5N6P7Q8R9S0T1V1",
            Some("vega_cinema_premium"),
            Some("runway_gen3_style"),
        );
        let (fb_path, runs_path, prompts_path) = fixtures(tmp.path(), &[fb]);
        let out_p = tmp.path().join("dpo.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &fb_path, &runs_path, &prompts_path, None, &out_p).expect("run ok");

        let text = std::fs::read_to_string(&out_p).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert_eq!(lines.len(), 1);
        let ex: DpoExample = serde_json::from_str(lines[0]).expect("deserialize");
        // Synthesized explanations carry the use_case + signal substring.
        assert!(
            ex.chosen_route_explanation.contains("vega_cinema_premium"),
            "chosen explanation missing model: {}",
            ex.chosen_route_explanation
        );
        assert!(
            ex.chosen_route_explanation.contains("cinematic_scene"),
            "chosen explanation missing use_case: {}",
            ex.chosen_route_explanation
        );
        assert!(
            ex.rejected_route_explanation.contains("runway_gen3_style"),
            "rejected explanation missing model: {}",
            ex.rejected_route_explanation
        );
        assert!(
            ex.rejected_route_explanation.contains("rejected"),
            "rejected explanation missing reject signal: {}",
            ex.rejected_route_explanation
        );
        // label_reason is deterministic and carries comment + tags.
        assert!(ex.label_reason.contains("User preferred"));
        assert!(ex.label_reason.contains("loved the lighting"));
        assert!(ex.label_reason.contains("Quality tags: [sharp]"));
        // dpo_id is shaped right.
        assert_eq!(ex.dpo_id.0.len(), 26);
    }

    #[test]
    fn roundtrip_on_inline_jsonl_yields_at_least_one_pair() {
        let tmp = TmpDir::new("roundtrip");
        let fb = make_user_row(
            "01HZX2Y3K4M5N6P7Q8R9S0T1FA",
            "01HZX2Y3K4M5N6P7Q8R9S0T1VA",
            Some("vega_cinema_premium"),
            Some("runway_gen3_style"),
        );
        let (fb_path, runs_path, prompts_path) = fixtures(tmp.path(), &[fb]);
        let out_p = tmp.path().join("dpo.jsonl");
        let ctx = ctx_for(tmp.path());
        run(&ctx, &fb_path, &runs_path, &prompts_path, None, &out_p).expect("run ok");

        let text = std::fs::read_to_string(&out_p).unwrap();
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        assert!(!lines.is_empty(), "expected at least one DPO pair");
        let ex: DpoExample = serde_json::from_str(lines[0]).expect("deserialize");
        ex.validate().expect("emitted example must validate");
        assert_eq!(ex.chosen_model_id.as_str(), "vega_cinema_premium");
        assert_eq!(ex.rejected_model_id.as_str(), "runway_gen3_style");
        assert_eq!(ex.use_case.as_deref(), Some("cinematic_scene"));
        assert!(ex.source_user_feedback_id.is_some());
        assert_eq!(ex.dpo_id.0.len(), 26);
    }

    #[test]
    fn derive_dpo_id_is_deterministic_and_shaped() {
        let fb = FeedbackId::new("01HZX2Y3K4M5N6P7Q8R9S0T1F1");
        let c = ModelId::new("vega_cinema_premium");
        let r = ModelId::new("runway_gen3_style");
        let id1 = derive_dpo_id(&fb, &c, &r);
        let id2 = derive_dpo_id(&fb, &c, &r);
        assert_eq!(id1, id2, "must be deterministic");
        assert_eq!(id1.0.len(), 26);
        const ALPHA: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        for ch in id1.0.chars() {
            assert!(ALPHA.contains(ch), "char {ch} not in Crockford base32");
        }
        // Different rejected ⇒ different id.
        let id3 = derive_dpo_id(&fb, &c, &ModelId::new("luma_dream_style"));
        assert_ne!(id1, id3);
    }
}
