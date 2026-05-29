//! `glacier recommend <PROMPT> [--use-case <NAME>] [--simulated-now <ISO8601>]`
//! — UCB1 + drift-aware video-model selection.
//!
//! Mirrors the bandit + explanation surface of
//! `apps/router-rust/src/{main.rs,reward.rs,explain.rs,drift.rs}` but operates
//! over the local SQLite `model_priors` table instead of Postgres.
//!
//! ## Algorithm (per request)
//!
//! 1. Resolve `use_case`: explicit `--use-case` wins; otherwise fall back to
//!    `use_case_heuristic::infer_use_case(prompt)` — which yields `"general"`
//!    for unmatched prompts.
//! 2. Pull candidates from `model_priors` matching that `use_case`. Zero rows
//!    → fall back to the 5-row `__base__` catalog and treat each as
//!    `avg_reward = base_quality / 10.0, count = 0`. Adds a
//!    `note: no_history_for_use_case` to the explanation.
//! 3. Hard filter on `base_reliability >= GLACIER_RELIABILITY_FLOOR`
//!    (default 0.75). If this empties the set, fall back to the unfiltered
//!    set and add `note: reliability_floor_relaxed`.
//! 4. Per candidate compute drift-boosted β and UCB1 uncertainty:
//!       drift          = drift_score.unwrap_or(0.0)
//!       effective_β    = clamp(β * (1 + ρ * drift), β_min, β_max)
//!       total_pulls    = max(1, Σ count)
//!       uncertainty    = sqrt(ln(total_pulls) / max(1, count))
//!       ucb_score      = avg_reward + effective_β * uncertainty
//! 5. Sort by `(-ucb_score, model_id ASC)` — model_id ASC is the deterministic
//!    tie-break.
//! 6. `confidence`:
//!       n == 1            → 1.0
//!       gap / max(top, .01) clamped to [0, 1]
//! 7. INSERT a row into `recommendations`.
//!
//! ## Determinism contract
//!
//! Same prompt + same priors + same `--simulated-now` ⇒ bit-identical stdout.
//! No wall-clock reads outside of `created_at`-when-no-`--simulated-now`.

use crate::cmd::Ctx;
use crate::glacier::intent_heuristic::classify_intent;
use crate::glacier::schemas::recommendation::{CandidateRank, RecommendationResult};
use crate::glacier::schemas::routing::RoutingStats;
use crate::glacier::schemas::{RecommendationId, Validate};
use crate::glacier::use_case_heuristic::infer_use_case;
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::params;
use std::collections::HashMap;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use ulid::Ulid;

// ── Env knobs ─────────────────────────────────────────────────────────────────
// Names + defaults mirror `apps/router-rust/src/main.rs::load_adaptive_config`.

const DEFAULT_BETA: f64 = 0.25;
const DEFAULT_BETA_MIN: f64 = 0.02;
const DEFAULT_BETA_MAX: f64 = 1.50;
const DEFAULT_DRIFT_RHO: f64 = 0.20;
const DEFAULT_RELIABILITY_FLOOR: f64 = 0.75;

/// Tunable knobs, snapshot once per CLI invocation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Knobs {
    pub beta: f64,
    pub beta_min: f64,
    pub beta_max: f64,
    pub drift_rho: f64,
    pub reliability_floor: f64,
}

impl Knobs {
    /// Read knobs from env vars, applying the same defaults as router-rust.
    pub(crate) fn from_env() -> Self {
        let beta_min = parse_f64_env("GLACIER_BETA_MIN", DEFAULT_BETA_MIN);
        let beta_max = parse_f64_env("GLACIER_BETA_MAX", DEFAULT_BETA_MAX);
        // β is clamped to [beta_min, beta_max] up front so the per-candidate
        // drift adjustment can never read a wildly out-of-range base value.
        let beta_raw = parse_f64_env("GLACIER_UCB_BETA", DEFAULT_BETA);
        let beta = beta_raw.clamp(beta_min, beta_max);
        Self {
            beta,
            beta_min,
            beta_max,
            drift_rho: parse_f64_env("GLACIER_DRIFT_RHO", DEFAULT_DRIFT_RHO),
            reliability_floor: parse_f64_env(
                "GLACIER_RELIABILITY_FLOOR",
                DEFAULT_RELIABILITY_FLOOR,
            ),
        }
    }
}

fn parse_f64_env(key: &str, default: f64) -> f64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(default)
}

// ── Candidate model ───────────────────────────────────────────────────────────

/// One eligible model under consideration. Both the historical-priors path
/// and the catalog-fallback path produce these.
#[derive(Debug, Clone)]
pub(crate) struct Candidate {
    pub model_id: String,
    pub name: String,
    pub avg_reward: f64,
    pub count: i64,
    pub drift_score: Option<f64>,
    pub base_reliability: f64,
}

/// Computed UCB record for a single candidate.
#[derive(Debug, Clone)]
pub(crate) struct Scored {
    pub model_id: String,
    pub name: String,
    pub avg_reward: f64,
    pub count: i64,
    pub drift: f64,
    pub effective_beta: f64,
    pub uncertainty: f64,
    pub ucb_score: f64,
}

// ── Entry point ───────────────────────────────────────────────────────────────

pub fn run(
    ctx: &Ctx,
    prompt: &str,
    use_case: Option<&str>,
    simulated_now: Option<DateTime<Utc>>,
) -> Result<()> {
    let knobs = Knobs::from_env();
    let resolved_uc = resolve_use_case(prompt, use_case);

    let conn = ctx.db()?;
    let (candidates, used_catalog_fallback) = load_candidates(&conn, &resolved_uc)?;

    if candidates.is_empty() {
        anyhow::bail!(
            "no candidates available — neither use_case '{}' nor __base__ catalog returned rows",
            resolved_uc
        );
    }

    let (filtered, used_relax) = apply_reliability_floor(&candidates, knobs.reliability_floor);
    let scored = score_candidates(&filtered, &knobs);

    let chosen = scored
        .first()
        .expect("score_candidates returns non-empty when input non-empty");
    let fallback = scored.get(1).cloned();
    let confidence = confidence_for(&scored);

    let mut notes: Vec<&str> = Vec::new();
    if used_catalog_fallback {
        notes.push("no_history_for_use_case");
    }
    if used_relax {
        notes.push("reliability_floor_relaxed");
    }

    let explanation =
        render_explanation(chosen, fallback.as_ref(), confidence, &notes, &resolved_uc);
    println!("{}", explanation);

    let rec_id = Ulid::new().to_string();
    let created_at = simulated_now.unwrap_or_else(Utc::now).to_rfc3339();
    conn.execute(
        "INSERT INTO recommendations (
            rec_id, prompt, use_case, chosen_model_id, fallback_model_id,
            confidence, explanation, created_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            rec_id,
            prompt,
            resolved_uc,
            chosen.model_id,
            fallback.as_ref().map(|f| f.model_id.clone()),
            confidence,
            explanation,
            created_at,
        ],
    )?;

    Ok(())
}

