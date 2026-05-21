use std::collections::HashMap;

use crate::features::{AdaptiveStateFeatures, ModelPerformanceStats};
use crate::types::{DriftMetrics, RewardPrediction};

const PREDICTION_VERSION: &str = "v1-mvp";

/// Cost threshold (cents) used as the "high" reference for cost-penalty scaling.
/// At or above this value the penalty is fully applied.
const COST_REFERENCE_CENTS: f64 = 500.0;

/// Latency threshold (ms) used as the "high" reference for latency-penalty scaling.
const LATENCY_REFERENCE_MS: f64 = 60_000.0;

/// Minimum sample count considered well-calibrated for uncertainty purposes.
const MIN_CALIBRATION_SAMPLES: f64 = 10.0;

/// Floor uncertainty present in every prediction regardless of available data.
const BASE_UNCERTAINTY: f64 = 0.20;

/// Minimum feature-string length for a use-case to be considered "known".
const MIN_USE_CASE_LEN: usize = 3;

/// Minimal view of a scored candidate consumed by reward prediction.
///
/// Callers populate this from `AdaptiveCandidate` or `ScoredModel`; the
/// reward module does not depend on either private type.
#[derive(Debug, Clone)]
pub struct CandidateInput {
    pub model_id: String,
    /// 1.0 when intent matches `best_for`; 0.3 otherwise.
    pub use_case_match_score: f64,
    /// True when `model.best_for` contains the request intent.
    pub capability_match: bool,
    /// Raw reliability score from `model_registry`.
    pub reliability_score: f64,
    /// Estimated cost for this specific request, in cents.
    pub cost_estimate: i32,
    /// Estimated generation latency for this specific request, in ms.
    pub latency_estimate_ms: i32,
    /// Weighted composite score produced by the static router (0 – 1).
    pub base_router_score: f64,
}

/// Predict the expected reward for routing to `candidate` given the current
/// request context, optional rolling performance data, and optional drift signal.
///
/// # Algorithm (MVP keyword model)
///
/// 1. Start from `base_router_score` (already 0 – 1).
/// 2. Apply signed adjustments for use-case match, reliability, cost, and
///    latency based on simple linear rules.
/// 3. Blend in `avg_reward` from `performance_stats` weighted by sample count.
/// 4. Clamp to [0, 1].
///
/// Uncertainty starts at a base of 0.20 and increases with:
/// - missing / sparse performance data (up to +0.30)
/// - rare or absent use-case signal (+0.10)
/// - high provider error rate (scaled by success_rate deviation, up to +0.20)
/// - detected drift (scaled by drift_score, up to +0.20)
/// Clamped to [0, 0.95]; `confidence = 1 - uncertainty`.
pub fn predict_reward_for_candidate(
    state: &AdaptiveStateFeatures,
    candidate: &CandidateInput,
    perf: Option<&ModelPerformanceStats>,
    drift: Option<&DriftMetrics>,
) -> RewardPrediction {
    // Backwards-compatible wrapper: no learned signal → behaviour identical
    // to the pre-RLHF implementation. All existing tests rely on this.
    predict_reward_for_candidate_with_learned(state, candidate, perf, drift, None, 0.0)
}

