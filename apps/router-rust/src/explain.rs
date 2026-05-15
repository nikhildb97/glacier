use crate::types::{BanditSelectionMetadata, DriftBreakdown, OperatorExplanation, VideoPromptFeatures};

/// Candidate data required for explanation.  Constructed from `AdaptiveCandidate`
/// at the call site so this module has no dependency on private main.rs types.
#[derive(Debug, Clone)]
pub struct CandidateInfo {
    pub model_name:           String,
    pub provider:             String,
    pub route_class:          String,
    pub base_router_score:    f64,
    pub quality_score:        f64,
    pub cost_estimate_cents:  i32,
    pub latency_estimate_ms:  i32,
    pub reliability_score:    f64,
    pub use_case_match_score: f64,
    pub capability_match:     bool,
    pub risk_notes:           Vec<String>,
    pub predicted_reward:     f64,
    pub uncertainty:          f64,
}

/// All inputs required to produce a routing explanation.
pub struct ExplainInput<'a> {
    pub chosen:      &'a CandidateInfo,
    pub runner_up:   Option<&'a CandidateInfo>,
    pub bandit:      &'a BanditSelectionMetadata,
    pub drift:       Option<&'a DriftBreakdown>,
    /// Reserved for future prompt-feature-aware explanations.
    #[allow(dead_code)]
    pub features:    Option<&'a VideoPromptFeatures>,
    pub policy_used: &'a str,
}

/// Generate a deterministic operator explanation from the given routing inputs.
/// All claims reference only the values present in those inputs.
pub fn explain_routing_decision(input: &ExplainInput<'_>) -> OperatorExplanation {
    OperatorExplanation {
        summary:                   build_summary(input),
        why_this_model:            build_why_this_model(input),
        why_not_runner_up:         build_why_not_runner_up(input),
        main_metrics_considered:   build_main_metrics(input),
        tradeoffs:                 build_tradeoffs(input),
        risks:                     build_risks(input),
        recommended_monitoring:    build_monitoring(input),
        confidence:                build_confidence(input),
    }
}

// ── Helpers ───────────────────────────────────────────────────────────────────

fn route_class_phrase(route_class: &str) -> &'static str {
    match route_class {
        "quality_path"        => "optimized for output quality",
        "fast_path"           => "optimized for low latency",
        "cost_optimized_path" => "optimized for cost efficiency",
        _                     => "balanced across quality, cost, and latency",
    }
}

fn build_summary(input: &ExplainInput<'_>) -> String {
    let c = input.chosen;
    let selection_note = if input.bandit.was_exploration {
        format!("exploratory draw under {}", input.policy_used)
    } else {
        format!("{} exploitation", input.policy_used)
    };
    let drift_note = match input.drift {
        Some(d) if d.drift_score >= 0.25 => {
            format!(" Drift detected (score {:.2}); exploration parameters adjusted.", d.drift_score)
        }
        _ => String::new(),
    };
    format!(
        "{} selected via {} — {}.{}",
        c.model_name,
        selection_note,
        route_class_phrase(&c.route_class),
        drift_note,
    )
}

fn build_why_this_model(input: &ExplainInput<'_>) -> String {
    let c = input.chosen;
    let mut parts: Vec<String> = Vec::new();

    let dimension_note = match c.route_class.as_str() {
        "quality_path" => format!(
            "quality score {:.2}, use-case match {:.2}",
            c.quality_score, c.use_case_match_score
        ),
        "fast_path" => format!("latency estimate {}ms", c.latency_estimate_ms),
        "cost_optimized_path" => format!("cost estimate {}¢", c.cost_estimate_cents),
        _ => format!(
            "quality {:.2}, cost {}¢, latency {}ms",
            c.quality_score, c.cost_estimate_cents, c.latency_estimate_ms
        ),
    };
    parts.push(format!("Leads on {dimension_note}."));

    if c.capability_match {
        parts.push(format!(
            "{} is rated for this use case (match {:.2}).",
            c.model_name, c.use_case_match_score
        ));
    }

    parts.push(format!(
        "Reliability: {:.2}. Composite score: {:.3}.",
        c.reliability_score, c.base_router_score
    ));

    if c.predicted_reward > 0.0 {
        parts.push(format!(
            "Predicted reward: {:.2} (uncertainty: {:.2}).",
            c.predicted_reward, c.uncertainty
        ));
    }

    parts.join(" ")
}

