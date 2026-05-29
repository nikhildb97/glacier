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
use crate::glacier::use_case_heuristic::infer_use_case;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::params;
use std::env;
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
}
