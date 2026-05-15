use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// A single model candidate recorded for adaptive routing audit.
/// Extends the wire-level `CandidateScore` with provider identity and
/// selection flags so downstream consumers can reconstruct the full
/// decision without joining `model_registry`.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RoutingEventCandidate {
    pub model_id: Uuid,
    pub model_slug: String,
    pub provider: String,
    pub final_score: f64,
    pub score_breakdown: AdaptiveCandidateScore,
    pub estimated_cost_cents: i32,
    pub estimated_latency_seconds: i32,
    pub was_selected: bool,
    pub was_fallback: bool,
}

/// Per-model score breakdown extended with adaptive dimensions.
/// The first five fields mirror `ScoreBreakdown` in main.rs exactly so
/// values can be copied across without conversion.  The adaptive fields
/// are zero when adaptive routing is disabled.
#[derive(Debug, Serialize, Deserialize, Clone, Copy)]
pub struct AdaptiveCandidateScore {
    // Base dimensions — same semantics as ScoreBreakdown
    pub quality: f64,
    pub cost: f64,
    pub latency: f64,
    pub use_case_match: f64,
    pub reliability: f64,
    // Adaptive extensions
    pub feedback_adjustment: f64,
    pub bandit_bonus: f64,
    pub final_score: f64,
}

/// Predicted reward for a candidate model before the routing decision
/// is committed.  Stored in `routing_decisions.reward_prediction` and
/// compared against observed reward after feedback arrives.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RewardPrediction {
    pub predicted_reward: f64,
    /// Complement of `uncertainty` — kept for downstream compatibility.
    pub confidence: f64,
    /// Epistemic uncertainty in [0, 0.95]; increases with low sample count,
    /// rare use-case, high provider error rate, and detected drift.
    pub uncertainty: f64,
    pub model_id: String,
    pub use_case: Option<String>,
    /// Names of every signal that contributed to `predicted_reward`.
    pub features_used: Vec<String>,
    /// Signed contribution of each named signal to the final reward estimate.
    pub feature_contributions: HashMap<String, f64>,
    pub prediction_version: String,
}

/// State of the contextual bandit at the moment a routing decision was
/// made.  Stored in `routing_decisions.adaptive_metadata` and
/// `routing_events.adaptive_metadata`.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BanditSelectionMetadata {
    /// e.g. "epsilon-greedy", "ucb1", "thompson-sampling"
    pub policy_name: String,
    pub exploration_rate: f64,
    /// True when this decision was an exploratory draw rather than the
    /// greedy choice.
    pub was_exploration: bool,
    pub arm_index: usize,
    pub arm_score: f64,
    pub context_features: Vec<String>,
    /// P(selected arm | state) — epsilon/n for exploration,
    /// (1-epsilon + epsilon/n) for the greedy arm, 1.0 for static/UCB routing.
    pub propensity_score: f64,
    /// `action_id` of the `AdaptiveCandidate` that was chosen.
    pub selected_action_id: Uuid,
    /// "static_score" | "exploration" | "exploit_highest_reward" | "ucb_highest_bandit_score" | "thompson_highest_sampled_reward"
    pub selection_reason: String,
    /// UCB confidence-bound scaling factor β; 0.0 for non-UCB policies.
    pub beta: f64,
    /// `predicted_reward` of the selected arm.
    pub predicted_reward: f64,
    /// Epistemic uncertainty of the selected arm.
    pub uncertainty: f64,
    /// `predicted_reward + beta * uncertainty`; equals `predicted_reward` for non-UCB/Thompson policies.
    pub final_bandit_score: f64,
    /// Thompson sample drawn for the selected arm; 0.0 for non-Thompson policies.
    pub sampled_reward: f64,
    /// Per-request drift score derived from candidate uncertainty distribution;
    /// drives the adaptive adjustment to epsilon and beta.
    pub drift_score: f64,
    /// Epsilon actually used for this request after drift adjustment;
    /// equals `exploration_rate` when drift is zero.  0.0 for non-ε-greedy policies.
    pub effective_epsilon: f64,
}

