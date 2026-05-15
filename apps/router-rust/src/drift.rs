use std::collections::HashMap;

use chrono::{Duration, Utc};

use crate::types::{DriftBreakdown, DriftMetrics};

/// Width of the "recent" observation window in seconds (1 hour).
pub const RECENT_WINDOW_SECS: i64 = 3_600;
/// Total history window in seconds (2 hours); the baseline occupies the
/// second hour (hours 1–2 ago), the recent window the first (last hour).
pub const BASELINE_WINDOW_SECS: i64 = 7_200;

/// Aggregate scalar metrics for one time window, produced by a DB query
/// over `routing_feedback`.  All fields are `Option<f64>` because Postgres
/// aggregate functions return NULL when no rows match the window filter.
#[derive(Debug, Clone, Default)]
pub struct ScalarWindow {
    pub avg_rlhf_score:      Option<f64>,
    pub provider_error_rate: Option<f64>,
    pub query_success_rate:  Option<f64>,
    pub p95_latency_ms:      Option<f64>,
    pub avg_cost_usd:        Option<f64>,
}

// ── Scalar drift ──────────────────────────────────────────────────────────────

/// Normalised absolute difference between two scalar values.
///
/// ```text
/// |recent − baseline| / max(|baseline|, 0.01)
/// ```
///
/// Clamped to [0, 1].  The 0.01 floor prevents division by zero when
/// the baseline is near zero.
pub fn normalized_abs_diff(recent: f64, baseline: f64) -> f64 {
    let denom = baseline.abs().max(0.01);
    ((recent - baseline).abs() / denom).clamp(0.0, 1.0)
}

/// Compute drift scores for every scalar metric where both windows have data.
///
/// Metrics where either `recent` or `baseline` is `None` are silently skipped
/// (missing data carries no drift signal).  Returns a vec of
/// `(metric_name, drift_score)` pairs.
pub fn compute_scalar_drifts(
    recent: &ScalarWindow,
    baseline: &ScalarWindow,
) -> Vec<(&'static str, f64)> {
    let mut drifts = Vec::new();
    macro_rules! push_if_both {
        ($name:literal, $r:expr, $b:expr) => {
            if let (Some(r), Some(b)) = ($r, $b) {
                drifts.push(($name, normalized_abs_diff(r, b)));
            }
        };
    }
    push_if_both!("avg_rlhf_score",      recent.avg_rlhf_score,      baseline.avg_rlhf_score);
    push_if_both!("provider_error_rate", recent.provider_error_rate,  baseline.provider_error_rate);
    push_if_both!("query_success_rate",  recent.query_success_rate,   baseline.query_success_rate);
    push_if_both!("p95_latency_ms",      recent.p95_latency_ms,       baseline.p95_latency_ms);
    push_if_both!("avg_cost_usd",        recent.avg_cost_usd,         baseline.avg_cost_usd);
    drifts
}

// ── Distribution drift ────────────────────────────────────────────────────────

/// Total variation distance between two count distributions.
///
/// Each map is normalised to proportions internally:
/// ```text
/// TV(P, Q) = 0.5 × Σ |p_i − q_i|
/// ```
/// where the sum is over the union of keys.  Returns 0.0 when either map is
/// empty — no data means no drift signal.
pub fn total_variation_distance(
    recent: &HashMap<String, i64>,
    baseline: &HashMap<String, i64>,
) -> f64 {
    let r_total = recent.values().sum::<i64>();
    let b_total = baseline.values().sum::<i64>();
    if r_total == 0 || b_total == 0 {
        return 0.0;
    }
    let r_tot = r_total as f64;
    let b_tot = b_total as f64;

    let keys: std::collections::HashSet<&String> =
        recent.keys().chain(baseline.keys()).collect();

    let tv: f64 = keys
        .iter()
        .map(|k| {
            let p = recent.get(*k).copied().unwrap_or(0) as f64 / r_tot;
            let q = baseline.get(*k).copied().unwrap_or(0) as f64 / b_tot;
            (p - q).abs()
        })
        .sum();

    (tv * 0.5).clamp(0.0, 1.0)
}