// ── Internals (pub(crate) for tests) ──────────────────────────────────────────

pub(crate) fn resolve_use_case(prompt: &str, override_uc: Option<&str>) -> String {
    match override_uc {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => infer_use_case(prompt),
    }
}

/// Load eligible candidates for the given use_case. Returns
/// `(candidates, used_catalog_fallback)`. When the use_case has no history,
/// the 5 `__base__` rows become candidates with `count=0` and
/// `avg_reward = base_quality / 10.0`.
pub(crate) fn load_candidates(
    conn: &rusqlite::Connection,
    use_case: &str,
) -> Result<(Vec<Candidate>, bool)> {
    let direct = query_candidates_for_use_case(conn, use_case)?;
    if !direct.is_empty() {
        return Ok((direct, false));
    }
    let catalog = query_catalog_candidates(conn)?;
    Ok((catalog, true))
}

fn query_candidates_for_use_case(
    conn: &rusqlite::Connection,
    use_case: &str,
) -> Result<Vec<Candidate>> {
    let mut stmt = conn.prepare(
        "SELECT model_id, name, avg_reward, count, drift_score, base_reliability,
                base_quality
         FROM model_priors
         WHERE use_case = ?1
         ORDER BY model_id ASC",
    )?;
    let rows = stmt.query_map([use_case], |r| {
        let model_id: String = r.get(0)?;
        let name: Option<String> = r.get(1)?;
        let avg_reward: Option<f64> = r.get(2)?;
        let count: i64 = r.get(3)?;
        let drift_score: Option<f64> = r.get(4)?;
        let base_reliability: Option<f64> = r.get(5)?;
        let base_quality: Option<f64> = r.get(6)?;
        Ok((
            model_id,
            name,
            avg_reward,
            count,
            drift_score,
            base_reliability,
            base_quality,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (model_id, name, avg_reward, count, drift_score, base_reliability, base_quality) =
            row.context("reading model_priors row")?;
        // avg_reward may legitimately be NULL on a freshly-inserted bucket
        // (e.g. count=0 catalog). Fall back to base_quality/10 so candidates
        // still surface, mirroring the catalog-fallback math.
        let resolved_reward = avg_reward.unwrap_or_else(|| base_quality.unwrap_or(0.0) / 10.0);
        out.push(Candidate {
            model_id: model_id.clone(),
            name: name.unwrap_or(model_id),
            avg_reward: resolved_reward,
            count,
            drift_score,
            base_reliability: base_reliability.unwrap_or(0.0),
        });
    }
    Ok(out)
}

fn query_catalog_candidates(conn: &rusqlite::Connection) -> Result<Vec<Candidate>> {
    let mut stmt = conn.prepare(
        "SELECT model_id, name, base_quality, base_reliability
         FROM model_priors
         WHERE use_case = '__base__'
         ORDER BY model_id ASC",
    )?;
    let rows = stmt.query_map([], |r| {
        let model_id: String = r.get(0)?;
        let name: Option<String> = r.get(1)?;
        let base_quality: Option<f64> = r.get(2)?;
        let base_reliability: Option<f64> = r.get(3)?;
        Ok((model_id, name, base_quality, base_reliability))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (model_id, name, base_quality, base_reliability) =
            row.context("reading __base__ row")?;
        let bq = base_quality.unwrap_or(0.0);
        out.push(Candidate {
            model_id: model_id.clone(),
            name: name.unwrap_or(model_id),
            avg_reward: (bq / 10.0).clamp(0.0, 1.0),
            count: 0,
            drift_score: None,
            base_reliability: base_reliability.unwrap_or(0.0),
        });
    }
    Ok(out)
}

/// Apply the reliability floor; if it empties the set, fall back to the
/// unfiltered set and flag that the relax-note should be added.
pub(crate) fn apply_reliability_floor(
    candidates: &[Candidate],
    floor: f64,
) -> (Vec<Candidate>, bool) {
    let kept: Vec<Candidate> = candidates
        .iter()
        .filter(|c| c.base_reliability >= floor)
        .cloned()
        .collect();
    if kept.is_empty() {
        (candidates.to_vec(), true)
    } else {
        (kept, false)
    }
}

/// Compute UCB scores for every candidate and sort descending. Tie-break is
/// `model_id ASC` so the sort is deterministic.
pub(crate) fn score_candidates(candidates: &[Candidate], knobs: &Knobs) -> Vec<Scored> {
    let total_pulls = candidates
        .iter()
        .map(|c| c.count.max(0))
        .sum::<i64>()
        .max(1);
    let ln_total = (total_pulls as f64).ln();
    let mut scored: Vec<Scored> = candidates
        .iter()
        .map(|c| {
            let drift = c.drift_score.unwrap_or(0.0);
            let effective_beta = (knobs.beta * (1.0 + knobs.drift_rho * drift))
                .clamp(knobs.beta_min, knobs.beta_max);
            let count_for_div = c.count.max(1) as f64;
            // ln(total_pulls) >= 0 because total_pulls >= 1; sqrt of a
            // non-negative number is always defined.
            let uncertainty = (ln_total / count_for_div).max(0.0).sqrt();
            let ucb_score = c.avg_reward + effective_beta * uncertainty;
            Scored {
                model_id: c.model_id.clone(),
                name: c.name.clone(),
                avg_reward: c.avg_reward,
                count: c.count,
                drift,
                effective_beta,
                uncertainty,
                ucb_score,
            }
        })
        .collect();
    // Sort by (-ucb_score, model_id ASC) for byte-stable output.
    scored.sort_by(|a, b| {
        b.ucb_score
            .partial_cmp(&a.ucb_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.model_id.cmp(&b.model_id))
    });
    scored
}

pub(crate) fn confidence_for(scored: &[Scored]) -> f64 {
    match scored.len() {
        0 => 0.0,
        1 => 1.0,
        _ => {
            let top = scored[0].ucb_score;
            let runner = scored[1].ucb_score;
            let gap = top - runner;
            let denom = top.max(0.01);
            (gap / denom).clamp(0.0, 1.0)
        }
    }
}

/// Render the deterministic multi-line explanation block. The shape mirrors
/// the spirit of `apps/router-rust/src/explain.rs` while staying terse enough
/// to byte-diff under CI.
pub(crate) fn render_explanation(
    chosen: &Scored,
    fallback: Option<&Scored>,
    confidence: f64,
    notes: &[&str],
    use_case: &str,
) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(format!(
        "chosen: {} ({}) for use_case={}",
        chosen.model_id, chosen.name, use_case
    ));
    lines.push(format!(
        "reason: avg_reward={:.4}, count={}, drift={:.4}, effective_beta={:.4}, uncertainty={:.4}, ucb={:.4}",
        chosen.avg_reward,
        chosen.count,
        chosen.drift,
        chosen.effective_beta,
        chosen.uncertainty,
        chosen.ucb_score,
    ));
    if let Some(f) = fallback {
        lines.push(format!(
            "fallback: {} ({}), ucb={:.4}",
            f.model_id, f.name, f.ucb_score
        ));
    } else {
        lines.push("fallback: <none>".to_string());
    }
    lines.push(format!("confidence: {:.4}", confidence));
    lines.push("policy: ucb1+drift".to_string());
    for n in notes {
        lines.push(format!("note: {}", n));
    }
    lines.join("\n")
}

// ─────────────────────────────────────────────────────────────────────────────
// v2 mode — cost-aware deterministic ranker that consumes the v2 aggregator's
// JSONL output. Distinct from the v1 UCB+drift path above. v2 is triggered
// from `bin/glacier.rs::Cmd::Recommend` when `--stats <path>` is present.
//
// The v1 SQLite path is untouched: the recommender's behaviour for prompts
// that don't pass `--stats` is the same as before.
// ─────────────────────────────────────────────────────────────────────────────

/// Inputs for the v2 recommend path.
#[derive(Debug, Clone)]
pub struct V2Inputs {
    pub prompt: String,
    pub cost_mode: String,
    pub stats: PathBuf,
    pub out: Option<PathBuf>,
    pub use_case_override: Option<String>,
}

const COST_MODE_CHEAPEST: &str = "cheapest";
const COST_MODE_BALANCED: &str = "balanced";
const COST_MODE_PREMIUM: &str = "premium";

/// Top-level v2 dispatch — wired from `bin/glacier.rs`.
pub fn run_v2(ctx: &Ctx, inputs: V2Inputs) -> Result<()> {
    let prompt = inputs.prompt.trim().to_string();
    if prompt.is_empty() {
        bail!("--prompt must not be empty in v2 mode");
    }
    let cost_mode = inputs.cost_mode.clone();
    if !matches!(
        cost_mode.as_str(),
        COST_MODE_CHEAPEST | COST_MODE_BALANCED | COST_MODE_PREMIUM
    ) {
        bail!("invalid --cost-mode {cost_mode:?}; expected cheapest|balanced|premium",);
    }

    // 1. Load stats JSONL into memory.
    let stats = load_stats_jsonl(&inputs.stats)?;
    if stats.is_empty() {
        bail!("--stats file is empty: {}", inputs.stats.display());
    }

    // 2. Classify use_case + intent.
    let raw_use_case = match inputs.use_case_override.as_deref() {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => infer_use_case(&prompt),
    };
    // v1 -> v2 alias bridge: when the heuristic returns a legacy v1 bucket
    // that isn't represented in the supplied stats, fall back to the closest
    // v2 equivalent so the candidate pool is realistic. We only remap when
    // the original bucket is empty — otherwise the spec-mandated back-compat
    // (v1 buckets keep their semantics) holds.
    let use_case = remap_v1_to_v2_if_empty(&raw_use_case, &stats);
    let intent = classify_intent(&prompt, &use_case);

    // 3. Candidate selection with cascading fallback.
    let (candidates, fallback_note) = select_candidates(&stats, &use_case, &intent);
    if candidates.is_empty() {
        bail!("no routing-stats rows available; aggregator output may be empty");
    }

    tracing::info!(
        "recommend (v2): use_case={} intent={} cost_mode={} candidates={}",
        use_case,
        intent,
        cost_mode,
        candidates.len()
    );

    // 4. Score + rank.
    let ranked = score_and_rank(&candidates, &cost_mode);
    let top = ranked
        .first()
        .expect("rank slate non-empty when candidates non-empty");
    let runner_up = ranked.get(1).cloned();
    let confidence = confidence_v2(top.score, runner_up.as_ref().map(|r| r.score));

    // 5. Expected cost / latency from top.
    let chosen_stats = &candidates[top.idx];
    let expected_cost = chosen_stats.avg_cost.unwrap_or(chosen_stats.base_cost);
    let expected_latency_ms = chosen_stats
        .avg_latency_ms
        .unwrap_or(chosen_stats.base_latency_ms);

    // 6. Reason + tradeoffs.
    let reason = render_reason(chosen_stats, &use_case, &intent, &cost_mode, ranked.len());
    let tradeoffs = render_tradeoffs(
        &ranked,
        &candidates,
        &cost_mode,
        runner_up.as_ref().map(|r| r.idx),
    );

    // 7. Build candidates_ranked (top-up-to-5).
    let candidates_ranked = ranked
        .iter()
        .take(5)
        .map(|r| {
            let s = &candidates[r.idx];
            CandidateRank {
                rank: r.rank,
                model_id: s.model_id.clone(),
                score: round4(r.score),
                avg_cost: s.avg_cost.map(round4),
                avg_latency_ms: s.avg_latency_ms.map(round4),
                avg_reward: s.avg_reward.map(round4),
                sample_count: s.sample_count.or(Some(s.count)),
                note: r.note.clone(),
            }
        })
        .collect::<Vec<_>>();

    // 8. Build recommendation result. recommended_model_id == chosen_model_id
    //    so the schema cross-field rule passes.
    let chosen_model_id = chosen_stats.model_id.clone();
    let fallback_model_id = runner_up
        .as_ref()
        .map(|r| candidates[r.idx].model_id.clone());
    // Derive id + created_at from inputs so the JSON output is byte-stable
    // across re-runs with the same (prompt, stats, cost_mode). Override the
    // wall-clock with `$GLACIER_COMPUTED_AT` if you want a known value.
    let recommendation_id = RecommendationId::new(derive_recommendation_id(
        &prompt,
        &cost_mode,
        inputs.stats.to_string_lossy().as_ref(),
    ));
    let created_at = std::env::var("GLACIER_COMPUTED_AT")
        .ok()
        .unwrap_or_else(|| derive_created_at(&recommendation_id.0));
    let mut notes: Vec<String> = Vec::new();
    if let Some(n) = fallback_note {
        notes.push(n);
    }

    let explanation = format!(
        "v2 rank: chosen {} (score {:.4}) over {} candidates in use_case={} intent={} mode={}",
        chosen_model_id,
        top.score,
        candidates.len(),
        use_case,
        intent,
        cost_mode,
    );

    let rec = RecommendationResult {
        schema_version: crate::glacier::schemas::CURRENT_SCHEMA_VERSION.to_string(),
        recommendation_id: recommendation_id.clone(),
        prompt: prompt.clone(),
        use_case: use_case.clone(),
        chosen_model_id: chosen_model_id.clone(),
        fallback_model_id: fallback_model_id.clone(),
        confidence,
        explanation: explanation.clone(),
        policy: "v2_rank_cost_mode".to_string(),
        effective_beta: None,
        effective_epsilon: None,
        candidates_considered: candidates.len() as u32,
        notes,
        created_at,
        intent: Some(intent.clone()),
        cost_mode: Some(cost_mode.clone()),
        recommended_model_id: Some(chosen_model_id.clone()),
        confidence_score: Some(confidence),
        expected_cost: Some(round4(expected_cost)),
        expected_latency_ms: Some(round4(expected_latency_ms)),
        reason: Some(reason),
        tradeoffs,
        candidates_ranked,
    };
    if let Err(errs) = rec.validate() {
        bail!("v2 recommendation validation failed: {}", errs.join("; "));
    }

    tracing::info!(
        "recommend (v2): chosen={} confidence={:.4}",
        chosen_model_id,
        confidence
    );

    // 9. Persist into SQLite recommendations (v1-shape columns only).
    if let Ok(conn) = ctx.db() {
        let _ = conn.execute(
            "INSERT INTO recommendations (
                rec_id, prompt, use_case, chosen_model_id, fallback_model_id,
                confidence, explanation, created_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                rec.recommendation_id.as_str(),
                rec.prompt,
                rec.use_case,
                rec.chosen_model_id.as_str(),
                rec.fallback_model_id
                    .as_ref()
                    .map(|m| m.as_str().to_string()),
                rec.confidence,
                rec.explanation,
                rec.created_at,
            ],
        );
    }

    // 10. Emit JSONL.
    let line = serde_json::to_string(&rec)?;
    match inputs.out {
        Some(p) => {
            if let Some(parent) = p.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating {}", parent.display()))?;
            }
            let mut f =
                std::fs::File::create(&p).with_context(|| format!("creating {}", p.display()))?;
            f.write_all(line.as_bytes())?;
            f.write_all(b"\n")?;
        }
        None => {
            println!("{line}");
        }
    }
    Ok(())
}

/// Load `RoutingStats` from a JSONL file. Empty lines skipped.
fn load_stats_jsonl(path: &Path) -> Result<Vec<RoutingStats>> {
    let f =
        std::fs::File::open(path).with_context(|| format!("opening --stats {}", path.display()))?;
    let mut rows: Vec<RoutingStats> = Vec::new();
    for (idx, line) in BufReader::new(f).lines().enumerate() {
        let line = line.with_context(|| format!("reading line {}", idx + 1))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let row: RoutingStats = serde_json::from_str(trimmed).map_err(|e| {
            anyhow!(
                "{} line {}: invalid RoutingStats JSON: {e}",
                path.display(),
                idx + 1
            )
        })?;
        rows.push(row);
    }
    Ok(rows)
}

/// v1 -> v2 alias bridge. Only remaps when the original `raw` bucket has
/// zero rows in `stats`. Mapping table:
///   product_ad          -> product_ad (no-op; seed taxonomy keeps the name)
///   cinematic           -> cinematic_scene
///   social_reel         -> social_media_ad
///   talking_head        -> creator_short
///   character_animation -> creator_short
///   general             -> creator_short
pub(crate) fn remap_v1_to_v2_if_empty(raw: &str, stats: &[RoutingStats]) -> String {
    if stats.iter().any(|r| r.use_case == raw) {
        return raw.to_string();
    }
    let mapped = match raw {
        "cinematic" => "cinematic_scene",
        "social_reel" => "social_media_ad",
        "talking_head" => "creator_short",
        "character_animation" => "creator_short",
        "general" => "creator_short",
        other => other,
    };
    mapped.to_string()
}

/// Cascading candidate selection. Returns the chosen slate plus an optional
/// fallback note (`no_history_for_use_case` etc.).
pub(crate) fn select_candidates(
    stats: &[RoutingStats],
    use_case: &str,
    intent: &str,
) -> (Vec<RoutingStats>, Option<String>) {
    // 1. exact (use_case, intent)
    let exact: Vec<RoutingStats> = stats
        .iter()
        .filter(|r| r.use_case == use_case && r.intent.as_deref() == Some(intent))
        .cloned()
        .collect();
    if !exact.is_empty() {
        return (dedup_by_model(&exact), None);
    }
    // 2. (use_case, *)
    let uc_only: Vec<RoutingStats> = stats
        .iter()
        .filter(|r| r.use_case == use_case)
        .cloned()
        .collect();
    if !uc_only.is_empty() {
        return (
            dedup_by_model(&uc_only),
            Some("no_history_for_intent".to_string()),
        );
    }
    // 3. all rows
    let all: Vec<RoutingStats> = stats.iter().cloned().collect();
    (
        dedup_by_model(&all),
        Some("no_history_for_use_case".to_string()),
    )
}

/// Collapse multiple rows for the same `model_id` (different intents /
/// quality_tiers etc.) into one row whose numeric fields are sample-weighted
/// means. Keeps the ranker working on at-most-one-row-per-model slates so a
/// model can't dominate via duplicate buckets.
fn dedup_by_model(rows: &[RoutingStats]) -> Vec<RoutingStats> {
    let mut by_model: HashMap<String, Vec<&RoutingStats>> = HashMap::new();
    for r in rows {
        by_model
            .entry(r.model_id.as_str().to_string())
            .or_default()
            .push(r);
    }
    let mut out: Vec<RoutingStats> = Vec::with_capacity(by_model.len());
    let mut keys: Vec<String> = by_model.keys().cloned().collect();
    keys.sort();
    for k in keys {
        let group = &by_model[&k];
        if group.len() == 1 {
            out.push(group[0].clone());
            continue;
        }
        // Weighted by sample_count (fall back to count).
        let mut total_w = 0u32;
        let mut sum_reward = 0.0;
        let mut sum_cost = 0.0;
        let mut sum_lat = 0.0;
        let mut n_reward = 0u32;
        let mut n_cost = 0u32;
        let mut n_lat = 0u32;
        for r in group {
            let w = r.sample_count.unwrap_or(r.count).max(1);
            total_w += w;
            if let Some(ar) = r.avg_reward {
                sum_reward += ar * w as f64;
                n_reward += w;
            }
            if let Some(c) = r.avg_cost {
                sum_cost += c * w as f64;
                n_cost += w;
            }
            if let Some(l) = r.avg_latency_ms {
                sum_lat += l * w as f64;
                n_lat += w;
            }
        }
        let _ = total_w;
        let mut base = group[0].clone();
        base.avg_reward = if n_reward > 0 {
            Some(sum_reward / n_reward as f64)
        } else {
            None
        };
        base.avg_cost = if n_cost > 0 {
            Some(sum_cost / n_cost as f64)
        } else {
            None
        };
        base.avg_latency_ms = if n_lat > 0 {
            Some(sum_lat / n_lat as f64)
        } else {
            None
        };
        base.sample_count = Some(
            group
                .iter()
                .map(|r| r.sample_count.unwrap_or(r.count))
                .sum(),
        );
        base.count = group.iter().map(|r| r.count).sum();
        out.push(base);
    }
    // Deterministic order by model_id ascending — every downstream sort
    // tie-breaks the same way regardless of input order.
    out.sort_by(|a, b| a.model_id.as_str().cmp(b.model_id.as_str()));
    out
}

/// Per-candidate ranking result, indexed back into the slate by `idx`.
#[derive(Debug, Clone)]
pub(crate) struct RankedV2 {
    pub idx: usize,
    pub rank: u32,
    pub score: f64,
    pub note: Option<String>,
}

fn quality_tier_weight(tier: Option<&str>) -> f64 {
    match tier.unwrap_or("medium") {
        "premium" => 1.0,
        "high" => 0.8,
        "medium" => 0.5,
        "low" => 0.2,
        _ => 0.5,
    }
}

fn median(mut vs: Vec<f64>) -> f64 {
    if vs.is_empty() {
        return 0.0;
    }
    vs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = vs.len();
    if n % 2 == 1 {
        vs[n / 2]
    } else {
        (vs[n / 2 - 1] + vs[n / 2]) / 2.0
    }
}

/// Pure rank function. Tie-break is `model_id` ascending so the result is
/// byte-stable across runs.
pub(crate) fn score_and_rank(slate: &[RoutingStats], cost_mode: &str) -> Vec<RankedV2> {
    // Min/max + median over present cost/latency for normalization.
    let costs: Vec<f64> = slate.iter().filter_map(|r| r.avg_cost).collect();
    let lats: Vec<f64> = slate.iter().filter_map(|r| r.avg_latency_ms).collect();
    let cost_lo = costs.iter().cloned().fold(f64::INFINITY, f64::min);
    let cost_hi = costs.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let lat_lo = lats.iter().cloned().fold(f64::INFINITY, f64::min);
    let lat_hi = lats.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let cost_median = median(costs.clone());
    let lat_median = median(lats.clone());

    let cost_span = (cost_hi - cost_lo).max(1e-9);
    let lat_span = (lat_hi - lat_lo).max(1e-9);

    let mut out: Vec<RankedV2> = slate
        .iter()
        .enumerate()
        .map(|(idx, r)| {
            let reward = r.avg_reward.unwrap_or(0.5);
            let cost = r.avg_cost.unwrap_or(cost_median);
            let lat = r.avg_latency_ms.unwrap_or(lat_median);
            let cost_norm = if cost_hi > cost_lo {
                ((cost - cost_lo) / cost_span).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let lat_norm = if lat_hi > lat_lo {
                ((lat - lat_lo) / lat_span).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let (score, note) = match cost_mode {
                COST_MODE_CHEAPEST => {
                    let s = 0.30 * reward + 0.70 * (1.0 - cost_norm);
                    let note = if cost <= cost_lo + 1e-9 {
                        Some("matches cost-mode budget".to_string())
                    } else {
                        None
                    };
                    (s, note)
                }
                COST_MODE_PREMIUM => {
                    let qtw = quality_tier_weight(r.quality_tier.as_deref());
                    let vis = r.visual_quality_avg.unwrap_or(0.7);
                    let s = 0.50 * reward + 0.30 * qtw + 0.20 * vis;
                    let note = match r.quality_tier.as_deref() {
                        Some("premium") => Some("premium quality tier".to_string()),
                        Some("high") => Some("high quality tier".to_string()),
                        _ => None,
                    };
                    (s, note)
                }
                _ => {
                    // balanced
                    let s = 0.55 * reward + 0.25 * (1.0 - cost_norm) + 0.20 * (1.0 - lat_norm);
                    (s, None)
                }
            };
            RankedV2 {
                idx,
                rank: 0,
                score,
                note,
            }
        })
        .collect();

    // Stable sort: higher score first; tie-break by model_id ascending.
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                slate[a.idx]
                    .model_id
                    .as_str()
                    .cmp(slate[b.idx].model_id.as_str())
            })
    });
    for (i, r) in out.iter_mut().enumerate() {
        r.rank = (i as u32) + 1;
    }
    out
}