/// Distribution and performance drift signals captured at decision time.
/// `drift_score` is the scalar written to `routing_decisions.drift_score`;
/// the remaining fields are serialised into `routing_events.drift`.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DriftMetrics {
    pub drift_score: f64,
    pub drift_detected: bool,
    /// e.g. "concept", "data", "performance"
    pub drift_type: Option<String>,
    pub metric_name: Option<String>,
    /// RFC 3339 timestamps bounding the reference and current windows.
    pub reference_window_start: Option<String>,
    pub reference_window_end: Option<String>,
    pub current_window_start: Option<String>,
    pub current_window_end: Option<String>,
}

/// Per-metric drift scores included in the adaptive metadata block of the
/// route response.  Scalar fields are `Option<f64>` because they are absent
/// when the corresponding metric had no data in either window.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct DriftBreakdown {
    /// Overall drift score — maximum across all dimensions.
    pub drift_score:        f64,
    pub rlhf_drift:         Option<f64>,
    pub latency_drift:      Option<f64>,
    pub error_drift:        Option<f64>,
    pub success_drift:      Option<f64>,
    pub cost_drift:         Option<f64>,
    pub use_case_mix_drift: f64,
    pub model_mix_drift:    f64,
}

/// Structured operator-facing explanation for a routing decision.
/// All fields are derived solely from observed scoring data, bandit state,
/// and drift signals — no claims are invented.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct OperatorExplanation {
    /// One-sentence routing outcome: who was chosen, by what policy, and why.
    pub summary: String,
    /// Factual breakdown of why the chosen model won (scoring dimensions + reward).
    pub why_this_model: String,
    /// Why the runner-up was not chosen; `None` when only one candidate exists.
    pub why_not_runner_up: Option<String>,
    /// The metric names that were non-trivially weighted in this decision.
    pub main_metrics_considered: Vec<String>,
    /// Known tradeoffs accepted by choosing this model.
    pub tradeoffs: Vec<String>,
    /// Risk signals present at decision time (risk_notes, drift, uncertainty).
    pub risks: Vec<String>,
    /// Actionable monitoring suggestions tied to the specific signals seen.
    pub recommended_monitoring: Vec<String>,
    /// Overall decision confidence: "high" | "medium" | "low".
    pub confidence: String,
}

/// Prompt features extracted from the raw video generation request.
/// Written to `routing_events.telemetry` and used as context input for
/// the bandit and reward model.  All fields are optional so the struct
/// can be partially populated when classification is unavailable.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct VideoPromptFeatures {
    pub use_case: Option<String>,
    pub intent: Option<String>,
    /// Coarse complexity bucket: "low", "medium", or "high".
    pub complexity: Option<String>,
    pub style: Option<String>,
    /// Normalised 0.0–1.0.
    pub motion_complexity: Option<f64>,
    pub realism_required: Option<f64>,
    pub product_focus: Option<f64>,
    pub budget_sensitivity: Option<f64>,
    pub has_human_faces: bool,
    pub camera_movement: Option<String>,
    pub aspect_ratio_hint: Option<String>,
    pub duration_hint_seconds: Option<i32>,
    pub estimated_budget_cents: Option<i32>,
}

/// The active routing policy for a single router instance.
///
/// Resolved once at startup from `GLACIER_ROUTING_POLICY`.
/// When adaptive routing is disabled, this is always `StaticWeightedScore`
/// regardless of what the env var says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RoutingPolicyMode {
    /// Pure deterministic weighted scoring — no bandit arm selection.
    /// Always used when `GLACIER_ADAPTIVE_ROUTING_ENABLED=false`.
    #[default]
    StaticWeightedScore,
    /// ε-greedy: exploit the highest-reward arm with probability (1−ε);
    /// explore uniformly at random otherwise.
    EpsilonGreedy,
    /// Upper-Confidence-Bound: balance exploitation with an optimism bonus
    /// proportional to `ucb_beta / sqrt(n)`.
    Ucb,
    /// Thompson Sampling: draw from a Beta posterior per arm and pick the
    /// arm whose sample is highest.
    ThompsonSampling,
}