/// Same as `predict_reward_for_candidate` plus a `learned_reward` term coming
/// from the rlhf-server's prompt-aware reward head.
///
/// `learned_reward` is expected to be in [0, 1]; pass `None` when the rlhf
/// service is unreachable AND the fallback table also has no row for this
/// candidate. `weight` controls how strongly the learned signal pulls the
/// final prediction (set from `GLACIER_LEARNED_REWARD_WEIGHT`, defaults
/// to 0.25 in the binary).
///
/// The learned contribution is `(learned_reward - base) * weight`, symmetric
/// with the historical-performance term, so a zero weight collapses to the
/// pre-RLHF formula and adds no contribution key to the breakdown.
pub fn predict_reward_for_candidate_with_learned(
    state: &AdaptiveStateFeatures,
    candidate: &CandidateInput,
    perf: Option<&ModelPerformanceStats>,
    drift: Option<&DriftMetrics>,
    learned_reward: Option<f64>,
    weight: f64,
) -> RewardPrediction {
    let mut contributions: HashMap<String, f64> = HashMap::new();

    // ── Base ──────────────────────────────────────────────────────────────────
    let base = candidate.base_router_score.clamp(0.0, 1.0);
    contributions.insert("base_router_score".into(), base);

    // ── Use-case match ────────────────────────────────────────────────────────
    // Full match  → +0.08 (strong signal the model fits this workload).
    // Partial     → -0.05 (mild penalty; model is still eligible but sub-optimal).
    let ucm_adj: f64 = if candidate.capability_match { 0.08 } else { -0.05 };
    contributions.insert("use_case_match".into(), ucm_adj);

    // ── Reliability ───────────────────────────────────────────────────────────
    // Linear around the 0.85 reference point; every 0.05 above/below
    // moves the reward by ±0.01.
    let reliability_adj = (candidate.reliability_score - 0.85) * 0.20;
    contributions.insert("reliability".into(), reliability_adj);

    // ── Cost penalty ──────────────────────────────────────────────────────────
    // Scales from 0 (free) to -0.10 (at or above COST_REFERENCE_CENTS).
    let cost_penalty = ((candidate.cost_estimate as f64) / COST_REFERENCE_CENTS)
        .clamp(0.0, 1.0)
        * 0.10;
    contributions.insert("cost_penalty".into(), -cost_penalty);

    // ── Latency penalty ───────────────────────────────────────────────────────
    // Scales from 0 (instant) to -0.10 (at or above LATENCY_REFERENCE_MS).
    let latency_penalty = ((candidate.latency_estimate_ms as f64) / LATENCY_REFERENCE_MS)
        .clamp(0.0, 1.0)
        * 0.10;
    contributions.insert("latency_penalty".into(), -latency_penalty);

    // ── Historical performance adjustment ─────────────────────────────────────
    // Pull the predicted reward toward the empirically observed avg_reward.
    // Blending weight grows from 0 (no data) to 0.50 (≥50 observations),
    // so with sparse data we stay close to the model-driven estimate.
    let historical_adj = match perf {
        Some(p) if p.avg_reward.is_some() && p.sample_count.unwrap_or(0) > 0 => {
            let avg = p.avg_reward.unwrap();
            let n   = p.sample_count.unwrap_or(0) as f64;
            let weight = (n / 50.0).clamp(0.0, 0.50);
            (avg - base) * weight
        }
        _ => 0.0,
    };
    contributions.insert("historical_performance".into(), historical_adj);

    // ── Learned reward head (rlhf-server) ────────────────────────────────────
    // Only contributes when the rlhf-server returned a value AND a non-zero
    // blend weight is configured. Symmetric with `historical_adj` — pulls the
    // prediction toward the learned score by `weight` of the gap.
    let learned_adj = match learned_reward {
        Some(lr) if weight > 0.0 => (lr.clamp(0.0, 1.0) - base) * weight.clamp(0.0, 1.0),
        _ => 0.0,
    };
    if learned_reward.is_some() && weight > 0.0 {
        contributions.insert("learned_reward".into(), learned_adj);
    }

    let predicted_reward = (base
        + ucm_adj
        + reliability_adj
        - cost_penalty
        - latency_penalty
        + historical_adj
        + learned_adj)
        .clamp(0.0, 1.0);

    // ── Uncertainty ───────────────────────────────────────────────────────────
    let mut uncertainty = BASE_UNCERTAINTY;

    // Sparse or absent performance data.
    let sample_contrib = match perf.and_then(|p| p.sample_count) {
        Some(n) => (1.0 - (n as f64 / MIN_CALIBRATION_SAMPLES)).max(0.0) * 0.30,
        None    => 0.30,
    };
    uncertainty += sample_contrib;

    // Rare / unknown use-case: None or a string too short to be meaningful.
    let use_case_unknown = state
        .use_case
        .as_deref()
        .map(|u| u.trim().len() < MIN_USE_CASE_LEN)
        .unwrap_or(true);
    if use_case_unknown {
        uncertainty += 0.10;
    }

    // Provider error rate (derived from success_rate).
    if let Some(p) = perf {
        if let Some(sr) = p.success_rate {
            uncertainty += (1.0 - sr).clamp(0.0, 1.0) * 0.20;
        }
    }

    // Drift score — high drift means the historical signal may be stale.
    if let Some(d) = drift {
        uncertainty += d.drift_score.clamp(0.0, 1.0) * 0.20;
    }

    uncertainty = uncertainty.clamp(0.0, 0.95);
    let confidence = 1.0 - uncertainty;

    let features_used: Vec<String> = contributions.keys().cloned().collect();

    RewardPrediction {
        predicted_reward,
        confidence,
        uncertainty,
        model_id: candidate.model_id.clone(),
        use_case: state.use_case.clone(),
        features_used,
        feature_contributions: contributions,
        prediction_version: PREDICTION_VERSION.to_string(),
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{AdaptiveStateFeatures, ModelPerformanceStats};

    fn neutral_state(use_case: Option<&str>) -> AdaptiveStateFeatures {
        AdaptiveStateFeatures {
            use_case: use_case.map(str::to_string),
            ..Default::default()
        }
    }

    fn candidate(
        base: f64,
        capability_match: bool,
        reliability: f64,
        cost_cents: i32,
        latency_ms: i32,
    ) -> CandidateInput {
        CandidateInput {
            model_id: "test-model".to_string(),
            use_case_match_score: if capability_match { 1.0 } else { 0.3 },
            capability_match,
            reliability_score: reliability,
            cost_estimate: cost_cents,
            latency_estimate_ms: latency_ms,
            base_router_score: base,
        }
    }

    fn perf(avg_reward: f64, success_rate: f64, sample_count: u32) -> ModelPerformanceStats {
        ModelPerformanceStats {
            avg_reward:     Some(avg_reward),
            success_rate:   Some(success_rate),
            p50_latency_ms: None,
            avg_cost_usd:   None,
            sample_count:   Some(sample_count),
        }
    }

    fn drift(score: f64, detected: bool) -> DriftMetrics {
        DriftMetrics {
            drift_score:            score,
            drift_detected:         detected,
            drift_type:             None,
            metric_name:            None,
            reference_window_start: None,
            reference_window_end:   None,
            current_window_start:   None,
            current_window_end:     None,
        }
    }

    // ── Reward value tests ────────────────────────────────────────────────────

    #[test]
    fn baseline_reward_is_near_base_score() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.60, true, 0.85, 0, 0);
        let r = predict_reward_for_candidate(&s, &c, None, None);
        // base=0.60, ucm=+0.08, reliability=(0.85-0.85)*0.20=0, cost=0, latency=0
        let expected = 0.60 + 0.08;
        assert!((r.predicted_reward - expected).abs() < 0.001,
            "expected ~{expected:.3}, got {:.3}", r.predicted_reward);
    }

    #[test]
    fn capability_mismatch_reduces_reward() {
        let s = neutral_state(Some("product_ad"));
        let c_match    = candidate(0.60, true,  0.85, 100, 5_000);
        let c_mismatch = candidate(0.60, false, 0.85, 100, 5_000);
        let r_match    = predict_reward_for_candidate(&s, &c_match,    None, None);
        let r_mismatch = predict_reward_for_candidate(&s, &c_mismatch, None, None);
        // Full match: +0.08; no match: -0.05; delta = 0.13.
        assert!(r_match.predicted_reward > r_mismatch.predicted_reward,
            "capability match should yield higher reward");
        assert!((r_match.predicted_reward - r_mismatch.predicted_reward - 0.13).abs() < 0.001);
    }

    #[test]
    fn high_reliability_boosts_reward() {
        let s = neutral_state(Some("product_ad"));
        let c_low  = candidate(0.60, true, 0.75, 0, 0);
        let c_high = candidate(0.60, true, 0.98, 0, 0);
        let r_low  = predict_reward_for_candidate(&s, &c_low,  None, None);
        let r_high = predict_reward_for_candidate(&s, &c_high, None, None);
        assert!(r_high.predicted_reward > r_low.predicted_reward,
            "high reliability should yield higher reward");
        // delta = (0.98-0.75)*0.20 = 0.046
        assert!((r_high.predicted_reward - r_low.predicted_reward - 0.046).abs() < 0.001);
    }

    #[test]
    fn full_cost_applies_max_penalty() {
        let s = neutral_state(Some("product_ad"));
        let c_free = candidate(0.70, true, 0.85, 0,   0);
        let c_exp  = candidate(0.70, true, 0.85, 500, 0);
        let r_free = predict_reward_for_candidate(&s, &c_free, None, None);
        let r_exp  = predict_reward_for_candidate(&s, &c_exp,  None, None);
        assert!((r_free.predicted_reward - r_exp.predicted_reward - 0.10).abs() < 0.001,
            "max cost penalty should be 0.10");
    }

    #[test]
    fn full_latency_applies_max_penalty() {
        let s = neutral_state(Some("product_ad"));
        let c_fast = candidate(0.70, true, 0.85, 0, 0);
        let c_slow = candidate(0.70, true, 0.85, 0, 60_000);
        let r_fast = predict_reward_for_candidate(&s, &c_fast, None, None);
        let r_slow = predict_reward_for_candidate(&s, &c_slow, None, None);
        assert!((r_fast.predicted_reward - r_slow.predicted_reward - 0.10).abs() < 0.001,
            "max latency penalty should be 0.10");
    }

    #[test]
    fn historical_performance_pulled_toward_avg_reward() {
        let s = neutral_state(Some("product_ad"));
        // base=0.50, avg_reward=0.90, n=50 → weight=0.50 → adj=+0.20
        let c = candidate(0.50, true, 0.85, 0, 0);
        let p = perf(0.90, 1.0, 50);
        let r = predict_reward_for_candidate(&s, &c, Some(&p), None);
        // base + ucm + 0 + 0 + 0 + 0.20 = 0.50 + 0.08 + 0.20 = 0.78
        assert!((r.predicted_reward - 0.78).abs() < 0.001);
    }

    #[test]
    fn historical_weight_scales_with_sample_count() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.50, true, 0.85, 0, 0);
        // n=25 → weight = 25/50 = 0.50 → same as full? No wait, min(25/50, 0.50) = 0.50.
        // Actually n=10 → weight = 10/50 = 0.20
        let p_sparse = perf(0.90, 1.0, 10);
        let p_dense  = perf(0.90, 1.0, 50);
        let r_sparse = predict_reward_for_candidate(&s, &c, Some(&p_sparse), None);
        let r_dense  = predict_reward_for_candidate(&s, &c, Some(&p_dense),  None);
        assert!(r_dense.predicted_reward > r_sparse.predicted_reward,
            "more samples → more blending toward high avg_reward → higher reward");
    }

    #[test]
    fn reward_clamped_to_zero_on_extreme_negatives() {
        // Very low base + high cost + high latency + no capability match + low reliability
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.05, false, 0.75, 500, 60_000);
        let r = predict_reward_for_candidate(&s, &c, None, None);
        assert!(r.predicted_reward >= 0.0, "reward must not go below 0");
    }

    #[test]
    fn reward_clamped_to_one_on_extreme_positives() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(1.00, true, 1.00, 0, 0);
        let p = perf(1.0, 1.0, 100);
        let r = predict_reward_for_candidate(&s, &c, Some(&p), None);
        assert!(r.predicted_reward <= 1.0, "reward must not exceed 1");
    }

    // ── Uncertainty tests ────────────────────────────────────────────────────

    #[test]
    fn no_stats_gives_high_uncertainty() {
        let s = neutral_state(Some("product_ad")); // known use-case
        let c = candidate(0.70, true, 0.90, 50, 3_000);
        let r = predict_reward_for_candidate(&s, &c, None, None);
        // BASE(0.20) + no_samples(0.30) = 0.50
        assert!((r.uncertainty - 0.50).abs() < 0.001);
    }

    #[test]
    fn full_sample_count_removes_sample_uncertainty() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.70, true, 0.90, 50, 3_000);
        let p = perf(0.75, 1.0, 10); // exactly at MIN_CALIBRATION_SAMPLES
        let r = predict_reward_for_candidate(&s, &c, Some(&p), None);
        // BASE(0.20) + sample_contrib=0 (n >= 10)
        assert!((r.uncertainty - 0.20).abs() < 0.001);
    }

    #[test]
    fn low_sample_count_increases_uncertainty() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.70, true, 0.90, 50, 3_000);
        let p_sparse = perf(0.75, 1.0, 2);  // well below threshold
        let p_dense  = perf(0.75, 1.0, 10); // at threshold
        let r_sparse = predict_reward_for_candidate(&s, &c, Some(&p_sparse), None);
        let r_dense  = predict_reward_for_candidate(&s, &c, Some(&p_dense),  None);
        assert!(r_sparse.uncertainty > r_dense.uncertainty,
            "fewer samples → higher uncertainty");
    }

    #[test]
    fn unknown_use_case_adds_uncertainty() {
        let c = candidate(0.70, true, 0.90, 50, 3_000);
        let p = perf(0.75, 1.0, 10);
        let r_known   = predict_reward_for_candidate(&neutral_state(Some("product_ad")), &c, Some(&p), None);
        let r_unknown = predict_reward_for_candidate(&neutral_state(None), &c, Some(&p), None);
        // None use-case → +0.10 uncertainty
        assert!((r_unknown.uncertainty - r_known.uncertainty - 0.10).abs() < 0.001);
    }

    #[test]
    fn high_error_rate_increases_uncertainty() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.70, true, 0.90, 50, 3_000);
        let p_good = perf(0.75, 1.00, 10); // 0% error rate
        let p_bad  = perf(0.75, 0.50, 10); // 50% error rate
        let r_good = predict_reward_for_candidate(&s, &c, Some(&p_good), None);
        let r_bad  = predict_reward_for_candidate(&s, &c, Some(&p_bad),  None);
        // 50% error rate adds 0.50*0.20 = 0.10 uncertainty
        assert!((r_bad.uncertainty - r_good.uncertainty - 0.10).abs() < 0.001);
    }

    #[test]
    fn high_drift_score_increases_uncertainty() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.70, true, 0.90, 50, 3_000);
        let p = perf(0.75, 1.0, 10);
        let d_low  = drift(0.00, false);
        let d_high = drift(0.80, true);
        let r_low  = predict_reward_for_candidate(&s, &c, Some(&p), Some(&d_low));
        let r_high = predict_reward_for_candidate(&s, &c, Some(&p), Some(&d_high));
        // drift 0.80 → +0.80*0.20 = +0.16 uncertainty
        assert!((r_high.uncertainty - r_low.uncertainty - 0.16).abs() < 0.001);
    }

    #[test]
    fn uncertainty_clamped_at_0_95() {
        // Pile on every uncertainty source to verify the cap.
        let s = neutral_state(None); // unknown use-case
        let c = candidate(0.30, false, 0.75, 500, 60_000);
        let p = perf(0.20, 0.20, 0); // 0 samples + 80% error rate
        let d = drift(1.00, true);
        let r = predict_reward_for_candidate(&s, &c, Some(&p), Some(&d));
        assert!(
            (r.uncertainty - 0.95).abs() < 0.001,
            "uncertainty should be clamped to 0.95, got {:.4}", r.uncertainty
        );
    }

    #[test]
    fn confidence_is_complement_of_uncertainty() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.65, true, 0.92, 80, 8_000);
        let r = predict_reward_for_candidate(&s, &c, None, None);
        assert!((r.confidence + r.uncertainty - 1.0).abs() < 1e-9);
    }

    // ── Feature contributions tests ───────────────────────────────────────────

    #[test]
    fn feature_contributions_all_keys_present() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.60, true, 0.85, 100, 5_000);
        let r = predict_reward_for_candidate(&s, &c, None, None);
        for key in &[
            "base_router_score",
            "use_case_match",
            "reliability",
            "cost_penalty",
            "latency_penalty",
            "historical_performance",
        ] {
            assert!(
                r.feature_contributions.contains_key(*key),
                "missing key: {key}"
            );
        }
    }

    #[test]
    fn feature_contributions_signs_are_correct() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.60, true, 0.85, 200, 10_000);
        let r = predict_reward_for_candidate(&s, &c, None, None);
        assert!(r.feature_contributions["base_router_score"] > 0.0);
        assert!(r.feature_contributions["use_case_match"]    > 0.0); // capability_match=true
        assert!(r.feature_contributions["cost_penalty"]      < 0.0);
        assert!(r.feature_contributions["latency_penalty"]   < 0.0);
    }

    #[test]
    fn features_used_matches_contributions_keys() {
        let s = neutral_state(Some("product_ad"));
        let c = candidate(0.60, true, 0.85, 100, 5_000);
        let r = predict_reward_for_candidate(&s, &c, None, None);
        let mut fu = r.features_used.clone();
        let mut ck: Vec<String> = r.feature_contributions.keys().cloned().collect();
        fu.sort();
        ck.sort();
        assert_eq!(fu, ck, "features_used must match feature_contributions keys");
    }

    #[test]
    fn model_id_and_use_case_propagated() {
        let s = neutral_state(Some("cinematic_broll"));
        let mut c = candidate(0.70, true, 0.90, 0, 0);
        c.model_id = "my-model-id".to_string();
        let r = predict_reward_for_candidate(&s, &c, None, None);
        assert_eq!(r.model_id, "my-model-id");
        assert_eq!(r.use_case.as_deref(), Some("cinematic_broll"));
        assert_eq!(r.prediction_version, "v1-mvp");
    }
}