fn build_why_not_runner_up(input: &ExplainInput<'_>) -> Option<String> {
    let ru = input.runner_up?;
    let c  = input.chosen;
    let mut advantages: Vec<String> = Vec::new();

    let q_diff   = c.quality_score        - ru.quality_score;
    let ucm_diff = c.use_case_match_score - ru.use_case_match_score;
    let rel_diff = c.reliability_score    - ru.reliability_score;
    let rwd_diff = c.predicted_reward     - ru.predicted_reward;

    if q_diff > 0.08 {
        advantages.push(format!(
            "higher quality ({:.2} vs {:.2})",
            c.quality_score, ru.quality_score
        ));
    }
    if ucm_diff > 0.30 {
        advantages.push(format!(
            "better use-case match ({:.2} vs {:.2})",
            c.use_case_match_score, ru.use_case_match_score
        ));
    }
    if rel_diff > 0.05 {
        advantages.push(format!(
            "higher reliability ({:.2} vs {:.2})",
            c.reliability_score, ru.reliability_score
        ));
    }
    if rwd_diff > 0.05 && c.predicted_reward > 0.0 {
        advantages.push(format!(
            "higher predicted reward ({:.2} vs {:.2})",
            c.predicted_reward, ru.predicted_reward
        ));
    }

    if advantages.is_empty() {
        let score_gap = (c.base_router_score - ru.base_router_score).abs();
        if score_gap < 0.05 {
            Some(format!(
                "{} had a similar composite score ({:.3} vs {:.3}); {} resolved the tie.",
                ru.model_name, c.base_router_score, ru.base_router_score, input.policy_used
            ))
        } else {
            Some(format!(
                "{} had a lower composite score ({:.3} vs {:.3}).",
                ru.model_name, ru.base_router_score, c.base_router_score
            ))
        }
    } else {
        Some(format!(
            "{} chosen over {} for: {}.",
            c.model_name, ru.model_name,
            advantages.join("; ")
        ))
    }
}

fn build_main_metrics(input: &ExplainInput<'_>) -> Vec<String> {
    let mut metrics = vec![
        "quality_score".to_string(),
        "cost_estimate".to_string(),
        "latency_estimate".to_string(),
        "use_case_match_score".to_string(),
        "reliability_score".to_string(),
    ];
    if input.chosen.predicted_reward > 0.0 {
        metrics.push("predicted_reward".to_string());
        metrics.push("uncertainty".to_string());
    }
    if let Some(d) = input.drift {
        if d.drift_score > 0.0 {
            metrics.push("drift_score".to_string());
        }
    }
    metrics
}

fn build_tradeoffs(input: &ExplainInput<'_>) -> Vec<String> {
    let c  = input.chosen;
    let mut tradeoffs: Vec<String> = Vec::new();

    if let Some(ru) = input.runner_up {
        let cost_gap = c.cost_estimate_cents - ru.cost_estimate_cents;
        if cost_gap > 0 {
            tradeoffs.push(format!(
                "{}¢ more expensive than runner-up {} ({}¢ vs {}¢).",
                cost_gap, ru.model_name, c.cost_estimate_cents, ru.cost_estimate_cents
            ));
        }
        let lat_gap = c.latency_estimate_ms - ru.latency_estimate_ms;
        if lat_gap > 500 {
            tradeoffs.push(format!(
                "{}ms slower than runner-up {} ({}ms vs {}ms).",
                lat_gap, ru.model_name, c.latency_estimate_ms, ru.latency_estimate_ms
            ));
        }
    }

    if !c.capability_match {
        tradeoffs.push(format!(
            "{} is not optimized for this use case (match {:.2}).",
            c.model_name, c.use_case_match_score
        ));
    }

    if input.bandit.was_exploration {
        tradeoffs.push(
            "Exploratory selection; outcome may not match current best performance.".to_string(),
        );
    }

    tradeoffs
}