impl RoutingPolicyMode {
    /// Parse the `GLACIER_ROUTING_POLICY` string value into a typed mode.
    ///
    /// Accepts both hyphen and underscore separators.  Unknown strings fall
    /// back to `Ucb` so a mis-spelled env var does not silently disable
    /// adaptive routing.
    pub fn from_policy_str(s: &str) -> Self {
        match s.trim().to_lowercase().replace('-', "_").as_str() {
            "epsilon_greedy"                  => Self::EpsilonGreedy,
            "ucb" | "ucb1"                    => Self::Ucb,
            "thompson_sampling" | "thompson"  => Self::ThompsonSampling,
            "static" | "static_weighted_score"
            | "static_weighted" | "none"      => Self::StaticWeightedScore,
            _                                 => Self::Ucb,
        }
    }
}

impl std::fmt::Display for RoutingPolicyMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::StaticWeightedScore => "static_weighted_score",
            Self::EpsilonGreedy       => "epsilon_greedy",
            Self::Ucb                 => "ucb",
            Self::ThompsonSampling    => "thompson_sampling",
        };
        f.write_str(s)
    }
}

/// Runtime configuration controlling adaptive routing behaviour.
/// Loaded from environment variables; defaults enable adaptive features
/// so local/dev environments get the full routing stack out of the box.
/// When `enabled` is false every field is still populated but the
/// router ignores them and falls through to static weighted scoring.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct AdaptiveRoutingConfig {
    /// GLACIER_ADAPTIVE_ROUTING_ENABLED — master switch; default true.
    pub enabled: bool,

    // ── Bandit policy ────────────────────────────────────────────────
    /// Strongly-typed policy derived from `GLACIER_ROUTING_POLICY`.
    /// Forced to `StaticWeightedScore` when `enabled` is false.
    pub policy_mode: RoutingPolicyMode,
    /// GLACIER_EPSILON — ε for epsilon-greedy and starting ε for decay schedules.
    pub exploration_rate: f64,
    /// GLACIER_UCB_BETA — confidence-bound scaling factor for UCB variants.
    pub ucb_beta: f64,
    /// GLACIER_BETA_MIN — lower bound on β used by Thompson / UCB.
    pub beta_min: f64,
    /// GLACIER_BETA_MAX — upper bound on β.
    pub beta_max: f64,
    /// GLACIER_EPSILON_MIN — floor for adaptive ε decay.
    pub epsilon_min: f64,
    /// GLACIER_EPSILON_MAX — ceiling for adaptive ε decay.
    pub epsilon_max: f64,

    // ── Drift detection ──────────────────────────────────────────────
    /// GLACIER_DRIFT_RHO — EMA smoothing factor ρ ∈ (0, 1) for drift tracking.
    /// Higher values weight recent observations more heavily.
    pub drift_rho: f64,
    pub drift_detection_enabled: bool,
    /// Drift score threshold above which a drift event is flagged.
    pub drift_threshold: f64,

    // ── Reward signal ────────────────────────────────────────────────
    /// Weights for the composite reward signal; should sum to 1.0.
    pub reward_weight_feedback: f64,
    pub reward_weight_latency: f64,
    pub reward_weight_cost: f64,

    // ── Operational ──────────────────────────────────────────────────
    /// How often `model_performance_snapshots` rows are written, in seconds.
    pub snapshot_interval_seconds: u64,
    /// Minimum observations before adaptive scores influence routing.
    pub min_sample_count: u32,
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    // ── RoutingPolicyMode::from_policy_str ────────────────────────────────────

    #[test]
    fn from_policy_str_ucb() {
        assert_eq!(RoutingPolicyMode::from_policy_str("ucb"),  RoutingPolicyMode::Ucb);
        assert_eq!(RoutingPolicyMode::from_policy_str("ucb1"), RoutingPolicyMode::Ucb);
        assert_eq!(RoutingPolicyMode::from_policy_str("UCB"),  RoutingPolicyMode::Ucb);
    }

    #[test]
    fn from_policy_str_epsilon_greedy() {
        assert_eq!(RoutingPolicyMode::from_policy_str("epsilon-greedy"),  RoutingPolicyMode::EpsilonGreedy);
        assert_eq!(RoutingPolicyMode::from_policy_str("epsilon_greedy"),  RoutingPolicyMode::EpsilonGreedy);
        assert_eq!(RoutingPolicyMode::from_policy_str("Epsilon-Greedy"),  RoutingPolicyMode::EpsilonGreedy);
    }

    #[test]
    fn from_policy_str_thompson_sampling() {
        assert_eq!(RoutingPolicyMode::from_policy_str("thompson-sampling"), RoutingPolicyMode::ThompsonSampling);
        assert_eq!(RoutingPolicyMode::from_policy_str("thompson_sampling"), RoutingPolicyMode::ThompsonSampling);
        assert_eq!(RoutingPolicyMode::from_policy_str("thompson"),          RoutingPolicyMode::ThompsonSampling);
    }

    #[test]
    fn from_policy_str_static() {
        assert_eq!(RoutingPolicyMode::from_policy_str("static"),               RoutingPolicyMode::StaticWeightedScore);
        assert_eq!(RoutingPolicyMode::from_policy_str("static_weighted"),      RoutingPolicyMode::StaticWeightedScore);
        assert_eq!(RoutingPolicyMode::from_policy_str("static_weighted_score"),RoutingPolicyMode::StaticWeightedScore);
        assert_eq!(RoutingPolicyMode::from_policy_str("none"),                 RoutingPolicyMode::StaticWeightedScore);
    }

    #[test]
    fn from_policy_str_unknown_falls_back_to_ucb() {
        assert_eq!(RoutingPolicyMode::from_policy_str(""),          RoutingPolicyMode::Ucb);
        assert_eq!(RoutingPolicyMode::from_policy_str("bandit"),    RoutingPolicyMode::Ucb);
        assert_eq!(RoutingPolicyMode::from_policy_str("mystery"),   RoutingPolicyMode::Ucb);
    }

    // ── Display ───────────────────────────────────────────────────────────────

    #[test]
    fn display_roundtrips() {
        let cases = [
            (RoutingPolicyMode::StaticWeightedScore, "static_weighted_score"),
            (RoutingPolicyMode::EpsilonGreedy,       "epsilon_greedy"),
            (RoutingPolicyMode::Ucb,                 "ucb"),
            (RoutingPolicyMode::ThompsonSampling,    "thompson_sampling"),
        ];
        for (mode, expected) in cases {
            assert_eq!(mode.to_string(), expected, "Display mismatch for {mode:?}");
        }
    }

    // ── Disabled routing forces StaticWeightedScore ───────────────────────────

    #[test]
    fn disabled_adaptive_forces_static() {
        let enabled = false;
        let policy_str = "ucb";
        let mode = if enabled {
            RoutingPolicyMode::from_policy_str(policy_str)
        } else {
            RoutingPolicyMode::StaticWeightedScore
        };
        assert_eq!(mode, RoutingPolicyMode::StaticWeightedScore);
    }

    #[test]
    fn enabled_adaptive_uses_env_string() {
        let enabled = true;
        let policy_str = "thompson-sampling";
        let mode = if enabled {
            RoutingPolicyMode::from_policy_str(policy_str)
        } else {
            RoutingPolicyMode::StaticWeightedScore
        };
        assert_eq!(mode, RoutingPolicyMode::ThompsonSampling);
    }
}