fn confidence_v2(top: f64, runner: Option<f64>) -> f64 {
    match runner {
        None => 1.0,
        Some(r) => {
            let gap = top - r;
            let denom = top.max(0.01);
            (gap / denom).clamp(0.0, 1.0)
        }
    }
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn render_reason(
    chosen: &RoutingStats,
    use_case: &str,
    intent: &str,
    cost_mode: &str,
    candidate_count: usize,
) -> String {
    let avg_r = chosen.avg_reward.unwrap_or(0.0);
    let samples = chosen.sample_count.unwrap_or(chosen.count);
    let mode_logic = match cost_mode {
        COST_MODE_CHEAPEST => "cost dominates the rank (0.70 weight)",
        COST_MODE_PREMIUM => "quality tier dominates (cost ignored)",
        _ => "balanced 0.55 reward / 0.25 cost / 0.20 latency",
    };
    format!(
        "Picked {} for use_case={}, intent={}: avg_reward={:.3} over {} samples; \
         {} candidate(s) considered; {}.",
        chosen.model_id, use_case, intent, avg_r, samples, candidate_count, mode_logic
    )
}

fn render_tradeoffs(
    ranked: &[RankedV2],
    slate: &[RoutingStats],
    cost_mode: &str,
    runner_idx: Option<usize>,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let top = &slate[ranked[0].idx];
    if let Some(ar) = top.avg_reward {
        out.push(format!(
            "+ avg_reward {:.2} on {} samples",
            ar,
            top.sample_count.unwrap_or(top.count)
        ));
    }
    if let Some(c) = top.avg_cost {
        out.push(format!("+ expected cost ~{:.0}", c));
    }
    if let Some(l) = top.avg_latency_ms {
        out.push(format!("+ expected latency ~{:.0}ms", l));
    }
    if let Some(idx) = runner_idx {
        let runner = &slate[idx];
        if let (Some(top_c), Some(rc)) = (top.avg_cost, runner.avg_cost) {
            if top_c > rc {
                out.push(format!(
                    "- pricier than runner-up {} (cost {:.0} vs {:.0})",
                    runner.model_id, top_c, rc
                ));
            }
        }
        if let (Some(top_l), Some(rl)) = (top.avg_latency_ms, runner.avg_latency_ms) {
            if top_l > rl {
                out.push(format!(
                    "- slower than runner-up {} ({:.0}ms vs {:.0}ms)",
                    runner.model_id, top_l, rl
                ));
            }
        }
    }
    match cost_mode {
        COST_MODE_CHEAPEST => out.push("- mode=cheapest; reward downweighted to 0.30".to_string()),
        COST_MODE_PREMIUM => {
            out.push("+ mode=premium; cost ignored, quality tier favoured".to_string())
        }
        _ => out.push("+ mode=balanced; reward / cost / latency all considered".to_string()),
    }
    out
}

/// Derive a ULID-shaped 26-char Crockford-base32 string from a SHA256 of the
/// inputs that uniquely identify the v2 decision (prompt | cost_mode | stats
/// path). Deterministic so the JSON output is byte-stable.
fn derive_recommendation_id(prompt: &str, cost_mode: &str, stats_ref: &str) -> String {
    use std::hash::{Hash, Hasher};
    // Simple stdlib hash chain — we don't depend on `sha2` here. The
    // resulting 16-byte digest is filtered through Crockford's alphabet to
    // produce a ULID-shaped 26-char string. Adequate for our determinism
    // contract (the bytes are not load-bearing — only their stability is).
    let mut bytes: Vec<u8> = Vec::with_capacity(32);
    for s in [prompt, cost_mode, stats_ref] {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        bytes.extend_from_slice(&h.finish().to_be_bytes());
    }
    // Pad to at least 17 bytes (the ULID encoding needs ~130 bits).
    while bytes.len() < 17 {
        bytes.push(0);
    }
    let alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut out = String::with_capacity(26);
    let mut bits: u64 = 0;
    let mut bit_count = 0;
    for b in bytes {
        bits = (bits << 8) | (b as u64);
        bit_count += 8;
        while bit_count >= 5 && out.len() < 26 {
            bit_count -= 5;
            let idx = ((bits >> bit_count) & 0x1F) as usize;
            out.push(alphabet.as_bytes()[idx] as char);
        }
        if out.len() >= 26 {
            break;
        }
    }
    while out.len() < 26 {
        out.push('0');
    }
    out
}

/// Derive a fixed timestamp deterministically from `recommendation_id`. The
/// purpose is only byte-stability of output; the timestamp is *not* a real
/// wall-clock reading. Matches the v2 scorer's pattern.
fn derive_created_at(rec_id: &str) -> String {
    let mut sum: u64 = 0;
    for (i, c) in rec_id.chars().enumerate() {
        sum = sum.wrapping_add((c as u64).wrapping_mul((i as u64) + 1));
    }
    let epoch = chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00.000Z")
        .expect("static epoch parses")
        .with_timezone(&chrono::Utc);
    let offset_seconds = (sum % (60 * 60 * 24 * 365 * 5)) as i64;
    let ts = epoch + chrono::Duration::seconds(offset_seconds);
    ts.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-9;

    fn approx(a: f64, b: f64) {
        assert!(
            (a - b).abs() < 1e-6,
            "expected {} ~= {} (diff {})",
            a,
            b,
            (a - b).abs()
        );
    }

    fn cand(model_id: &str, avg_reward: f64, count: i64, reliability: f64) -> Candidate {
        Candidate {
            model_id: model_id.to_string(),
            name: format!("name_of_{}", model_id),
            avg_reward,
            count,
            drift_score: None,
            base_reliability: reliability,
        }
    }

    fn knobs_default() -> Knobs {
        Knobs {
            beta: 0.25,
            beta_min: 0.02,
            beta_max: 1.50,
            drift_rho: 0.20,
            reliability_floor: 0.75,
        }
    }

    // ── UCB math ──────────────────────────────────────────────────────────────

    #[test]
    fn ucb_score_known_inputs() {
        // avg=0.7, count=10, β=0.25, total_pulls=50, drift=0.0
        //   uncertainty = sqrt(ln(50)/10) ≈ sqrt(0.39120) ≈ 0.62546
        //   ucb         = 0.7 + 0.25 * 0.62546 ≈ 0.85636
        let candidates = vec![
            cand("a", 0.7, 10, 0.90),
            cand("b", 0.0, 40, 0.90), // shim to bring total_pulls to 50
        ];
        let scored = score_candidates(&candidates, &knobs_default());
        let a = scored.iter().find(|s| s.model_id == "a").unwrap();
        let expected_unc = (50.0_f64.ln() / 10.0).sqrt();
        let expected_ucb = 0.7 + 0.25 * expected_unc;
        approx(a.uncertainty, expected_unc);
        approx(a.ucb_score, expected_ucb);
        approx(a.effective_beta, 0.25);
    }

    #[test]
    fn drift_boost_scales_beta() {
        // β=0.25, ρ=0.20, drift=1.0 → effective_β = 0.25 * 1.2 = 0.30
        let mut c = cand("a", 0.5, 5, 0.90);
        c.drift_score = Some(1.0);
        let scored = score_candidates(&[c], &knobs_default());
        approx(scored[0].effective_beta, 0.30);
    }

    #[test]
    fn drift_boost_clamps_to_beta_max() {
        // Huge drift × small β_max ⇒ effective_β clamps to β_max.
        let mut c = cand("a", 0.5, 5, 0.90);
        c.drift_score = Some(1.0);
        let knobs = Knobs {
            beta: 1.40,
            beta_min: 0.02,
            beta_max: 1.50,
            drift_rho: 1.0,
            reliability_floor: 0.75,
        };
        // beta * (1 + 1.0 * 1.0) = 2.80 → clamped to 1.50
        let scored = score_candidates(&[c], &knobs);
        approx(scored[0].effective_beta, 1.50);
    }

    // ── Reliability filter ────────────────────────────────────────────────────

    #[test]
    fn reliability_floor_drops_unreliable() {
        let candidates = vec![
            cand("low_rel", 0.9, 10, 0.70),  // dropped
            cand("high_rel", 0.6, 10, 0.95), // kept
        ];
        let (kept, relaxed) = apply_reliability_floor(&candidates, 0.75);
        assert!(!relaxed);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].model_id, "high_rel");
    }

    #[test]
    fn reliability_floor_relaxes_when_all_low() {
        let candidates = vec![cand("a", 0.7, 5, 0.70), cand("b", 0.65, 5, 0.60)];
        let (kept, relaxed) = apply_reliability_floor(&candidates, 0.75);
        assert!(
            relaxed,
            "all candidates below floor should trigger relax flag"
        );
        assert_eq!(kept.len(), 2, "candidate set should not be empty");
    }

    // ── Determinism ───────────────────────────────────────────────────────────

    #[test]
    fn deterministic_score_and_render() {
        // Same priors → same chosen, same explanation, twice in a row.
        let candidates = vec![
            cand("alpha", 0.70, 10, 0.90),
            cand("beta", 0.65, 8, 0.90),
            cand("gamma", 0.72, 6, 0.90),
        ];
        let k = knobs_default();
        let s1 = score_candidates(&candidates, &k);
        let s2 = score_candidates(&candidates, &k);
        assert_eq!(s1[0].model_id, s2[0].model_id);
        let conf1 = confidence_for(&s1);
        let conf2 = confidence_for(&s2);
        approx(conf1, conf2);
        let e1 = render_explanation(&s1[0], s1.get(1), conf1, &[], "social_reel");
        let e2 = render_explanation(&s2[0], s2.get(1), conf2, &[], "social_reel");
        assert_eq!(e1, e2, "explanation byte-equality across two runs");
    }

    #[test]
    fn deterministic_tie_break_by_model_id() {
        // Two candidates with identical UCB → model_id ASC breaks the tie.
        let candidates = vec![cand("zzz", 0.70, 10, 0.90), cand("aaa", 0.70, 10, 0.90)];
        let scored = score_candidates(&candidates, &knobs_default());
        assert_eq!(scored[0].model_id, "aaa");
        assert_eq!(scored[1].model_id, "zzz");
    }

    // ── Confidence ────────────────────────────────────────────────────────────

    #[test]
    fn confidence_single_candidate_is_one() {
        let scored = vec![Scored {
            model_id: "only".into(),
            name: "only".into(),
            avg_reward: 0.5,
            count: 1,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.0,
            ucb_score: 0.5,
        }];
        approx(confidence_for(&scored), 1.0);
    }

    #[test]
    fn confidence_identical_scores_is_zero() {
        let mk = |id: &str| Scored {
            model_id: id.into(),
            name: id.into(),
            avg_reward: 0.5,
            count: 10,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.1,
            ucb_score: 0.525,
        };
        let scored = vec![mk("a"), mk("b")];
        approx(confidence_for(&scored), 0.0);
    }

    #[test]
    fn confidence_large_gap_is_one() {
        let top = Scored {
            model_id: "top".into(),
            name: "top".into(),
            avg_reward: 0.9,
            count: 10,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.1,
            ucb_score: 0.925,
        };
        let bottom = Scored {
            model_id: "low".into(),
            name: "low".into(),
            avg_reward: 0.05,
            count: 10,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.1,
            ucb_score: 0.075,
        };
        let scored = vec![top, bottom];
        // gap / max(0.925, 0.01) = 0.85/0.925 ≈ 0.919 → clamped at 0.919, not 1.0
        // We assert non-strict upper bound and a "big" gap is close to 1.
        let conf = confidence_for(&scored);
        assert!(conf > 0.9, "expected high confidence, got {}", conf);
        assert!(conf <= 1.0);
    }

    #[test]
    fn confidence_negative_gap_clamps_to_zero() {
        // Should never happen given sort order, but the math must still clamp.
        let a = Scored {
            model_id: "a".into(),
            name: "a".into(),
            avg_reward: 0.5,
            count: 10,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.0,
            ucb_score: 0.40,
        };
        let b = Scored {
            model_id: "b".into(),
            name: "b".into(),
            avg_reward: 0.6,
            count: 10,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.0,
            ucb_score: 0.60,
        };
        let scored = vec![a, b]; // intentionally unsorted
        let conf = confidence_for(&scored);
        assert!(conf >= 0.0 && conf <= 1.0, "confidence in [0,1]: {}", conf);
    }

    // ── Use case fallback ─────────────────────────────────────────────────────

    #[test]
    fn use_case_explicit_override_wins() {
        let uc = resolve_use_case("totally generic test prompt", Some("unicorn_riding"));
        assert_eq!(uc, "unicorn_riding");
    }

    #[test]
    fn use_case_infers_general_for_unmatched_prompt() {
        let uc = resolve_use_case("totally generic test prompt", None);
        assert_eq!(uc, "general");
    }

    // ── Cold-start ────────────────────────────────────────────────────────────

    #[test]
    fn cold_start_high_quality_beats_warm_low_reward() {
        // Cold catalog row with high base_quality vs a warmed-up middling row.
        // count=0 → uncertainty = sqrt(ln(total_pulls))
        // With base_quality 9.5 → avg_reward 0.95.
        // Even with zero drift the cold candidate should win.
        let cold = Candidate {
            model_id: "cold_high_q".into(),
            name: "cold_high_q".into(),
            avg_reward: 0.95,
            count: 0,
            drift_score: None,
            base_reliability: 0.90,
        };
        let warm = Candidate {
            model_id: "warm_mid".into(),
            name: "warm_mid".into(),
            avg_reward: 0.40,
            count: 50,
            drift_score: None,
            base_reliability: 0.90,
        };
        let scored = score_candidates(&[cold, warm], &knobs_default());
        assert_eq!(scored[0].model_id, "cold_high_q");
        // And the cold one has a meaningfully larger uncertainty term.
        let cold_unc = scored
            .iter()
            .find(|s| s.model_id == "cold_high_q")
            .unwrap()
            .uncertainty;
        let warm_unc = scored
            .iter()
            .find(|s| s.model_id == "warm_mid")
            .unwrap()
            .uncertainty;
        assert!(
            cold_unc > warm_unc,
            "cold uncertainty {} should exceed warm uncertainty {}",
            cold_unc,
            warm_unc
        );
    }

    // ── Render ────────────────────────────────────────────────────────────────

    #[test]
    fn render_includes_relax_note_when_passed() {
        let s = Scored {
            model_id: "x".into(),
            name: "X".into(),
            avg_reward: 0.5,
            count: 1,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.0,
            ucb_score: 0.5,
        };
        let block = render_explanation(&s, None, 1.0, &["reliability_floor_relaxed"], "product_ad");
        assert!(
            block.contains("note: reliability_floor_relaxed"),
            "{}",
            block
        );
        assert!(block.contains("fallback: <none>"));
        assert!(block.contains("policy: ucb1+drift"));
        assert!(block.contains("for use_case=product_ad"));
    }

    #[test]
    fn render_stacks_both_notes() {
        let s = Scored {
            model_id: "x".into(),
            name: "X".into(),
            avg_reward: 0.5,
            count: 0,
            drift: 0.0,
            effective_beta: 0.25,
            uncertainty: 0.0,
            ucb_score: 0.5,
        };
        let block = render_explanation(
            &s,
            None,
            1.0,
            &["no_history_for_use_case", "reliability_floor_relaxed"],
            "unicorn_riding",
        );
        assert!(block.contains("note: no_history_for_use_case"));
        assert!(block.contains("note: reliability_floor_relaxed"));
    }

    // Compile-time anchor: ensure const not used elsewhere doesn't warn.
    #[test]
    fn _const_used() {
        let _ = EPS;
    }

    // ── v2 ranker tests ─────────────────────────────────────────────────

    fn rs(
        model_id: &str,
        use_case: &str,
        intent: &str,
        avg_reward: Option<f64>,
        avg_cost: Option<f64>,
        avg_latency_ms: Option<f64>,
        quality_tier: &str,
        sample_count: u32,
    ) -> RoutingStats {
        let mut s = RoutingStats::default();
        s.model_id = crate::glacier::schemas::ModelId::new(model_id);
        s.name = model_id.to_string();
        s.use_case = use_case.to_string();
        s.intent = Some(intent.to_string());
        s.avg_reward = avg_reward;
        s.count = if avg_reward.is_some() {
            sample_count.max(1)
        } else {
            0
        };
        s.variance = if s.count >= 2 { Some(0.01) } else { None };
        // The default has windows + drift populated for the v1-style row;
        // clear them for v2 rows so the validator doesn't complain when
        // count is changed.
        if s.count == 0 {
            s.recent_window_mean = None;
            s.baseline_window_mean = None;
            s.drift_score = None;
        }
        s.avg_cost = avg_cost;
        s.avg_latency_ms = avg_latency_ms;
        s.quality_tier = Some(quality_tier.to_string());
        s.cost_tier = Some("medium".to_string());
        s.sample_count = Some(sample_count);
        s.visual_quality_avg = Some(0.7);
        s.success_rate = Some(1.0);
        s.last_updated = Some(crate::glacier::schemas::iso_now());
        s
    }

    fn v2_slate() -> Vec<RoutingStats> {
        // Calibrated so each cost_mode picks a different winner:
        //   cheapest  → cheap_m  (lowest cost dominates 0.70 weight)
        //   balanced  → mid_m    (best reward × good cost+latency profile)
        //   premium   → premium_m (premium quality_tier dominates)
        vec![
            rs(
                "premium_m",
                "cinematic_scene",
                "ambient",
                Some(0.75),
                Some(180.0),
                Some(140_000.0),
                "premium",
                12,
            ),
            rs(
                "mid_m",
                "cinematic_scene",
                "ambient",
                Some(0.85),
                Some(70.0),
                Some(60_000.0),
                "high",
                12,
            ),
            rs(
                "cheap_m",
                "cinematic_scene",
                "ambient",
                Some(0.30),
                Some(18.0),
                Some(20_000.0),
                "low",
                12,
            ),
        ]
    }

    #[test]
    fn v2_cost_mode_cheapest_prioritizes_low_cost() {
        let slate = v2_slate();
        let ranked = score_and_rank(&slate, COST_MODE_CHEAPEST);
        assert_eq!(slate[ranked[0].idx].model_id.as_str(), "cheap_m");
    }

    #[test]
    fn v2_cost_mode_balanced_picks_middle() {
        let slate = v2_slate();
        let ranked = score_and_rank(&slate, COST_MODE_BALANCED);
        // Balanced: middle row should outscore both extremes given 0.7 reward
        // and middling cost+latency.
        assert_eq!(slate[ranked[0].idx].model_id.as_str(), "mid_m");
    }

    #[test]
    fn v2_cost_mode_premium_ignores_cost_picks_quality_tier() {
        let slate = v2_slate();
        let ranked = score_and_rank(&slate, COST_MODE_PREMIUM);
        assert_eq!(slate[ranked[0].idx].model_id.as_str(), "premium_m");
    }

    #[test]
    fn v2_single_candidate_confidence_one() {
        let slate = vec![rs(
            "only_m",
            "cinematic_scene",
            "ambient",
            Some(0.7),
            Some(50.0),
            Some(40_000.0),
            "high",
            5,
        )];
        let ranked = score_and_rank(&slate, COST_MODE_BALANCED);
        let conf = confidence_v2(ranked[0].score, None);
        assert!((conf - 1.0).abs() < 1e-9);
    }

    #[test]
    fn v2_deterministic_byte_identical_across_runs() {
        let slate = v2_slate();
        let a = score_and_rank(&slate, COST_MODE_BALANCED);
        let b = score_and_rank(&slate, COST_MODE_BALANCED);
        let ja: Vec<(usize, u32, String)> = a
            .iter()
            .map(|r| (r.idx, r.rank, format!("{:.10}", r.score)))
            .collect();
        let jb: Vec<(usize, u32, String)> = b
            .iter()
            .map(|r| (r.idx, r.rank, format!("{:.10}", r.score)))
            .collect();
        assert_eq!(ja, jb);
    }

    #[test]
    fn v2_fallback_chain_use_case_intent_then_all() {
        let slate = v2_slate();
        // exact match
        let (cands, note) = select_candidates(&slate, "cinematic_scene", "ambient");
        assert_eq!(cands.len(), 3);
        assert!(note.is_none());

        // intent mismatch → use_case-only fallback
        let (cands, note) = select_candidates(&slate, "cinematic_scene", "narrative");
        assert_eq!(cands.len(), 3);
        assert_eq!(note.as_deref(), Some("no_history_for_intent"));

        // use_case mismatch → all-rows fallback
        let (cands, note) = select_candidates(&slate, "unrelated_uc", "anything");
        assert_eq!(cands.len(), 3);
        assert_eq!(note.as_deref(), Some("no_history_for_use_case"));
    }

    #[test]
    fn v2_dedup_collapses_duplicate_model_ids() {
        // Two rows for the same model_id but different intents — should
        // collapse to one weighted row.
        let mut slate = v2_slate();
        let mut extra = slate[0].clone();
        extra.intent = Some("explain".to_string());
        extra.avg_reward = Some(0.20);
        extra.sample_count = Some(4);
        slate.push(extra);
        let (cands, _) = select_candidates(&slate, "cinematic_scene", "ambient");
        // dedup_by_model: every model appears at most once.
        let mut ids: Vec<&str> = cands.iter().map(|c| c.model_id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), cands.len());
    }
}