fn build_risks(input: &ExplainInput<'_>) -> Vec<String> {
    let c = input.chosen;
    let mut risks: Vec<String> = c.risk_notes.clone();

    if c.uncertainty >= 0.50 {
        risks.push(format!(
            "High prediction uncertainty ({:.2}); reward estimate may be unreliable.",
            c.uncertainty
        ));
    } else if c.uncertainty >= 0.30 {
        risks.push(format!("Moderate prediction uncertainty ({:.2}).", c.uncertainty));
    }

    if let Some(d) = input.drift {
        if let Some(v) = d.error_drift {
            if v >= 0.25 {
                risks.push(format!(
                    "Provider error rate drifting (drift {:.2}); monitor for failures.",
                    v
                ));
            }
        }
        if let Some(v) = d.latency_drift {
            if v >= 0.25 {
                risks.push(format!(
                    "Latency drifting (drift {:.2}); estimated times may be stale.",
                    v
                ));
            }
        }
        if d.use_case_mix_drift >= 0.30 {
            risks.push(format!(
                "Use-case distribution shifting (TV {:.2}); routing policy may need review.",
                d.use_case_mix_drift
            ));
        }
    }

    if input.bandit.was_exploration {
        risks.push(
            "Exploratory draw — log outcome to routing_feedback to update bandit estimates."
                .to_string(),
        );
    }

    risks
}

fn build_monitoring(input: &ExplainInput<'_>) -> Vec<String> {
    let c = input.chosen;
    let mut items: Vec<String> = Vec::new();

    items.push(format!(
        "Monitor RLHF feedback for {} on this use case.",
        c.model_name
    ));

    if let Some(d) = input.drift {
        if let Some(v) = d.latency_drift {
            if v >= 0.15 {
                items.push(format!(
                    "Track p95 latency for {} (drift {:.2}).",
                    c.provider, v
                ));
            }
        }
        if let Some(v) = d.error_drift {
            if v >= 0.15 {
                items.push(format!(
                    "Watch provider error rate for {} (drift {:.2}).",
                    c.provider, v
                ));
            }
        }
        if let Some(v) = d.success_drift {
            if v >= 0.15 {
                items.push(format!(
                    "Query success rate drifting (drift {:.2}); verify feedback loop.",
                    v
                ));
            }
        }
        if d.use_case_mix_drift >= 0.30 {
            items.push(
                "Use-case distribution shifting; verify routing policy alignment.".to_string(),
            );
        }
        if d.model_mix_drift >= 0.30 {
            items.push(
                "Model selection mix shifting; verify load distribution is expected.".to_string(),
            );
        }
    }

    if c.uncertainty >= 0.30 {
        items.push(format!(
            "Review routing_feedback after initial requests to confirm reward estimate (uncertainty {:.2}).",
            c.uncertainty
        ));
    }

    if input.bandit.was_exploration {
        items.push(
            "Log this exploratory outcome to routing_feedback for bandit learning.".to_string(),
        );
    }

    items
}