// ── Assembly ──────────────────────────────────────────────────────────────────

/// Compute all drift signals from two scalar windows and two distribution maps,
/// returning both the summary `DriftMetrics` and the per-metric `DriftBreakdown`.
///
/// This is the pure (non-async) core of `fetch_request_drift_metrics`; all DB
/// I/O is handled by the caller, which passes pre-fetched data here.
pub fn assemble_drift(
    recent_scalar:     &ScalarWindow,
    baseline_scalar:   &ScalarWindow,
    recent_use_case:   &HashMap<String, i64>,
    baseline_use_case: &HashMap<String, i64>,
    recent_model:      &HashMap<String, i64>,
    baseline_model:    &HashMap<String, i64>,
    threshold:         f64,
) -> (DriftMetrics, DriftBreakdown) {
    let scalar_drifts = compute_scalar_drifts(recent_scalar, baseline_scalar);
    let use_case_tv   = total_variation_distance(recent_use_case, baseline_use_case);
    let model_tv      = total_variation_distance(recent_model, baseline_model);

    let dm = build_drift_metrics(&scalar_drifts, use_case_tv, model_tv, threshold);

    let find = |name: &str| -> Option<f64> {
        scalar_drifts.iter().find(|(n, _)| *n == name).map(|(_, v)| *v)
    };
    let breakdown = DriftBreakdown {
        drift_score:        dm.drift_score,
        rlhf_drift:         find("avg_rlhf_score"),
        latency_drift:      find("p95_latency_ms"),
        error_drift:        find("provider_error_rate"),
        success_drift:      find("query_success_rate"),
        cost_drift:         find("avg_cost_usd"),
        use_case_mix_drift: use_case_tv,
        model_mix_drift:    model_tv,
    };

    (dm, breakdown)
}