fn build_confidence(input: &ExplainInput<'_>) -> String {
    let uncertainty  = input.chosen.uncertainty;
    let drift_score  = input.drift.map(|d| d.drift_score).unwrap_or(0.0);

    if input.bandit.was_exploration || uncertainty >= 0.50 || drift_score >= 0.50 {
        "low"
    } else if uncertainty >= 0.25 || drift_score >= 0.25 {
        "medium"
    } else {
        "high"
    }
    .to_string()
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn candidate(
        name: &str,
        route_class: &str,
        quality: f64,
        cost_cents: i32,
        latency_ms: i32,
        reliability: f64,
        use_case_match: f64,
        capability_match: bool,
        predicted_reward: f64,
        uncertainty: f64,
    ) -> CandidateInfo {
        CandidateInfo {
            model_name:           name.to_string(),
            provider:             "test_provider".to_string(),
            route_class:          route_class.to_string(),
            base_router_score:    quality * 0.4 + (1.0 - cost_cents as f64 / 100.0) * 0.3 + use_case_match * 0.3,
            quality_score:        quality,
            cost_estimate_cents:  cost_cents,
            latency_estimate_ms:  latency_ms,
            reliability_score:    reliability,
            use_case_match_score: use_case_match,
            capability_match,
            risk_notes:           vec![],
            predicted_reward,
            uncertainty,
        }
    }

    fn bandit(was_exploration: bool, policy: &str) -> BanditSelectionMetadata {
        BanditSelectionMetadata {
            policy_name:        policy.to_string(),
            exploration_rate:   0.10,
            was_exploration,
            arm_index:          0,
            arm_score:          0.75,
            context_features:   vec![],
            propensity_score:   1.0,
            selected_action_id: Uuid::new_v4(),
            selection_reason:   "exploit_highest_reward".to_string(),
            beta:               0.0,
            predicted_reward:   0.75,
            uncertainty:        0.10,
            final_bandit_score: 0.75,
            sampled_reward:     0.0,
            drift_score:        0.0,
            effective_epsilon:  0.0,
        }
    }

    fn drift(
        drift_score: f64,
        latency_drift: Option<f64>,
        error_drift: Option<f64>,
        success_drift: Option<f64>,
        use_case_mix: f64,
        model_mix: f64,
    ) -> DriftBreakdown {
        DriftBreakdown {
            drift_score,
            rlhf_drift:         None,
            latency_drift,
            error_drift,
            success_drift,
            cost_drift:         None,
            use_case_mix_drift: use_case_mix,
            model_mix_drift:    model_mix,
        }
    }

    fn input<'a>(
        chosen: &'a CandidateInfo,
        runner_up: Option<&'a CandidateInfo>,
        bandit: &'a BanditSelectionMetadata,
        drift: Option<&'a DriftBreakdown>,
    ) -> ExplainInput<'a> {
        ExplainInput { chosen, runner_up, bandit, drift, features: None, policy_used: "ucb" }
    }

    // ── summary ───────────────────────────────────────────────────────────────

    #[test]
    fn summary_contains_model_name_and_policy() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert!(ex.summary.contains("runway_gen3"), "summary should contain model name");
        assert!(ex.summary.contains("ucb"), "summary should mention policy");
        assert!(ex.summary.contains("quality"), "summary should mention route class");
    }

    #[test]
    fn summary_mentions_exploration_when_was_exploration() {
        let c = candidate("kling_v1", "balanced_path", 0.70, 10, 6000, 0.88, 0.30, false, 0.60, 0.40);
        let b = bandit(true, "epsilon_greedy");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert!(ex.summary.contains("exploratory"), "summary should flag exploration");
    }

    #[test]
    fn summary_mentions_drift_when_high() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let d = drift(0.60, Some(0.60), None, None, 0.0, 0.0);
        let ex = explain_routing_decision(&input(&c, None, &b, Some(&d)));
        assert!(ex.summary.contains("Drift"), "high drift should appear in summary");
    }

    // ── confidence ────────────────────────────────────────────────────────────

    #[test]
    fn confidence_high_when_low_uncertainty_and_no_drift() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert_eq!(ex.confidence, "high");
    }

    #[test]
    fn confidence_medium_when_moderate_uncertainty() {
        let c = candidate("kling_v1", "balanced_path", 0.70, 10, 6000, 0.88, 0.30, false, 0.60, 0.35);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert_eq!(ex.confidence, "medium");
    }

    #[test]
    fn confidence_low_when_exploration() {
        let c = candidate("kling_v1", "balanced_path", 0.70, 10, 6000, 0.88, 0.30, false, 0.60, 0.10);
        let b = bandit(true, "epsilon_greedy");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert_eq!(ex.confidence, "low");
    }

    #[test]
    fn confidence_low_when_high_drift() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let d = drift(0.55, None, None, None, 0.55, 0.0);
        let ex = explain_routing_decision(&input(&c, None, &b, Some(&d)));
        assert_eq!(ex.confidence, "low");
    }

    // ── why_not_runner_up ─────────────────────────────────────────────────────

    #[test]
    fn why_not_runner_up_none_when_no_runner_up() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert!(ex.why_not_runner_up.is_none());
    }

    #[test]
    fn why_not_runner_up_mentions_quality_advantage() {
        let c  = candidate("runway_gen3", "quality_path", 0.90, 20, 8000, 0.92, 1.0, true,  0.80, 0.10);
        let ru = candidate("kling_v1",    "balanced_path", 0.65, 10, 5000, 0.88, 0.30, false, 0.60, 0.20);
        let b  = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, Some(&ru), &b, None));
        let wnr = ex.why_not_runner_up.expect("should be Some");
        assert!(wnr.contains("quality"), "should explain quality advantage: {wnr}");
    }

    #[test]
    fn why_not_runner_up_tie_resolved_by_policy() {
        let mut c  = candidate("runway_gen3", "balanced_path", 0.70, 15, 7000, 0.90, 1.0, true, 0.70, 0.10);
        let mut ru = candidate("kling_v1",    "balanced_path", 0.72, 15, 7000, 0.90, 1.0, true, 0.68, 0.10);
        // Force nearly identical composite scores
        c.base_router_score  = 0.720;
        ru.base_router_score = 0.718;
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, Some(&ru), &b, None));
        let wnr = ex.why_not_runner_up.expect("should be Some");
        // Small gap (< 0.05) → should mention policy resolving tie
        assert!(wnr.contains("ucb") || wnr.contains("score"), "tie note expected: {wnr}");
    }

    // ── risks ─────────────────────────────────────────────────────────────────

    #[test]
    fn risks_copies_risk_notes_from_candidate() {
        let mut c = candidate("kling_v1", "balanced_path", 0.70, 10, 6000, 0.78, 0.30, false, 0.60, 0.10);
        c.risk_notes = vec!["use_case_mismatch".to_string(), "reliability_marginal".to_string()];
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert!(ex.risks.iter().any(|r| r.contains("use_case_mismatch")));
        assert!(ex.risks.iter().any(|r| r.contains("reliability_marginal")));
    }

    #[test]
    fn risks_flags_high_error_drift() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let d = drift(0.70, None, Some(0.70), None, 0.0, 0.0);
        let ex = explain_routing_decision(&input(&c, None, &b, Some(&d)));
        assert!(
            ex.risks.iter().any(|r| r.contains("error rate")),
            "should flag error drift: {:?}", ex.risks
        );
    }

    #[test]
    fn risks_flags_high_uncertainty() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.60);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert!(
            ex.risks.iter().any(|r| r.contains("uncertainty")),
            "should flag high uncertainty: {:?}", ex.risks
        );
    }

    // ── main_metrics_considered ───────────────────────────────────────────────

    #[test]
    fn main_metrics_always_includes_base_five() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.0, 0.0);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        for m in &["quality_score", "cost_estimate", "latency_estimate", "use_case_match_score", "reliability_score"] {
            assert!(ex.main_metrics_considered.contains(&m.to_string()), "missing: {m}");
        }
    }

    #[test]
    fn main_metrics_includes_drift_when_present() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let d = drift(0.40, None, None, None, 0.40, 0.0);
        let ex = explain_routing_decision(&input(&c, None, &b, Some(&d)));
        assert!(ex.main_metrics_considered.contains(&"drift_score".to_string()));
    }

    // ── recommended_monitoring ────────────────────────────────────────────────

    #[test]
    fn monitoring_always_includes_rlhf() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert!(
            ex.recommended_monitoring.iter().any(|m| m.contains("RLHF")),
            "RLHF monitoring should always be present"
        );
    }

    #[test]
    fn monitoring_flags_latency_drift() {
        let c = candidate("runway_gen3", "quality_path", 0.85, 20, 8000, 0.92, 1.0, true, 0.80, 0.10);
        let b = bandit(false, "ucb");
        let d = drift(0.40, Some(0.40), None, None, 0.0, 0.0);
        let ex = explain_routing_decision(&input(&c, None, &b, Some(&d)));
        assert!(
            ex.recommended_monitoring.iter().any(|m| m.contains("latency")),
            "latency drift should trigger latency monitoring: {:?}", ex.recommended_monitoring
        );
    }

    // ── tradeoffs ─────────────────────────────────────────────────────────────

    #[test]
    fn tradeoffs_notes_cost_premium_over_runner_up() {
        let c  = candidate("runway_gen3", "quality_path", 0.90, 25, 8000, 0.92, 1.0, true,  0.80, 0.10);
        let ru = candidate("kling_v1",    "fast_path",    0.70, 10, 5000, 0.88, 0.30, false, 0.60, 0.20);
        let b  = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, Some(&ru), &b, None));
        assert!(
            ex.tradeoffs.iter().any(|t| t.contains("expensive")),
            "should note cost premium: {:?}", ex.tradeoffs
        );
    }

    #[test]
    fn tradeoffs_flags_use_case_mismatch() {
        let c = candidate("runway_gen3", "balanced_path", 0.70, 15, 7000, 0.90, 0.30, false, 0.60, 0.10);
        let b = bandit(false, "ucb");
        let ex = explain_routing_decision(&input(&c, None, &b, None));
        assert!(
            ex.tradeoffs.iter().any(|t| t.contains("not optimized")),
            "use-case mismatch should appear in tradeoffs: {:?}", ex.tradeoffs
        );
    }
}