/// Assemble a `DriftMetrics` from pre-computed per-metric drift scores.
///
/// - `drift_score` is the **maximum** across all dimensions (worst-case dominance).
/// - `drift_type` is `"distribution"` when a distribution metric wins; `"performance"` otherwise.
/// - `metric_name` names the winning metric.
/// - `drift_detected` is true when `drift_score > threshold`.
/// - Window timestamps are derived from `Utc::now()` using the module constants.
pub fn build_drift_metrics(
    scalar_drifts: &[(&'static str, f64)],
    use_case_tv:   f64,
    model_tv:      f64,
    threshold:     f64,
) -> DriftMetrics {
    let now            = Utc::now();
    let recent_start   = now - Duration::seconds(RECENT_WINDOW_SECS);
    let baseline_start = now - Duration::seconds(BASELINE_WINDOW_SECS);

    let mut all_drifts: Vec<(&str, f64)> = scalar_drifts.to_vec();
    all_drifts.push(("use_case_distribution", use_case_tv));
    all_drifts.push(("model_distribution",    model_tv));

    let (metric_name, drift_score) = all_drifts
        .iter()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
        .copied()
        .unwrap_or(("none", 0.0));

    let is_distribution =
        matches!(metric_name, "use_case_distribution" | "model_distribution");

    DriftMetrics {
        drift_score,
        drift_detected: drift_score > threshold,
        drift_type:  Some(if is_distribution { "distribution" } else { "performance" }.to_string()),
        metric_name: Some(metric_name.to_string()),
        reference_window_start: Some(baseline_start.to_rfc3339()),
        reference_window_end:   Some(recent_start.to_rfc3339()),
        current_window_start:   Some(recent_start.to_rfc3339()),
        current_window_end:     Some(now.to_rfc3339()),
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── normalized_abs_diff ───────────────────────────────────────────────────

    #[test]
    fn normalized_abs_diff_zero_when_equal() {
        assert_eq!(normalized_abs_diff(0.8, 0.8), 0.0);
        assert_eq!(normalized_abs_diff(0.0, 0.0), 0.0);
    }

    #[test]
    fn normalized_abs_diff_correct_value() {
        let d = normalized_abs_diff(1.2, 1.0);
        assert!((d - 0.2).abs() < 1e-10, "expected 0.20, got {d}");
    }

    #[test]
    fn normalized_abs_diff_clamps_to_one() {
        assert_eq!(normalized_abs_diff(1000.0, 1.0), 1.0);
        assert_eq!(normalized_abs_diff(0.0, 1000.0), 1.0);
    }

    #[test]
    fn normalized_abs_diff_near_zero_baseline_uses_floor() {
        // baseline = 0 → denom = 0.01; |1.0 / 0.01| = 100 → clamped to 1.0
        assert_eq!(normalized_abs_diff(1.0, 0.0), 1.0);
        // both zero → 0.0
        assert_eq!(normalized_abs_diff(0.0, 0.0), 0.0);
    }

    // ── total_variation_distance ──────────────────────────────────────────────

    fn counts(pairs: &[(&str, i64)]) -> HashMap<String, i64> {
        pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }

    #[test]
    fn tv_distance_zero_for_identical_distributions() {
        let m = counts(&[("a", 30), ("b", 70)]);
        assert_eq!(total_variation_distance(&m, &m.clone()), 0.0);
    }

    #[test]
    fn tv_distance_one_for_disjoint_distributions() {
        let recent   = counts(&[("a", 100)]);
        let baseline = counts(&[("b", 100)]);
        let tv = total_variation_distance(&recent, &baseline);
        assert!((tv - 1.0).abs() < 1e-10, "expected 1.0, got {tv}");
    }

    #[test]
    fn tv_distance_partial_overlap() {
        // recent:   a=50, b=50  → a: 0.50, b: 0.50
        // baseline: a=100       → a: 1.00, b: 0.00
        // TV = 0.5 × (|0.50 − 1.00| + |0.50 − 0.00|) = 0.5
        let recent   = counts(&[("a", 50), ("b", 50)]);
        let baseline = counts(&[("a", 100)]);
        let tv = total_variation_distance(&recent, &baseline);
        assert!((tv - 0.5).abs() < 1e-10, "expected 0.50, got {tv}");
    }

    #[test]
    fn tv_distance_empty_map_returns_zero() {
        let m = counts(&[("a", 10)]);
        assert_eq!(total_variation_distance(&HashMap::new(), &m), 0.0);
        assert_eq!(total_variation_distance(&m, &HashMap::new()), 0.0);
    }

    // ── compute_scalar_drifts ─────────────────────────────────────────────────

    #[test]
    fn scalar_drifts_skips_none_fields() {
        let recent = ScalarWindow {
            avg_rlhf_score:      Some(0.8),
            provider_error_rate: None,       // missing in recent → skip
            query_success_rate:  Some(0.9),
            p95_latency_ms:      None,
            avg_cost_usd:        None,
        };
        let baseline = ScalarWindow {
            avg_rlhf_score:      Some(0.6),
            provider_error_rate: Some(0.05), // present in baseline but not recent → skip
            query_success_rate:  Some(0.9),
            p95_latency_ms:      None,
            avg_cost_usd:        None,
        };
        let drifts = compute_scalar_drifts(&recent, &baseline);
        let names: Vec<&str> = drifts.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"avg_rlhf_score"),     "avg_rlhf_score should be included");
        assert!(names.contains(&"query_success_rate"), "query_success_rate should be included");
        assert!(!names.contains(&"provider_error_rate"), "provider_error_rate should be skipped");
        assert!(!names.contains(&"p95_latency_ms"),      "p95_latency_ms should be skipped");
        assert!(!names.contains(&"avg_cost_usd"),        "avg_cost_usd should be skipped");
    }

    #[test]
    fn scalar_drifts_correct_values() {
        let recent   = ScalarWindow { avg_rlhf_score: Some(0.8), ..Default::default() };
        let baseline = ScalarWindow { avg_rlhf_score: Some(0.6), ..Default::default() };
        let drifts = compute_scalar_drifts(&recent, &baseline);
        assert_eq!(drifts.len(), 1);
        // |0.8 - 0.6| / 0.6 = 0.333...
        assert!((drifts[0].1 - (0.2_f64 / 0.6)).abs() < 1e-10);
    }

    // ── build_drift_metrics ───────────────────────────────────────────────────

    #[test]
    fn build_drift_metrics_selects_max_score() {
        let scalar = vec![("avg_rlhf_score", 0.30_f64), ("p95_latency_ms", 0.15)];
        let result = build_drift_metrics(&scalar, 0.10, 0.05, 0.25);
        assert!((result.drift_score - 0.30).abs() < 1e-10, "max should be 0.30");
        assert_eq!(result.metric_name.as_deref(), Some("avg_rlhf_score"));
        assert_eq!(result.drift_type.as_deref(), Some("performance"));
    }

    #[test]
    fn build_drift_metrics_sets_detected_flag() {
        let scalar = vec![("avg_rlhf_score", 0.50_f64)];
        let detected = build_drift_metrics(&scalar, 0.0, 0.0, 0.25);
        assert!(detected.drift_detected, "0.50 > 0.25 → detected");

        let not_detected = build_drift_metrics(&[], 0.10, 0.10, 0.25);
        assert!(!not_detected.drift_detected, "0.10 ≤ 0.25 → not detected");
    }

    #[test]
    fn build_drift_metrics_distribution_type_when_tv_wins() {
        let scalar = vec![("avg_rlhf_score", 0.10_f64)];
        let result  = build_drift_metrics(&scalar, 0.80, 0.60, 0.25);
        assert_eq!(result.drift_type.as_deref(),   Some("distribution"));
        assert_eq!(result.metric_name.as_deref(),  Some("use_case_distribution"));
        assert!((result.drift_score - 0.80).abs() < 1e-10);
    }

    #[test]
    fn build_drift_metrics_performance_type_when_scalar_wins() {
        let scalar = vec![("p95_latency_ms", 0.90_f64)];
        let result  = build_drift_metrics(&scalar, 0.10, 0.10, 0.25);
        assert_eq!(result.drift_type.as_deref(),  Some("performance"));
        assert_eq!(result.metric_name.as_deref(), Some("p95_latency_ms"));
    }

    #[test]
    fn build_drift_metrics_no_data_returns_zero_score() {
        let result = build_drift_metrics(&[], 0.0, 0.0, 0.25);
        assert_eq!(result.drift_score, 0.0);
        assert!(!result.drift_detected);
    }

    #[test]
    fn build_drift_metrics_window_timestamps_are_set() {
        let result = build_drift_metrics(&[], 0.0, 0.0, 0.25);
        assert!(result.reference_window_start.is_some());
        assert!(result.reference_window_end.is_some());
        assert!(result.current_window_start.is_some());
        assert!(result.current_window_end.is_some());
    }

    // ── assemble_drift ────────────────────────────────────────────────────────

    fn empty_sw() -> ScalarWindow { ScalarWindow::default() }
    fn no_map()   -> HashMap<String, i64> { HashMap::new() }

    #[test]
    fn empty_history_returns_zero_drift() {
        let (dm, bd) = assemble_drift(
            &empty_sw(), &empty_sw(),
            &no_map(), &no_map(),
            &no_map(), &no_map(),
            0.25,
        );
        assert_eq!(dm.drift_score, 0.0);
        assert!(!dm.drift_detected);
        assert_eq!(bd.drift_score, 0.0);
        assert!(bd.rlhf_drift.is_none());
        assert!(bd.latency_drift.is_none());
        assert!(bd.error_drift.is_none());
        assert!(bd.success_drift.is_none());
        assert!(bd.cost_drift.is_none());
        assert_eq!(bd.use_case_mix_drift, 0.0);
        assert_eq!(bd.model_mix_drift, 0.0);
    }

    #[test]
    fn latency_spike_increases_latency_drift() {
        // 3000 ms recent vs 500 ms baseline → (3000-500)/500 = 5.0 → clamped 1.0
        let recent   = ScalarWindow { p95_latency_ms: Some(3000.0), ..Default::default() };
        let baseline = ScalarWindow { p95_latency_ms: Some(500.0),  ..Default::default() };
        let (_, bd) = assemble_drift(
            &recent, &baseline,
            &no_map(), &no_map(),
            &no_map(), &no_map(),
            0.25,
        );
        assert_eq!(bd.latency_drift, Some(1.0), "3000 vs 500 ms should clamp to 1.0");
        assert!(bd.latency_drift.unwrap() > bd.error_drift.unwrap_or(0.0));
    }

    #[test]
    fn error_spike_increases_error_drift() {
        // 40% errors recently vs 2% baseline → (0.40-0.02)/0.02 = 19.0 → clamped 1.0
        let recent   = ScalarWindow { provider_error_rate: Some(0.40), ..Default::default() };
        let baseline = ScalarWindow { provider_error_rate: Some(0.02), ..Default::default() };
        let (_, bd) = assemble_drift(
            &recent, &baseline,
            &no_map(), &no_map(),
            &no_map(), &no_map(),
            0.25,
        );
        assert_eq!(bd.error_drift, Some(1.0), "40% vs 2% error rate should clamp to 1.0");
    }

    #[test]
    fn success_drop_increases_success_drift() {
        // 60% success vs 95% → |0.60-0.95|/0.95 ≈ 0.368
        let recent   = ScalarWindow { query_success_rate: Some(0.60), ..Default::default() };
        let baseline = ScalarWindow { query_success_rate: Some(0.95), ..Default::default() };
        let (_, bd) = assemble_drift(
            &recent, &baseline,
            &no_map(), &no_map(),
            &no_map(), &no_map(),
            0.25,
        );
        let sd = bd.success_drift.expect("success_drift should be Some");
        let expected = (0.35_f64 / 0.95).clamp(0.0, 1.0);
        assert!((sd - expected).abs() < 1e-10, "expected {expected}, got {sd}");
        assert!(sd > 0.3);
    }

    #[test]
    fn use_case_mix_shift_increases_use_case_mix_drift() {
        // fully disjoint: all "cinematic" recently vs all "product_ad" baseline → TV = 1.0
        let recent_uc   = counts(&[("cinematic", 100)]);
        let baseline_uc = counts(&[("product_ad", 100)]);
        let (_, bd) = assemble_drift(
            &empty_sw(), &empty_sw(),
            &recent_uc, &baseline_uc,
            &no_map(), &no_map(),
            0.25,
        );
        assert!((bd.use_case_mix_drift - 1.0).abs() < 1e-10,
            "disjoint use-case distributions should give TV = 1.0");
        assert_eq!(bd.model_mix_drift, 0.0, "model map is empty so model TV should be 0");
    }

    #[test]
    fn model_mix_shift_increases_model_mix_drift() {
        // recent: runway 50%, kling 50%; baseline: runway 100%
        // TV = 0.5 * (|0.5-1.0| + |0.5-0.0|) = 0.5
        let recent_model   = counts(&[("runway_gen3", 50), ("kling_v1", 50)]);
        let baseline_model = counts(&[("runway_gen3", 100)]);
        let (_, bd) = assemble_drift(
            &empty_sw(), &empty_sw(),
            &no_map(), &no_map(),
            &recent_model, &baseline_model,
            0.25,
        );
        assert!((bd.model_mix_drift - 0.5).abs() < 1e-10,
            "50/50 vs 100/0 split should give TV = 0.5, got {}", bd.model_mix_drift);
        assert_eq!(bd.use_case_mix_drift, 0.0, "use_case map is empty so use_case TV should be 0");
    }
}
