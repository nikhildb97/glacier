use axum::{
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgPoolOptions, FromRow, PgPool};
use std::{cmp::Ordering, collections::HashMap, env, net::SocketAddr, sync::Arc, time::Duration};
use tracing::info;
use uuid::Uuid;

mod types;
pub use types::{
    AdaptiveCandidateScore, AdaptiveRoutingConfig, BanditSelectionMetadata, DriftBreakdown,
    DriftMetrics, OperatorExplanation, RewardPrediction, RoutingEventCandidate,
    RoutingPolicyMode, VideoPromptFeatures,
};

mod features;
pub use features::{
    build_adaptive_state_features, extract_prompt_features, AdaptiveStateFeatures,
    ModelPerformanceStats, PromptFeatureFlags,
};

mod reward;
pub use reward::{predict_reward_for_candidate, predict_reward_for_candidate_with_learned, CandidateInput};

mod drift;
use drift::{assemble_drift, ScalarWindow};

mod explain;
use explain::{explain_routing_decision, CandidateInfo, ExplainInput};

#[derive(Clone)]
struct AppState {
    db: PgPool,
    reliability_floor: f64,
    adaptive: AdaptiveRoutingConfig,
    /// Configuration for the learned reward signal sourced from rlhf-server.
    /// `url == None` disables the HTTP call entirely; the table fallback
    /// still applies when configured.
    learned_reward: LearnedRewardConfig,
    /// Shared HTTP client for outbound calls. `reqwest::Client` is internally
    /// Arc-backed so clones are cheap and `AppState: Clone` stays trivial.
    http: reqwest::Client,
}

#[derive(Clone, Debug)]
struct LearnedRewardConfig {
    /// Base URL of the rlhf-server (no trailing slash). `None` skips the HTTP
    /// call and goes straight to the table fallback.
    url: Option<String>,
    /// Blend weight passed to predict_reward_for_candidate_with_learned. Zero
    /// disables the learned contribution entirely (router behaves as today).
    weight: f64,
    timeout: Duration,
}

#[derive(Deserialize)]
struct RouteRequest {
    prompt: String,
    intent: String,
    priority: String,
    duration_seconds: i32,
    aspect_ratio: String,
    budget_limit_cents: Option<i32>,
    input_type: String,
}

#[derive(Serialize)]
struct RouteResponse {
    selected_model_id: Uuid,
    selected_model_slug: String,
    fallback_model_id: Option<Uuid>,
    fallback_model_slug: Option<String>,
    estimated_cost_cents: i32,
    estimated_latency_seconds: i32,
    reason: String,
    decision_version: String,
    /// Routing policy weights actually applied (may differ from `priority` in the request when unknown).
    policy_used: String,
    candidates: Vec<CandidateScore>,
    weights: Weights,
    /// Adaptive candidate set; present on every response when adaptive routing is compiled in.
    #[serde(skip_serializing_if = "Option::is_none")]
    adaptive: Option<AdaptiveRouteInfo>,
}

/// Top-level adaptive payload appended to `RouteResponse`.
#[derive(Serialize)]
struct AdaptiveRouteInfo {
    candidates:                   Vec<AdaptiveCandidate>,
    selection:                    BanditSelectionMetadata,
    #[serde(rename = "operator_explanation")]
    explanation:                  OperatorExplanation,
    #[serde(skip_serializing_if = "Option::is_none")]
    drift:                        Option<DriftBreakdown>,
}

/// One entry in the adaptive candidate set — one per eligible (post-filter) model.
#[derive(Serialize)]
struct AdaptiveCandidate {
    /// Unique ID for this candidate within this routing decision.
    action_id: Uuid,
    /// Always "model_route" for router candidates.
    action_type: String,
    provider: String,
    model_id: Uuid,
    /// Human-readable model identifier (model_slug from registry).
    model_name: String,
    /// Dominant-dimension path: "fast_path" | "quality_path" | "cost_optimized_path" | "balanced_path".
    route_class: String,
    /// Weighted composite score produced by the static router (normalised 0–1).
    base_router_score: f64,
    /// Normalised quality dimension score (0–1).
    quality_score: f64,
    /// Estimated cost for this request in cents.
    cost_estimate: i32,
    /// Estimated generation latency in milliseconds.
    latency_estimate_ms: i32,
    reliability_score: f64,
    /// 1.0 when intent is in model's `best_for`, 0.3 otherwise.
    use_case_match_score: f64,
    /// True when the model's `best_for` list includes the request intent.
    capability_match: bool,
    /// Zero or more short diagnostic strings flagging potential concerns.
    risk_notes: Vec<String>,
    /// Predicted reward from the adaptive reward model (0 – 1).
    predicted_reward: f64,
    /// Epistemic uncertainty of the reward prediction (0 – 0.95).
    uncertainty: f64,
}

#[derive(Serialize)]
struct CandidateScore {
    model_id: Uuid,
    model_slug: String,
    final_score: f64,
    score_breakdown: ScoreBreakdown,
    estimated_cost_cents: i32,
    estimated_latency_seconds: i32,
    /// Path classification: "fast_path" | "quality_path" | "cost_optimized_path" | "balanced_path".
    route_class: String,
    /// Predicted reward from the adaptive reward model (0 – 1); 0.0 before enrichment.
    predicted_reward: f64,
    /// Epistemic uncertainty of the reward prediction (0 – 0.95); 0.0 before enrichment.
    uncertainty: f64,
}

#[derive(Clone, Copy, Serialize)]
struct Weights {
    quality: f64,
    cost: f64,
    latency: f64,
    use_case_match: f64,
    reliability: f64,
}

#[derive(Clone, Copy, Serialize)]
struct ScoreBreakdown {
    quality: f64,
    cost: f64,
    latency: f64,
    use_case_match: f64,
    reliability: f64,
}

#[derive(Debug, Deserialize, Serialize, FromRow, Clone)]
struct ModelRecord {
    id: Uuid,
    provider: String,
    model_slug: String,
    input_types: Vec<String>,
    output_type: String,
    best_for: Vec<String>,
    aspect_ratios: Vec<String>,
    max_duration_seconds: i32,
    avg_latency_seconds: i32,
    avg_cost_cents: i32,
    quality_score: f64,
    reliability_score: f64,
    is_active: bool,
    /// Baseline duration (seconds) for interpreting `avg_cost_cents` and (when enabled) latency scaling.
    cost_baseline_seconds: i32,
    latency_scales_with_duration: bool,
}

#[derive(Debug, FromRow)]
struct RoutingPolicyRow {
    quality_weight: f64,
    cost_weight: f64,
    latency_weight: f64,
    use_case_weight: f64,
    reliability_weight: f64,
    reliability_floor: f64,
}

#[derive(Debug, FromRow)]
struct PerformanceSnapshotRow {
    avg_reward:     Option<f64>,
    success_rate:   Option<f64>,
    p50_latency_ms: Option<f64>,
    avg_cost_usd:   Option<f64>,
    sample_count:   i32,
}

impl From<PerformanceSnapshotRow> for ModelPerformanceStats {
    fn from(row: PerformanceSnapshotRow) -> Self {
        ModelPerformanceStats {
            avg_reward:     row.avg_reward,
            success_rate:   row.success_rate,
            p50_latency_ms: row.p50_latency_ms,
            avg_cost_usd:   row.avg_cost_usd,
            sample_count:   Some(row.sample_count.max(0) as u32),
        }
    }
}

#[derive(Debug, FromRow)]
struct DriftScalarRow {
    avg_rlhf_score:      Option<f64>,
    provider_error_rate: Option<f64>,
    query_success_rate:  Option<f64>,
    p95_latency_ms:      Option<f64>,
    avg_cost_usd:        Option<f64>,
    sample_count:        i64,
}

#[derive(Debug, FromRow)]
struct DriftDistributionRow {
    label: Option<String>,
    cnt:   i64,
}

#[derive(Clone)]
struct ScoredModel {
    model: ModelRecord,
    final_score: f64,
    breakdown: ScoreBreakdown,
    estimated_cost_cents: i32,
    estimated_latency_seconds: i32,
    /// Filled by the adaptive enrichment pass in route_handler; 0.0 until then.
    predicted_reward: f64,
    /// Filled by the adaptive enrichment pass in route_handler; 0.0 until then.
    uncertainty: f64,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    checks: serde_json::Value,
}

#[derive(thiserror::Error, Debug)]
enum AppError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("no routable model found")]
    NoRoutableModel,
    #[error("database error")]
    Database(#[from] sqlx::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> axum::response::Response {
        let (status, message) = match self {
            AppError::InvalidRequest(msg) => (StatusCode::BAD_REQUEST, msg),
            AppError::NoRoutableModel => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "No eligible models after filters".to_string(),
            ),
            AppError::Database(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Internal server error".to_string(),
            ),
        };
        (status, Json(serde_json::json!({ "error": message }))).into_response()
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "router_rust=debug,tower_http=debug".into()),
        )
        .init();

    let database_url = env::var("DATABASE_URL")?;
    let router_port = env::var("ROUTER_PORT").unwrap_or_else(|_| "8081".to_string());
    let reliability_floor = env::var("RELIABILITY_FLOOR")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .unwrap_or(0.75);

    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(&database_url)
        .await?;

    let adaptive = load_adaptive_config();
    if adaptive.enabled {
        info!(
            policy = %adaptive.policy_mode,
            epsilon = adaptive.exploration_rate,
            ucb_beta = adaptive.ucb_beta,
            drift_rho = adaptive.drift_rho,
            "adaptive routing enabled"
        );
    } else {
        info!("adaptive routing disabled; using static weighted routing");
    }

    let learned_reward = load_learned_reward_config();
    if learned_reward.weight > 0.0 {
        info!(
            url = ?learned_reward.url,
            weight = learned_reward.weight,
            timeout_ms = learned_reward.timeout.as_millis() as u64,
            "learned reward signal enabled"
        );
    } else {
        info!("learned reward signal disabled (weight=0)");
    }

    let http = reqwest::Client::builder()
        .timeout(learned_reward.timeout)
        .pool_idle_timeout(Some(Duration::from_secs(60)))
        .build()
        .expect("reqwest client init");

    let state = Arc::new(AppState {
        db: pool,
        reliability_floor,
        adaptive,
        learned_reward,
        http,
    });

    let app = Router::new()
        .route("/health", get(health))
        .route("/route", post(route_handler))
        .with_state(state);

    let addr: SocketAddr = format!("0.0.0.0:{router_port}").parse()?;
    info!("router-rust listening on {addr}");

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

async fn shutdown_signal() {
    match tokio::signal::ctrl_c().await {
        Ok(()) => info!("router-rust received shutdown signal"),
        Err(err) => info!(%err, "router-rust failed to listen for shutdown signal"),
    }
}

fn load_adaptive_config() -> AdaptiveRoutingConfig {
    let enabled = env::var("GLACIER_ADAPTIVE_ROUTING_ENABLED")
        .map(|v| matches!(v.trim().to_lowercase().as_str(), "true" | "1" | "yes"))
        .unwrap_or(true);

    let raw_policy = env::var("GLACIER_ROUTING_POLICY")
        .unwrap_or_else(|_| "ucb".to_string());
    let policy_mode = if enabled {
        RoutingPolicyMode::from_policy_str(&raw_policy)
    } else {
        RoutingPolicyMode::StaticWeightedScore
    };

    let exploration_rate = parse_f64_env("GLACIER_EPSILON", 0.10, 0.0, 1.0);
    let ucb_beta        = parse_f64_env("GLACIER_UCB_BETA",    0.25, 0.0, f64::MAX);
    let beta_min        = parse_f64_env("GLACIER_BETA_MIN",    0.02, 0.0, f64::MAX);
    let beta_max        = parse_f64_env("GLACIER_BETA_MAX",    1.50, 0.0, f64::MAX);
    let epsilon_min     = parse_f64_env("GLACIER_EPSILON_MIN", 0.01, 0.0, 1.0);
    let epsilon_max     = parse_f64_env("GLACIER_EPSILON_MAX", 0.40, 0.0, 1.0);
    let drift_rho       = parse_f64_env("GLACIER_DRIFT_RHO",   0.20, 0.0, 1.0);

    AdaptiveRoutingConfig {
        enabled,
        policy_mode,
        exploration_rate,
        ucb_beta,
        beta_min,
        beta_max,
        epsilon_min,
        epsilon_max,
        drift_rho,
        drift_detection_enabled: enabled,
        drift_threshold: 0.15,
        reward_weight_feedback: 0.50,
        reward_weight_latency: 0.30,
        reward_weight_cost: 0.20,
        snapshot_interval_seconds: 3600,
        min_sample_count: 10,
    }
}

/// Parse a `f64` env var, clamping to `[min, max]`.
/// Returns `default` when the variable is absent or non-numeric.
fn parse_f64_env(key: &str, default: f64, min: f64, max: f64) -> f64 {
    env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .map(|v| v.clamp(min, max))
        .unwrap_or(default)
}

fn load_learned_reward_config() -> LearnedRewardConfig {
    let url = env::var("RLHF_SERVER_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty());
    let weight = parse_f64_env("GLACIER_LEARNED_REWARD_WEIGHT", 0.25, 0.0, 1.0);
    let timeout_ms = env::var("GLACIER_LEARNED_REWARD_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(50);
    LearnedRewardConfig {
        url,
        weight,
        timeout: Duration::from_millis(timeout_ms.max(5)),
    }
}

async fn health(State(state): State<Arc<AppState>>) -> (StatusCode, Json<HealthResponse>) {
    let db_check = check_db(&state.db).await;
    let healthy = db_check == "ok";
    let status = if healthy { "ok" } else { "degraded" };
    let code = if healthy {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(HealthResponse {
            status,
            checks: serde_json::json!({ "db": db_check }),
        }),
    )
}

/// Run SELECT 1 against the pool with a 1-second timeout. Never blocks.
/// Returns "ok" on success, a stringified diagnostic otherwise.
async fn check_db(db: &PgPool) -> String {
    match tokio::time::timeout(Duration::from_secs(1), sqlx::query("SELECT 1").execute(db)).await {
        Ok(Ok(_)) => "ok".to_string(),
        Ok(Err(e)) => format!("error: {e}"),
        Err(_) => "timeout".to_string(),
    }
}

async fn route_handler(
    State(state): State<Arc<AppState>>,
    Json(req): Json<RouteRequest>,
) -> Result<Json<RouteResponse>, AppError> {
    validate_request(&req)?;

    let (policy, policy_used) = load_policy(&state.db, &req.priority).await?;
    let models = load_active_models(&state.db).await?;

    let effective_reliability_floor = state.reliability_floor.max(policy.reliability_floor);
    let weights = Weights {
        quality: policy.quality_weight,
        cost: policy.cost_weight,
        latency: policy.latency_weight,
        use_case_match: policy.use_case_weight,
        reliability: policy.reliability_weight,
    };

    let eligible = apply_hard_filters(&models, &req, effective_reliability_floor);
    if eligible.is_empty() {
        return Err(AppError::NoRoutableModel);
    }

    let mut scored = score_models(&eligible, &req, weights);
    if scored.is_empty() {
        return Err(AppError::NoRoutableModel);
    }

    // ── Adaptive enrichment: reward prediction per candidate ─────────────────
    // Runs after static scoring so selection order is unchanged.
    // A lookup failure on any candidate is swallowed — routing must not fail
    // because performance stats are unavailable.
    let state_features = build_adaptive_state_features(
        &req.prompt,
        Some(&req.intent),
        req.duration_seconds,
        &req.aspect_ratio,
        &req.input_type,
        req.budget_limit_cents,
        scored.len(),
        None,
    );

    // Fetch DB drift once per request before the enrichment loop so reward
    // predictions include a real drift uncertainty penalty.  Fail-open: None
    // means no drift signal and predict_reward_for_candidate uses zero drift.
    let db_drift: Option<(DriftMetrics, DriftBreakdown)> =
        if state.adaptive.drift_detection_enabled {
            fetch_request_drift_metrics(&state.db, state.adaptive.drift_threshold).await
        } else {
            None
        };

    // One-shot fetch of learned rewards for all candidates from rlhf-server,
    // with table fallback. Empty map ⇒ no learned signal contributes below.
    let candidate_slugs: Vec<String> = scored.iter().map(|s| s.model.model_slug.clone()).collect();
    let learned_rewards = fetch_learned_rewards(
        state.as_ref(),
        &req.prompt,
        &req.intent,
        req.duration_seconds,
        &state_features.aspect_ratio_category,
        state_features.cost_sensitive,
        &candidate_slugs,
    )
    .await;

    for s in &mut scored {
        let perf = fetch_model_performance_snapshot(
            &state.db,
            &s.model.model_slug,
            &s.model.provider,
            Some(&req.intent),
        )
        .await;
        let ci = CandidateInput {
            model_id:            s.model.model_slug.clone(),
            use_case_match_score: s.breakdown.use_case_match,
            capability_match:    s.breakdown.use_case_match > 0.5,
            reliability_score:   s.model.reliability_score,
            cost_estimate:       s.estimated_cost_cents,
            latency_estimate_ms: s.estimated_latency_seconds * 1000,
            base_router_score:   s.final_score,
        };
        let learned = learned_rewards.get(&s.model.model_slug).copied();
        let rp = predict_reward_for_candidate_with_learned(
            &state_features,
            &ci,
            perf.as_ref(),
            db_drift.as_ref().map(|(dm, _)| dm),
            learned,
            state.learned_reward.weight,
        );
        s.predicted_reward = rp.predicted_reward;
        s.uncertainty      = rp.uncertainty;
    }

    // ── Candidate selection ───────────────────────────────────────────────────
    let n            = scored.len();
    let base_epsilon = state.adaptive.exploration_rate;
    let policy       = state.adaptive.policy_mode;

    // Whether each adaptive policy is active for this request.
    // All three are false when `adaptive.enabled` is false or the policy is
    // `StaticWeightedScore`, preserving the existing static-score path exactly.
    let use_epsilon_greedy = state.adaptive.enabled && policy == RoutingPolicyMode::EpsilonGreedy;
    let use_ucb            = state.adaptive.enabled && policy == RoutingPolicyMode::Ucb;
    let use_thompson       = state.adaptive.enabled && policy == RoutingPolicyMode::ThompsonSampling;

    // Drift score for exploration adjustment: prefer the DB value (real signal);
    // fall back to the mean-uncertainty proxy when DB drift is unavailable.
    let drift_score = db_drift
        .as_ref()
        .map(|(dm, _)| dm.drift_score)
        .unwrap_or_else(|| compute_request_drift_score(&scored));

    // Drift-adjusted epsilon and beta, clamped to their configured bounds.
    // When adaptive routing is disabled both values stay at 0.0 (unused).
    let (effective_epsilon, effective_beta) = if state.adaptive.enabled {
        apply_exploration_adjustments(&state.adaptive, drift_score)
    } else {
        (0.0, 0.0)
    };

    // thompson_samples holds one draw per arm when Thompson Sampling is active;
    // kept here so the same draw is reused for fallback selection.
    let mut thompson_samples: Option<Vec<f64>> = None;

    let (selected_idx, was_exploration) = if use_epsilon_greedy {
        select_epsilon_greedy(&scored, effective_epsilon)
    } else if use_ucb {
        (select_ucb(&scored, effective_beta), false)
    } else if use_thompson {
        let (idx, samples) = select_thompson(&scored, &mut rand::thread_rng());
        thompson_samples = Some(samples);
        (idx, false)
    } else {
        // Static path: scored is already sorted by final_score desc; index 0 is best.
        // Taken when adaptive.enabled=false OR policy=StaticWeightedScore.
        // All existing API response fields are populated identically to before.
        (0, false)
    };

    // Fallback: runner-up by the same criterion used for selection.
    let fallback_idx: Option<usize> = if use_epsilon_greedy {
        scored
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != selected_idx)
            .max_by(|(_, a), (_, b)| {
                a.predicted_reward
                    .partial_cmp(&b.predicted_reward)
                    .unwrap_or(Ordering::Equal)
            })
            .map(|(i, _)| i)
    } else if use_ucb {
        scored
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != selected_idx)
            .max_by(|(_, a), (_, b)| {
                let sa = a.predicted_reward + effective_beta * a.uncertainty;
                let sb = b.predicted_reward + effective_beta * b.uncertainty;
                sa.partial_cmp(&sb).unwrap_or(Ordering::Equal)
            })
            .map(|(i, _)| i)
    } else if use_thompson {
        let samples = thompson_samples.as_ref().expect("samples set above");
        scored
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != selected_idx)
            .max_by(|(i, _), (j, _)| {
                samples[*i].partial_cmp(&samples[*j]).unwrap_or(Ordering::Equal)
            })
            .map(|(i, _)| i)
    } else if n > 1 {
        Some(1)
    } else {
        None
    };

    // P(selected arm | state) for off-policy evaluation (IPS weight).
    // UCB, Thompson, and static are all deterministic given their scores/samples,
    // so propensity = 1.0.  Only epsilon-greedy has a non-trivial propensity,
    // and it uses the drift-adjusted effective_epsilon.
    let propensity_score = if use_epsilon_greedy {
        if was_exploration {
            effective_epsilon / n as f64
        } else {
            (1.0 - effective_epsilon) + effective_epsilon / n as f64
        }
    } else {
        1.0
    };

    let selection_reason = if use_epsilon_greedy {
        if was_exploration { "exploration" } else { "exploit_highest_reward" }
    } else if use_ucb {
        "ucb_highest_bandit_score"
    } else if use_thompson {
        "thompson_highest_sampled_reward"
    } else {
        "static_score"
    };

    // Per-arm values for metadata — extract before scored is moved.
    // `ucb_beta_for_score` is effective_beta when UCB is active, 0 otherwise,
    // so final_bandit_score degrades to predicted_reward for non-UCB policies.
    let ucb_beta_for_score   = if use_ucb { effective_beta } else { 0.0 };
    let sel_predicted_reward = scored[selected_idx].predicted_reward;
    let sel_uncertainty      = scored[selected_idx].uncertainty;
    let sel_sampled_reward   = thompson_samples
        .as_ref()
        .map(|s| s[selected_idx])
        .unwrap_or(0.0);
    let final_bandit_score   = if use_thompson {
        sel_sampled_reward
    } else {
        sel_predicted_reward + ucb_beta_for_score * sel_uncertainty
    };

    // Build adaptive candidates now so action_ids are stable before scored moves.
    let adaptive_candidates: Vec<AdaptiveCandidate> = scored
        .iter()
        .map(|s| build_adaptive_candidate(s, &req.intent, effective_reliability_floor))
        .collect();

    let selected_action_id = adaptive_candidates[selected_idx].action_id;

    let bandit_meta = BanditSelectionMetadata {
        policy_name:       policy.to_string(),
        exploration_rate:  if state.adaptive.enabled { base_epsilon } else { 0.0 },
        was_exploration,
        arm_index:         selected_idx,
        arm_score:         final_bandit_score,
        context_features:  active_context_features(&state_features),
        propensity_score,
        selected_action_id,
        selection_reason:  selection_reason.to_string(),
        beta:              ucb_beta_for_score,
        predicted_reward:  sel_predicted_reward,
        uncertainty:       sel_uncertainty,
        final_bandit_score,
        sampled_reward:    sel_sampled_reward,
        drift_score,
        effective_epsilon: if use_epsilon_greedy { effective_epsilon } else { 0.0 },
    };

    // Build operator explanation from the stable adaptive_candidates slice.
    let explanation = {
        let ac_to_info = |ac: &AdaptiveCandidate| CandidateInfo {
            model_name:           ac.model_name.clone(),
            provider:             ac.provider.clone(),
            route_class:          ac.route_class.clone(),
            base_router_score:    ac.base_router_score,
            quality_score:        ac.quality_score,
            cost_estimate_cents:  ac.cost_estimate,
            latency_estimate_ms:  ac.latency_estimate_ms,
            reliability_score:    ac.reliability_score,
            use_case_match_score: ac.use_case_match_score,
            capability_match:     ac.capability_match,
            risk_notes:           ac.risk_notes.clone(),
            predicted_reward:     ac.predicted_reward,
            uncertainty:          ac.uncertainty,
        };
        let chosen_info   = ac_to_info(&adaptive_candidates[selected_idx]);
        let runner_up_info = fallback_idx.map(|i| ac_to_info(&adaptive_candidates[i]));
        let drift_ref = db_drift.as_ref().map(|(_, bd)| bd);
        explain_routing_decision(&ExplainInput {
            chosen:      &chosen_info,
            runner_up:   runner_up_info.as_ref(),
            bandit:      &bandit_meta,
            drift:       drift_ref,
            features:    None,
            policy_used: &policy_used,
        })
    };

    // Borrow selected/fallback in a narrow scope, then drop before scored moves.
    let (sel_id, sel_slug, fb_id, fb_slug, cost_cents, latency_secs, reason) = {
        let selected = &scored[selected_idx];
        let fallback  = fallback_idx.and_then(|i| scored.get(i));
        let reason = build_reason(selected, fallback, &req.priority, req.budget_limit_cents, &policy_used);
        (
            selected.model.id,
            selected.model.model_slug.clone(),
            fallback.map(|m| m.model.id),
            fallback.map(|m| m.model.model_slug.clone()),
            selected.estimated_cost_cents,
            selected.estimated_latency_seconds,
            reason,
        )
    };

    let response = RouteResponse {
        selected_model_id:        sel_id,
        selected_model_slug:      sel_slug,
        fallback_model_id:        fb_id,
        fallback_model_slug:      fb_slug,
        estimated_cost_cents:     cost_cents,
        estimated_latency_seconds: latency_secs,
        reason,
        decision_version: "v1".to_string(),
        policy_used: policy_used.clone(),
        candidates: scored
            .into_iter()
            .map(|s| {
                let capability_match = s.model.best_for.iter().any(|b| b == &req.intent);
                let route_class = classify_candidate_path(&s.breakdown, capability_match);
                CandidateScore {
                    model_id: s.model.id,
                    model_slug: s.model.model_slug,
                    final_score: round3(s.final_score),
                    score_breakdown: ScoreBreakdown {
                        quality: round3(s.breakdown.quality),
                        cost: round3(s.breakdown.cost),
                        latency: round3(s.breakdown.latency),
                        use_case_match: round3(s.breakdown.use_case_match),
                        reliability: round3(s.breakdown.reliability),
                    },
                    estimated_cost_cents: s.estimated_cost_cents,
                    estimated_latency_seconds: s.estimated_latency_seconds,
                    route_class,
                    predicted_reward: round3(s.predicted_reward),
                    uncertainty: round3(s.uncertainty),
                }
            })
            .collect(),
        weights,
        adaptive: Some(AdaptiveRouteInfo {
            candidates:  adaptive_candidates,
            selection:   bandit_meta,
            explanation,
            drift:       db_drift.map(|(_, bd)| bd),
        }),
    };

    Ok(Json(response))
}

fn validate_request(req: &RouteRequest) -> Result<(), AppError> {
    if req.prompt.trim().is_empty() {
        return Err(AppError::InvalidRequest("prompt is required".into()));
    }
    if req.duration_seconds <= 0 {
        return Err(AppError::InvalidRequest(
            "duration_seconds must be positive".into(),
        ));
    }
    if req.duration_seconds > 30 {
        return Err(AppError::InvalidRequest(
            "duration_seconds exceeds max supported limit (30)".into(),
        ));
    }
    if req.input_type.trim().is_empty() {
        return Err(AppError::InvalidRequest("input_type is required".into()));
    }
    Ok(())
}

async fn load_policy(
    db: &PgPool,
    priority: &str,
) -> Result<(RoutingPolicyRow, String), sqlx::Error> {
    let maybe = sqlx::query_as::<_, RoutingPolicyRow>(
        r#"
        SELECT
            quality_weight,
            cost_weight,
            latency_weight,
            use_case_weight,
            reliability_weight,
            reliability_floor
        FROM routing_policies
        WHERE priority = $1
        "#,
    )
    .bind(priority)
    .fetch_optional(db)
    .await?;

    if let Some(row) = maybe {
        return Ok((row, priority.to_string()));
    }

    info!(
        requested_priority = %priority,
        fallback_policy = "balanced",
        "routing policy not found; using balanced weights"
    );

    let row = sqlx::query_as::<_, RoutingPolicyRow>(
        r#"
        SELECT
            quality_weight,
            cost_weight,
            latency_weight,
            use_case_weight,
            reliability_weight,
            reliability_floor
        FROM routing_policies
        WHERE priority = 'balanced'
        "#,
    )
    .fetch_one(db)
    .await?;
    Ok((row, "balanced".to_string()))
}

async fn load_active_models(db: &PgPool) -> Result<Vec<ModelRecord>, sqlx::Error> {
    sqlx::query_as::<_, ModelRecord>(
        r#"
        SELECT
            id,
            provider,
            model_slug,
            input_types,
            output_type,
            best_for,
            aspect_ratios,
            max_duration_seconds,
            avg_latency_seconds,
            avg_cost_cents,
            quality_score,
            reliability_score,
            is_active,
            cost_baseline_seconds,
            latency_scales_with_duration
        FROM model_registry
        WHERE is_active = true
          AND output_type = 'video'
        "#,
    )
    .fetch_all(db)
    .await
}

/// Fetch a `{model_slug -> predicted_reward}` map for the given request from
/// the rlhf-server.  On any error (URL not configured, timeout, non-2xx,
/// missing model in response) falls through to the `learned_reward_scores`
/// table lookup; on table failure returns an empty map.  Routing must never
/// fail because the learned-reward signal is unavailable.
async fn fetch_learned_rewards(
    state: &AppState,
    prompt: &str,
    use_case: &str,
    duration_seconds: i32,
    aspect_ratio_bucket: &str,
    budget_sensitive: bool,
    candidates: &[String],
) -> HashMap<String, f64> {
    if state.learned_reward.weight <= 0.0 || candidates.is_empty() {
        return HashMap::new();
    }

    // ── 1. rlhf-server HTTP call ──────────────────────────────────────────────
    if let Some(base) = &state.learned_reward.url {
        let body = serde_json::json!({
            "prompt": prompt,
            "use_case": use_case,
            "features": {
                "duration_seconds": duration_seconds,
                "aspect_ratio_bucket": aspect_ratio_bucket,
                "budget_sensitive": budget_sensitive,
            },
            "candidates": candidates,
        });
        let url = format!("{base}/score");
        match state.http.post(&url).json(&body).send().await {
            Ok(resp) if resp.status().is_success() => match resp.json::<serde_json::Value>().await {
                Ok(json) => {
                    if let Some(map) = json.get("predictions").and_then(|p| p.as_object()) {
                        let mut out = HashMap::with_capacity(map.len());
                        for (k, v) in map {
                            if let Some(f) = v.as_f64() {
                                out.insert(k.clone(), f);
                            }
                        }
                        if !out.is_empty() {
                            return out;
                        }
                    }
                    tracing::warn!(%url, "rlhf-server response had no predictions");
                }
                Err(e) => {
                    tracing::warn!(%url, error = %e, "rlhf-server response not JSON");
                }
            },
            Ok(resp) => {
                tracing::warn!(%url, status = resp.status().as_u16(), "rlhf-server non-2xx");
            }
            Err(e) => {
                tracing::warn!(%url, error = %e, "rlhf-server unreachable; using table fallback");
            }
        }
    }

    // ── 2. Postgres learned_reward_scores fallback ───────────────────────────
    match sqlx::query_as::<_, (String, f64)>(
        r#"
        SELECT model_id, predicted_reward
        FROM learned_reward_scores
        WHERE use_case = $1
          AND model_id = ANY($2)
        "#,
    )
    .bind(use_case)
    .bind(candidates)
    .fetch_all(&state.db)
    .await
    {
        Ok(rows) => rows.into_iter().collect(),
        Err(e) => {
            tracing::warn!(error = %e, "learned_reward_scores fallback failed");
            HashMap::new()
        }
    }
}

/// Return the most recent `model_performance_snapshots` row for the given
/// model, trying two levels of specificity:
///
/// 1. Exact match on `(model_id, provider, use_case)` when `use_case` is `Some`.
/// 2. Fallback to the row with a NULL `use_case` for the same model/provider.
///
/// Returns `None` when no row exists or the DB call fails.  Failures are
/// logged as warnings so the caller can continue with static scoring.
async fn fetch_model_performance_snapshot(
    db: &PgPool,
    model_id: &str,
    provider: &str,
    use_case: Option<&str>,
) -> Option<ModelPerformanceStats> {
    // ── 1. Exact match ────────────────────────────────────────────────────────
    if let Some(uc) = use_case {
        match sqlx::query_as::<_, PerformanceSnapshotRow>(
            r#"
            SELECT avg_reward, success_rate, p50_latency_ms, avg_cost_usd, sample_count
            FROM model_performance_snapshots
            WHERE model_id = $1
              AND provider = $2
              AND use_case = $3
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(model_id)
        .bind(provider)
        .bind(uc)
        .fetch_optional(db)
        .await
        {
            Ok(Some(row)) => return Some(row.into()),
            Ok(None)      => {}
            Err(e) => {
                tracing::warn!(
                    model_id,
                    provider,
                    use_case = uc,
                    error = %e,
                    "performance snapshot lookup failed; skipping adaptive signal"
                );
                return None;
            }
        }
    }

    // ── 2. Null use-case fallback ─────────────────────────────────────────────
    match sqlx::query_as::<_, PerformanceSnapshotRow>(
        r#"
        SELECT avg_reward, success_rate, p50_latency_ms, avg_cost_usd, sample_count
        FROM model_performance_snapshots
        WHERE model_id = $1
          AND provider = $2
          AND use_case IS NULL
        ORDER BY created_at DESC
        LIMIT 1
        "#,
    )
    .bind(model_id)
    .bind(provider)
    .fetch_optional(db)
    .await
    {
        Ok(Some(row)) => Some(row.into()),
        Ok(None)      => None,
        Err(e) => {
            tracing::warn!(
                model_id,
                provider,
                error = %e,
                "performance snapshot fallback lookup failed; skipping adaptive signal"
            );
            None
        }
    }
}

/// Compute per-request `DriftMetrics` from Postgres.
///
/// Runs 4 queries against `routing_feedback` (scalars) and `routing_events`
/// (use-case + model distributions), comparing the last hour (recent) against
/// the prior hour (baseline).  Returns `None` when either window has no data
/// or any query fails — the caller treats `None` as zero drift (fail-open).
async fn fetch_request_drift_metrics(
    db: &PgPool,
    threshold: f64,
) -> Option<(DriftMetrics, DriftBreakdown)> {
    // ── Q1: recent scalar metrics (last 1 hour) ───────────────────────────────
    let recent_scalar = match sqlx::query_as::<_, DriftScalarRow>(
        r#"
        SELECT
            AVG(rlhf_score)                                           AS avg_rlhf_score,
            AVG(CASE WHEN provider_error THEN 1.0 ELSE 0.0 END)      AS provider_error_rate,
            AVG(CASE WHEN query_success  THEN 1.0 ELSE 0.0 END)      AS query_success_rate,
            PERCENTILE_CONT(0.95) WITHIN GROUP (ORDER BY latency_ms) AS p95_latency_ms,
            AVG(actual_cost_usd)                                      AS avg_cost_usd,
            COUNT(*)                                                  AS sample_count
        FROM routing_feedback
        WHERE created_at >= now() - INTERVAL '1 hour'
        "#,
    )
    .fetch_one(db)
    .await
    {
        Ok(row) => row,
        Err(e) => {
            tracing::warn!(error = %e, "drift: recent scalar query failed");
            return None;
        }
    };

    // ── Q2: baseline scalar metrics (hour 1–2 ago) ────────────────────────────
    let baseline_scalar = match sqlx::query_as::<_, DriftScalarRow>(
        r#"
        SELECT
            AVG(rlhf_score)                                           AS avg_rlhf_score,
            AVG(CASE WHEN provider_error THEN 1.0 ELSE 0.0 END)      AS provider_error_rate,
            AVG(CASE WHEN query_success  THEN 1.0 ELSE 0.0 END)      AS query_success_rate,
            PERCENTILE_CONT(0.95) WITHIN GROUP (ORDER BY latency_ms) AS p95_latency_ms,
            AVG(actual_cost_usd)                                      AS avg_cost_usd,
            COUNT(*)                                                  AS sample_count
        FROM routing_feedback
        WHERE created_at >= now() - INTERVAL '2 hours'
          AND created_at <  now() - INTERVAL '1 hour'
        "#,
    )
    .fetch_one(db)
    .await
    {
        Ok(row) => row,
        Err(e) => {
            tracing::warn!(error = %e, "drift: baseline scalar query failed");
            return None;
        }
    };

    // Both windows must have data — no rows means no drift signal.
    if recent_scalar.sample_count == 0 || baseline_scalar.sample_count == 0 {
        return None;
    }

    // ── Q3: recent distributions (last 1 hour) ────────────────────────────────
    let recent_use_case_rows = match sqlx::query_as::<_, DriftDistributionRow>(
        r#"
        SELECT use_case AS label, COUNT(*) AS cnt
        FROM routing_events
        WHERE created_at >= now() - INTERVAL '1 hour'
        GROUP BY use_case
        "#,
    )
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "drift: recent use_case distribution query failed");
            return None;
        }
    };

    let recent_model_rows = match sqlx::query_as::<_, DriftDistributionRow>(
        r#"
        SELECT chosen_model AS label, COUNT(*) AS cnt
        FROM routing_events
        WHERE created_at >= now() - INTERVAL '1 hour'
        GROUP BY chosen_model
        "#,
    )
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "drift: recent model distribution query failed");
            return None;
        }
    };

    // ── Q4: baseline distributions (hour 1–2 ago) ─────────────────────────────
    let baseline_use_case_rows = match sqlx::query_as::<_, DriftDistributionRow>(
        r#"
        SELECT use_case AS label, COUNT(*) AS cnt
        FROM routing_events
        WHERE created_at >= now() - INTERVAL '2 hours'
          AND created_at <  now() - INTERVAL '1 hour'
        GROUP BY use_case
        "#,
    )
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "drift: baseline use_case distribution query failed");
            return None;
        }
    };

    let baseline_model_rows = match sqlx::query_as::<_, DriftDistributionRow>(
        r#"
        SELECT chosen_model AS label, COUNT(*) AS cnt
        FROM routing_events
        WHERE created_at >= now() - INTERVAL '2 hours'
          AND created_at <  now() - INTERVAL '1 hour'
        GROUP BY chosen_model
        "#,
    )
    .fetch_all(db)
    .await
    {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "drift: baseline model distribution query failed");
            return None;
        }
    };

    // ── Assemble scalar windows ───────────────────────────────────────────────
    let recent_sw = ScalarWindow {
        avg_rlhf_score:      recent_scalar.avg_rlhf_score,
        provider_error_rate: recent_scalar.provider_error_rate,
        query_success_rate:  recent_scalar.query_success_rate,
        p95_latency_ms:      recent_scalar.p95_latency_ms,
        avg_cost_usd:        recent_scalar.avg_cost_usd,
    };
    let baseline_sw = ScalarWindow {
        avg_rlhf_score:      baseline_scalar.avg_rlhf_score,
        provider_error_rate: baseline_scalar.provider_error_rate,
        query_success_rate:  baseline_scalar.query_success_rate,
        p95_latency_ms:      baseline_scalar.p95_latency_ms,
        avg_cost_usd:        baseline_scalar.avg_cost_usd,
    };

    // ── Build distribution maps ───────────────────────────────────────────────
    let rows_to_map = |rows: Vec<DriftDistributionRow>| {
        rows.into_iter()
            .filter_map(|r| r.label.map(|l| (l, r.cnt)))
            .collect::<std::collections::HashMap<String, i64>>()
    };
    let recent_use_case   = rows_to_map(recent_use_case_rows);
    let baseline_use_case = rows_to_map(baseline_use_case_rows);
    let recent_model      = rows_to_map(recent_model_rows);
    let baseline_model    = rows_to_map(baseline_model_rows);

    // ── Compute drift ─────────────────────────────────────────────────────────
    Some(assemble_drift(
        &recent_sw, &baseline_sw,
        &recent_use_case, &baseline_use_case,
        &recent_model, &baseline_model,
        threshold,
    ))
}

fn apply_hard_filters(
    models: &[ModelRecord],
    req: &RouteRequest,
    reliability_floor: f64,
) -> Vec<ModelRecord> {
    models
        .iter()
        .filter(|m| m.input_types.iter().any(|x| x == &req.input_type))
        .filter(|m| m.aspect_ratios.iter().any(|x| x == &req.aspect_ratio))
        .filter(|m| req.duration_seconds <= m.max_duration_seconds)
        .filter(|m| m.reliability_score >= reliability_floor)
        .filter(|m| {
            if let Some(budget) = req.budget_limit_cents {
                estimate_cost_cents(
                    m.avg_cost_cents,
                    req.duration_seconds,
                    m.cost_baseline_seconds,
                ) <= budget
            } else {
                true
            }
        })
        .cloned()
        .collect()
}

fn score_models(models: &[ModelRecord], req: &RouteRequest, weights: Weights) -> Vec<ScoredModel> {
    let estimated_costs: Vec<i32> = models
        .iter()
        .map(|m| {
            estimate_cost_cents(
                m.avg_cost_cents,
                req.duration_seconds,
                m.cost_baseline_seconds,
            )
        })
        .collect();
    let estimated_latencies: Vec<i32> = models
        .iter()
        .map(|m| estimate_latency_seconds(m, req.duration_seconds))
        .collect();

    let min_cost = estimated_costs.iter().copied().min().unwrap_or(0);
    let max_cost = estimated_costs.iter().copied().max().unwrap_or(0);

    let min_latency = estimated_latencies.iter().copied().min().unwrap_or(0);
    let max_latency = estimated_latencies.iter().copied().max().unwrap_or(0);

    let mut scored = models
        .iter()
        .map(|model| {
            let estimated_cost_cents = estimate_cost_cents(
                model.avg_cost_cents,
                req.duration_seconds,
                model.cost_baseline_seconds,
            );
            let estimated_latency_seconds = estimate_latency_seconds(model, req.duration_seconds);

            let quality = normalize_quality(model.quality_score);
            let cost = normalize_lower_is_better(
                estimated_cost_cents as f64,
                min_cost as f64,
                max_cost as f64,
            );
            let latency = normalize_lower_is_better(
                estimated_latency_seconds as f64,
                min_latency as f64,
                max_latency as f64,
            );
            let use_case_match = if model.best_for.iter().any(|s| s == &req.intent) {
                1.0
            } else {
                0.3
            };
            let reliability = model.reliability_score;

            let breakdown = ScoreBreakdown {
                quality,
                cost,
                latency,
                use_case_match,
                reliability,
            };

            let final_score = quality * weights.quality
                + cost * weights.cost
                + latency * weights.latency
                + use_case_match * weights.use_case_match
                + reliability * weights.reliability;

            ScoredModel {
                model: model.clone(),
                final_score,
                breakdown,
                estimated_cost_cents,
                estimated_latency_seconds,
                predicted_reward: 0.0,
                uncertainty: 0.0,
            }
        })
        .collect::<Vec<_>>();

    scored.sort_by(compare_scored_models);
    scored
}

fn compare_scored_models(a: &ScoredModel, b: &ScoredModel) -> Ordering {
    b.final_score
        .partial_cmp(&a.final_score)
        .unwrap_or(Ordering::Equal)
        .then_with(|| {
            b.model
                .reliability_score
                .partial_cmp(&a.model.reliability_score)
                .unwrap_or(Ordering::Equal)
        })
        .then_with(|| a.estimated_cost_cents.cmp(&b.estimated_cost_cents))
        .then_with(|| {
            a.estimated_latency_seconds
                .cmp(&b.estimated_latency_seconds)
        })
        .then_with(|| a.model.model_slug.cmp(&b.model.model_slug))
}

fn estimate_cost_cents(avg_cost_cents: i32, duration_seconds: i32, baseline_seconds: i32) -> i32 {
    if baseline_seconds <= 0 {
        return 0;
    }
    let num = avg_cost_cents as i64 * duration_seconds as i64;
    let den = baseline_seconds as i64;
    ((num + den - 1) / den).max(0) as i32
}

fn estimate_latency_seconds(model: &ModelRecord, duration_seconds: i32) -> i32 {
    let b = model.cost_baseline_seconds.max(1);
    if model.latency_scales_with_duration {
        let num = model.avg_latency_seconds as i64 * duration_seconds as i64;
        let den = b as i64;
        ((num + den - 1) / den).max(0) as i32
    } else {
        model.avg_latency_seconds
    }
}

fn normalize_quality(value_0_to_10: f64) -> f64 {
    (value_0_to_10 / 10.0).clamp(0.0, 1.0)
}

fn normalize_lower_is_better(value: f64, min: f64, max: f64) -> f64 {
    if (max - min).abs() < f64::EPSILON {
        return 1.0;
    }
    ((max - value) / (max - min)).clamp(0.0, 1.0)
}

fn build_reason(
    selected: &ScoredModel,
    fallback: Option<&ScoredModel>,
    priority: &str,
    budget: Option<i32>,
    policy_used: &str,
) -> String {
    let mut parts = vec![format!(
        "Selected {} with score {:.3} for '{}' priority (policy: '{}')",
        selected.model.model_slug, selected.final_score, priority, policy_used
    )];

    if let Some(budget) = budget {
        parts.push(format!(
            "estimated cost {} cents within budget {} cents",
            selected.estimated_cost_cents, budget
        ));
    } else {
        parts.push(format!(
            "estimated cost {} cents",
            selected.estimated_cost_cents
        ));
    }

    parts.push(format!(
        "estimated latency {} seconds",
        selected.estimated_latency_seconds
    ));

    if let Some(f) = fallback {
        parts.push(format!("fallback is {}", f.model.model_slug));
    }

    parts.join("; ")
}

/// Classify a scored candidate into a routing path based on which single
/// dimension dominates its normalised breakdown scores.
///
/// Signals:
///   quality_signal  = quality × (1.0 if capability_match else 0.3)
///   fast_signal     = latency  (normalised; 1.0 = fastest)
///   cost_signal     = cost     (normalised; 1.0 = cheapest)
///
/// When the spread between max and min signal is < 0.20 — or when two
/// non-quality signals are tied at the top — no single dimension dominates,
/// so the candidate is labelled `balanced_path`.
fn classify_candidate_path(breakdown: &ScoreBreakdown, capability_match: bool) -> String {
    let quality_signal = breakdown.quality * if capability_match { 1.0 } else { 0.3 };
    let fast_signal    = breakdown.latency;
    let cost_signal    = breakdown.cost;

    let max_signal = quality_signal.max(fast_signal).max(cost_signal);
    let min_signal = quality_signal.min(fast_signal).min(cost_signal);

    if max_signal - min_signal < 0.20 {
        return "balanced_path".to_string();
    }

    if quality_signal > fast_signal && quality_signal > cost_signal {
        "quality_path"
    } else if fast_signal > cost_signal && fast_signal > quality_signal {
        "fast_path"
    } else if cost_signal > fast_signal && cost_signal > quality_signal {
        "cost_optimized_path"
    } else {
        "balanced_path"
    }.to_string()
}

/// Epsilon-greedy arm selection.
///
/// Returns `(selected_index, was_exploration)`.  When `epsilon == 0` the
/// function is deterministic (pure exploitation); when `epsilon == 1` it
/// always explores.  The coin flip and random index use `rand::thread_rng`
/// so each call is independent.
fn select_epsilon_greedy(scored: &[ScoredModel], epsilon: f64) -> (usize, bool) {
    use rand::Rng;
    debug_assert!(!scored.is_empty());
    let mut rng = rand::thread_rng();
    let coin: f64 = rng.gen();
    if coin < epsilon {
        let idx = rng.gen_range(0..scored.len());
        (idx, true)
    } else {
        let idx = scored
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                a.predicted_reward
                    .partial_cmp(&b.predicted_reward)
                    .unwrap_or(Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);
        (idx, false)
    }
}

/// UCB arm selection: `final_bandit_score = predicted_reward + beta * uncertainty`.
///
/// Selects the arm with the highest bandit score.  Deterministic for a fixed
/// `scored` slice; no randomness needed.  Returns the index of the winner.
fn select_ucb(scored: &[ScoredModel], beta: f64) -> usize {
    debug_assert!(!scored.is_empty());
    scored
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| {
            let sa = a.predicted_reward + beta * a.uncertainty;
            let sb = b.predicted_reward + beta * b.uncertainty;
            sa.partial_cmp(&sb).unwrap_or(Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}

/// Thompson Sampling arm selection.
///
/// For each candidate draws `sampled_reward ~ Normal(predicted_reward, max(uncertainty, 0.01))`
/// using `rng`, then picks the arm with the highest draw.  Returns the selected index and the
/// full sample vector so callers can reuse the same draw for fallback selection.
///
/// Accepts any `rand::Rng` so tests can inject a seeded generator for determinism.
fn select_thompson<R: rand::Rng>(scored: &[ScoredModel], rng: &mut R) -> (usize, Vec<f64>) {
    use rand_distr::{Distribution, Normal};
    debug_assert!(!scored.is_empty());
    let samples: Vec<f64> = scored
        .iter()
        .map(|s| {
            let std_dev = s.uncertainty.max(0.01);
            Normal::new(s.predicted_reward, std_dev)
                .expect("std_dev >= 0.01 is always valid")
                .sample(rng)
        })
        .collect();
    let idx = samples
        .iter()
        .enumerate()
        .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(Ordering::Equal))
        .map(|(i, _)| i)
        .unwrap_or(0);
    (idx, samples)
}

/// Per-request drift score: mean epistemic uncertainty across enriched candidates.
///
/// Higher values indicate the reward model is uncertain about the current candidate
/// set — e.g., due to low sample counts or an unusual use-case — and should trigger
/// wider exploration.  Returns 0.0 for an empty slice (caller guarantees non-empty
/// by the time this is called, but the guard is cheap).
fn compute_request_drift_score(scored: &[ScoredModel]) -> f64 {
    if scored.is_empty() {
        return 0.0;
    }
    scored.iter().map(|s| s.uncertainty).sum::<f64>() / scored.len() as f64
}

/// Drift-adjusted exploration parameters for the current request.
///
/// ```text
/// effective_epsilon = clip(base_epsilon + rho * drift_score, epsilon_min, epsilon_max)
/// effective_beta    = clip(base_beta    + rho * drift_score, beta_min,    beta_max)
/// ```
///
/// Both values are clamped to their configured bounds so a spike in drift cannot
/// drive epsilon above `epsilon_max` or beta above `beta_max`.  The result is
/// local to the request — nothing is written back to `config`.
fn apply_exploration_adjustments(config: &AdaptiveRoutingConfig, drift_score: f64) -> (f64, f64) {
    let effective_epsilon = (config.exploration_rate + config.drift_rho * drift_score)
        .clamp(config.epsilon_min, config.epsilon_max);
    let effective_beta = (config.ucb_beta + config.drift_rho * drift_score)
        .clamp(config.beta_min, config.beta_max);
    (effective_epsilon, effective_beta)
}

/// Names of active boolean context features from `state`, used to populate
/// `BanditSelectionMetadata::context_features`.
fn active_context_features(features: &AdaptiveStateFeatures) -> Vec<String> {
    let mut names: Vec<&str> = Vec::new();
    if features.budget_constrained { names.push("budget_constrained"); }
    if features.quality_sensitive  { names.push("quality_sensitive"); }
    if features.latency_sensitive  { names.push("latency_sensitive"); }
    if features.cost_sensitive     { names.push("cost_sensitive"); }
    let f = &features.prompt_flags;
    if f.product_ad                { names.push("product_ad"); }
    if f.cinematic                 { names.push("cinematic"); }
    if f.social_reel               { names.push("social_reel"); }
    if f.talking_head              { names.push("talking_head"); }
    if f.character_animation       { names.push("character_animation"); }
    if f.motion_heavy              { names.push("motion_heavy"); }
    if f.camera_motion             { names.push("camera_motion"); }
    if f.text_or_logo_rendering    { names.push("text_or_logo_rendering"); }
    if f.high_visual_fidelity      { names.push("high_visual_fidelity"); }
    if f.fast_draft                { names.push("fast_draft"); }
    if f.requires_consistency      { names.push("requires_consistency"); }
    if f.requires_realistic_motion { names.push("requires_realistic_motion"); }
    names.into_iter().map(String::from).collect()
}

/// Build one `AdaptiveCandidate` from a scored model.
/// `reliability_floor` is the effective floor applied during hard-filtering so
/// we can flag models that barely cleared it.
fn build_adaptive_candidate(
    scored: &ScoredModel,
    intent: &str,
    reliability_floor: f64,
) -> AdaptiveCandidate {
    let capability_match = scored.model.best_for.iter().any(|s| s == intent);
    let mut risk_notes = Vec::new();
    if !capability_match {
        risk_notes.push("use_case_mismatch".to_string());
    }
    if scored.model.reliability_score < reliability_floor + 0.05 {
        risk_notes.push("reliability_marginal".to_string());
    }
    AdaptiveCandidate {
        action_id: Uuid::new_v4(),
        action_type: "model_route".to_string(),
        provider: scored.model.provider.clone(),
        model_id: scored.model.id,
        model_name: scored.model.model_slug.clone(),
        route_class: classify_candidate_path(&scored.breakdown, capability_match),
        base_router_score: round3(scored.final_score),
        quality_score: round3(scored.breakdown.quality),
        cost_estimate: scored.estimated_cost_cents,
        latency_estimate_ms: scored.estimated_latency_seconds * 1000,
        reliability_score: scored.model.reliability_score,
        use_case_match_score: round3(scored.breakdown.use_case_match),
        capability_match,
        risk_notes,
        predicted_reward: round3(scored.predicted_reward),
        uncertainty: round3(scored.uncertainty),
    }
}

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(
        slug: &str,
        cost: i32,
        latency: i32,
        quality: f64,
        reliability: f64,
        best_for: Vec<&str>,
    ) -> ModelRecord {
        ModelRecord {
            id: Uuid::new_v4(),
            provider: "test".to_string(),
            model_slug: slug.to_string(),
            input_types: vec!["text".to_string()],
            output_type: "video".to_string(),
            best_for: best_for.into_iter().map(|x| x.to_string()).collect(),
            aspect_ratios: vec!["9:16".to_string()],
            max_duration_seconds: 10,
            avg_latency_seconds: latency,
            avg_cost_cents: cost,
            quality_score: quality,
            reliability_score: reliability,
            is_active: true,
            cost_baseline_seconds: 5,
            latency_scales_with_duration: false,
        }
    }

    #[test]
    fn cheapest_priority_prefers_low_cost() {
        let models = vec![
            model("a", 100, 90, 9.0, 0.95, vec!["product_ad"]),
            model("b", 40, 150, 7.0, 0.90, vec!["product_ad"]),
        ];
        let req = RouteRequest {
            prompt: "x".into(),
            intent: "product_ad".into(),
            priority: "cheapest".into(),
            duration_seconds: 5,
            aspect_ratio: "9:16".into(),
            budget_limit_cents: None,
            input_type: "text".into(),
        };
        let scored = score_models(
            &models,
            &req,
            Weights {
                quality: 0.10,
                cost: 0.60,
                latency: 0.15,
                use_case_match: 0.10,
                reliability: 0.05,
            },
        );
        assert_eq!(scored[0].model.model_slug, "b");
    }

    #[test]
    fn hard_filter_drops_unreliable_or_over_budget() {
        let models = vec![
            model("a", 100, 90, 8.0, 0.70, vec!["product_ad"]),
            model("b", 200, 90, 8.0, 0.90, vec!["product_ad"]),
            model("c", 50, 90, 8.0, 0.90, vec!["product_ad"]),
        ];

        let req = RouteRequest {
            prompt: "x".into(),
            intent: "product_ad".into(),
            priority: "balanced".into(),
            duration_seconds: 5,
            aspect_ratio: "9:16".into(),
            budget_limit_cents: Some(80),
            input_type: "text".into(),
        };

        let out = apply_hard_filters(&models, &req, 0.75);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].model_slug, "c");
    }

    #[test]
    fn tie_breaker_prefers_reliability_then_cost_then_latency_then_slug() {
        let m1 = model("a", 50, 100, 8.0, 0.90, vec!["product_ad"]);
        let m2 = model("b", 50, 100, 8.0, 0.95, vec!["product_ad"]);

        let req = RouteRequest {
            prompt: "x".into(),
            intent: "product_ad".into(),
            priority: "balanced".into(),
            duration_seconds: 5,
            aspect_ratio: "9:16".into(),
            budget_limit_cents: None,
            input_type: "text".into(),
        };

        let scored = score_models(
            &[m1, m2],
            &req,
            Weights {
                quality: 0.5,
                cost: 0.0,
                latency: 0.0,
                use_case_match: 0.5,
                reliability: 0.0,
            },
        );

        assert_eq!(scored[0].model.model_slug, "b");
    }

    // ---- validate_request ----------------------------------------------------

    fn req(
        prompt: &str,
        duration: i32,
        aspect: &str,
        budget: Option<i32>,
        input: &str,
    ) -> RouteRequest {
        RouteRequest {
            prompt: prompt.into(),
            intent: "product_ad".into(),
            priority: "balanced".into(),
            duration_seconds: duration,
            aspect_ratio: aspect.into(),
            budget_limit_cents: budget,
            input_type: input.into(),
        }
    }

    #[test]
    fn validate_request_rejects_empty_prompt() {
        let r = req("   ", 5, "9:16", None, "text");
        assert!(matches!(
            validate_request(&r),
            Err(AppError::InvalidRequest(_))
        ));
    }

    #[test]
    fn validate_request_rejects_zero_duration() {
        let r = req("p", 0, "9:16", None, "text");
        assert!(matches!(
            validate_request(&r),
            Err(AppError::InvalidRequest(_))
        ));
    }

    #[test]
    fn validate_request_rejects_over_max_duration() {
        let r = req("p", 31, "9:16", None, "text");
        assert!(matches!(
            validate_request(&r),
            Err(AppError::InvalidRequest(_))
        ));
    }

    #[test]
    fn validate_request_accepts_max_duration() {
        let r = req("p", 30, "9:16", None, "text");
        assert!(validate_request(&r).is_ok());
    }

    #[test]
    fn validate_request_rejects_empty_input_type() {
        let r = req("p", 5, "9:16", None, "");
        assert!(matches!(
            validate_request(&r),
            Err(AppError::InvalidRequest(_))
        ));
    }

    // ---- estimate_cost_cents -------------------------------------------------

    #[test]
    fn estimate_cost_cents_at_baseline_duration() {
        assert_eq!(estimate_cost_cents(50, 5, 5), 50);
    }

    #[test]
    fn estimate_cost_cents_scales_linearly_with_duration() {
        assert_eq!(estimate_cost_cents(50, 10, 5), 100);
        assert_eq!(estimate_cost_cents(50, 30, 5), 300);
    }

    #[test]
    fn estimate_cost_cents_ceils_fractional_results() {
        assert_eq!(estimate_cost_cents(33, 1, 5), 7);
    }

    #[test]
    fn estimate_cost_respects_custom_baseline() {
        assert_eq!(estimate_cost_cents(200, 5, 10), 100);
    }

    // ---- normalize_quality ---------------------------------------------------

    #[test]
    fn normalize_quality_clamps_above_ten() {
        assert!((normalize_quality(12.0) - 1.0).abs() < f64::EPSILON);
    }

    // ---- normalize_lower_is_better ------------------------------------------

    #[test]
    fn normalize_lower_is_better_returns_one_when_min_equals_max() {
        assert!((normalize_lower_is_better(50.0, 50.0, 50.0) - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn normalize_lower_is_better_midpoint() {
        assert!((normalize_lower_is_better(70.0, 40.0, 100.0) - 0.5).abs() < f64::EPSILON);
    }

    // ---- score_models: use_case_match floor ---------------------------------

    #[test]
    fn use_case_match_floor_when_intent_not_in_best_for() {
        let m = model("a", 50, 100, 8.0, 0.9, vec!["product_ad"]);
        let mut r = req("p", 5, "9:16", None, "text");
        r.intent = "unknown_intent".into();
        let weights = Weights {
            quality: 0.0,
            cost: 0.0,
            latency: 0.0,
            use_case_match: 1.0,
            reliability: 0.0,
        };
        let scored = score_models(&[m], &r, weights);
        assert!((scored[0].final_score - 0.3).abs() < f64::EPSILON);
    }

    // ---- apply_hard_filters: per-clause coverage -----------------------------

    #[test]
    fn apply_hard_filters_drops_on_input_type_mismatch() {
        let mut m = model("a", 50, 100, 8.0, 0.9, vec!["product_ad"]);
        m.input_types = vec!["video".to_string()];
        let r = req("p", 5, "9:16", None, "text");
        assert!(apply_hard_filters(&[m], &r, 0.0).is_empty());
    }

    #[test]
    fn apply_hard_filters_drops_on_aspect_ratio_mismatch() {
        let mut m = model("a", 50, 100, 8.0, 0.9, vec!["product_ad"]);
        m.aspect_ratios = vec!["16:9".to_string()];
        let r = req("p", 5, "9:16", None, "text");
        assert!(apply_hard_filters(&[m], &r, 0.0).is_empty());
    }

    #[test]
    fn apply_hard_filters_drops_when_duration_exceeds_max() {
        let mut m = model("a", 50, 100, 8.0, 0.9, vec!["product_ad"]);
        m.max_duration_seconds = 5;
        let r = req("p", 10, "9:16", None, "text");
        assert!(apply_hard_filters(&[m], &r, 0.0).is_empty());
    }

    #[test]
    fn apply_hard_filters_skips_budget_check_when_none() {
        let m = model("a", 999, 100, 8.0, 0.9, vec!["product_ad"]);
        let r = req("p", 5, "9:16", None, "text");
        assert_eq!(apply_hard_filters(&[m], &r, 0.0).len(), 1);
    }

    // ---- PerformanceSnapshotRow -> ModelPerformanceStats --------------------

    #[test]
    fn snapshot_row_conversion_maps_all_fields() {
        let row = PerformanceSnapshotRow {
            avg_reward:     Some(0.82),
            success_rate:   Some(0.95),
            p50_latency_ms: Some(1200.0),
            avg_cost_usd:   Some(0.04),
            sample_count:   42,
        };
        let stats = ModelPerformanceStats::from(row);
        assert_eq!(stats.avg_reward,     Some(0.82));
        assert_eq!(stats.success_rate,   Some(0.95));
        assert_eq!(stats.p50_latency_ms, Some(1200.0));
        assert_eq!(stats.avg_cost_usd,   Some(0.04));
        assert_eq!(stats.sample_count,   Some(42));
    }

    #[test]
    fn snapshot_row_conversion_clamps_negative_sample_count() {
        let row = PerformanceSnapshotRow {
            avg_reward:     None,
            success_rate:   None,
            p50_latency_ms: None,
            avg_cost_usd:   None,
            sample_count:   -1,
        };
        let stats = ModelPerformanceStats::from(row);
        assert_eq!(stats.sample_count, Some(0));
    }

    // ---- AdaptiveCandidate construction -------------------------------------

    fn scored(slug: &str, cost: i32, latency: i32, quality: f64, reliability: f64, best_for: Vec<&str>) -> ScoredModel {
        let m = model(slug, cost, latency, quality, reliability, best_for);
        let q = normalize_quality(m.quality_score);
        ScoredModel {
            estimated_cost_cents: m.avg_cost_cents,
            estimated_latency_seconds: m.avg_latency_seconds,
            breakdown: ScoreBreakdown {
                quality: q,
                cost: 1.0,
                latency: 1.0,
                use_case_match: if m.best_for.iter().any(|s| s == "product_ad") { 1.0 } else { 0.3 },
                reliability: m.reliability_score,
            },
            final_score: q,
            model: m,
            predicted_reward: 0.0,
            uncertainty: 0.0,
        }
    }

    #[test]
    fn adaptive_candidate_fields() {
        let s = scored("acme_gen2", 80, 12, 8.5, 0.92, vec!["product_ad"]);
        let c = build_adaptive_candidate(&s, "product_ad", 0.75);
        assert_eq!(c.action_type, "model_route");
        assert_eq!(c.provider, "test");
        assert_eq!(c.model_id, s.model.id);
        assert_eq!(c.model_name, "acme_gen2");
        assert_eq!(c.cost_estimate, 80);
        assert_eq!(c.latency_estimate_ms, 12_000);
        assert_eq!(c.reliability_score, 0.92);
        assert!((c.quality_score - round3(normalize_quality(8.5))).abs() < 1e-9);
        assert!(c.capability_match);
        assert!(c.risk_notes.is_empty());
        // cost=1.0, latency=1.0, quality=0.85 — spread 0.15 < 0.20 → balanced
        assert_eq!(c.route_class, "balanced_path");
        // No enrichment done: both fields should reflect the 0.0 initial values.
        assert_eq!(c.predicted_reward, 0.0);
        assert_eq!(c.uncertainty, 0.0);
    }

    #[test]
    fn score_models_initialises_reward_fields_to_zero() {
        let models = vec![model("a", 50, 10, 8.0, 0.9, vec!["product_ad"])];
        let r = req("p", 5, "9:16", None, "text");
        let weights = Weights { quality: 1.0, cost: 0.0, latency: 0.0, use_case_match: 0.0, reliability: 0.0 };
        let out = score_models(&models, &r, weights);
        assert_eq!(out[0].predicted_reward, 0.0);
        assert_eq!(out[0].uncertainty, 0.0);
    }

    #[test]
    fn enriched_predicted_reward_propagates_to_adaptive_candidate() {
        let mut s = scored("acme_gen2", 80, 12, 8.5, 0.92, vec!["product_ad"]);
        s.predicted_reward = 0.73;
        s.uncertainty      = 0.35;
        let c = build_adaptive_candidate(&s, "product_ad", 0.75);
        assert!((c.predicted_reward - 0.73).abs() < 1e-9);
        assert!((c.uncertainty      - 0.35).abs() < 1e-9);
    }

    #[test]
    fn adaptive_candidate_use_case_mismatch_risk() {
        let s = scored("acme_gen2", 80, 12, 8.5, 0.92, vec!["cinematic"]);
        let c = build_adaptive_candidate(&s, "product_ad", 0.75);
        assert!(!c.capability_match);
        assert!(c.risk_notes.contains(&"use_case_mismatch".to_string()));
    }

    #[test]
    fn adaptive_candidate_reliability_marginal_risk() {
        let s = scored("budget_model", 20, 5, 6.0, 0.76, vec!["product_ad"]);
        let c = build_adaptive_candidate(&s, "product_ad", 0.75);
        assert!(c.risk_notes.contains(&"reliability_marginal".to_string()),
            "reliability 0.76 < floor 0.75 + 0.05 = 0.80 should flag marginal");
    }

    #[test]
    fn adaptive_candidate_no_risk_when_well_above_floor() {
        let s = scored("solid_model", 50, 8, 9.0, 0.99, vec!["product_ad"]);
        let c = build_adaptive_candidate(&s, "product_ad", 0.75);
        assert!(c.risk_notes.is_empty());
    }

    #[test]
    fn adaptive_candidate_latency_ms_conversion() {
        let s = scored("m", 50, 7, 8.0, 0.9, vec!["product_ad"]);
        let c = build_adaptive_candidate(&s, "product_ad", 0.0);
        assert_eq!(c.latency_estimate_ms, 7_000);
    }

    fn breakdown(quality: f64, cost: f64, latency: f64) -> ScoreBreakdown {
        ScoreBreakdown { quality, cost, latency, use_case_match: 1.0, reliability: 0.9 }
    }

    #[test]
    fn classify_candidate_path_quality_path() {
        // quality dominates; capability_match amplifies it
        let b = breakdown(0.90, 0.30, 0.40);
        assert_eq!(classify_candidate_path(&b, true), "quality_path");
    }

    #[test]
    fn classify_candidate_path_fast_path() {
        let b = breakdown(0.50, 0.30, 0.90);
        assert_eq!(classify_candidate_path(&b, true), "fast_path");
    }

    #[test]
    fn classify_candidate_path_cost_optimized_path() {
        let b = breakdown(0.40, 0.95, 0.30);
        assert_eq!(classify_candidate_path(&b, true), "cost_optimized_path");
    }

    #[test]
    fn classify_candidate_path_balanced_via_small_spread() {
        // All three signals close — no dimension dominates
        let b = breakdown(0.80, 0.85, 0.90);
        assert_eq!(classify_candidate_path(&b, true), "balanced_path");
    }

    #[test]
    fn classify_candidate_path_balanced_via_cost_latency_tie() {
        // cost and latency tied at top; neither uniquely dominates
        let b = breakdown(0.30, 0.90, 0.90);
        assert_eq!(classify_candidate_path(&b, true), "balanced_path");
    }

    #[test]
    fn classify_candidate_path_capability_mismatch_kills_quality_path() {
        // Raw quality=0.90 but capability_match=false → quality_signal=0.27
        // fast=0.30, cost=0.30 — all close → balanced_path
        let b = breakdown(0.90, 0.30, 0.30);
        assert_eq!(classify_candidate_path(&b, false), "balanced_path");
    }

    #[test]
    fn classify_candidate_path_fast_path_without_capability_match() {
        // latency clearly dominates even without capability_match boosting quality
        let b = breakdown(0.50, 0.20, 0.95);
        assert_eq!(classify_candidate_path(&b, false), "fast_path");
    }

    #[test]
    fn adaptive_candidate_count_equals_scored_count() {
        let models = vec![
            model("a", 100, 10, 9.0, 0.95, vec!["product_ad"]),
            model("b", 40, 20, 7.0, 0.90, vec!["cinematic"]),
        ];
        let r = req("x", 5, "9:16", None, "text");
        let weights = Weights { quality: 0.4, cost: 0.2, latency: 0.2, use_case_match: 0.1, reliability: 0.1 };
        let scored_models = score_models(&models, &r, weights);
        let candidates: Vec<_> = scored_models.iter()
            .map(|s| build_adaptive_candidate(s, &r.intent, 0.0))
            .collect();
        assert_eq!(candidates.len(), scored_models.len());
    }

    // ── select_epsilon_greedy ──────────────────────────────────────────────────

    fn scored_with_reward(slug: &str, predicted_reward: f64) -> ScoredModel {
        ScoredModel {
            model: model(slug, 100, 5, 8.0, 0.90, vec![]),
            final_score: 0.5,
            breakdown: ScoreBreakdown {
                quality: 0.8,
                cost: 0.5,
                latency: 0.5,
                use_case_match: 1.0,
                reliability: 0.9,
            },
            estimated_cost_cents: 100,
            estimated_latency_seconds: 5,
            predicted_reward,
            uncertainty: 0.2,
        }
    }

    #[test]
    fn epsilon_zero_always_picks_argmax_reward() {
        let scored = vec![
            scored_with_reward("low",  0.40),
            scored_with_reward("high", 0.85), // highest predicted_reward → index 1
            scored_with_reward("mid",  0.60),
        ];
        for _ in 0..30 {
            let (idx, was_exploration) = select_epsilon_greedy(&scored, 0.0);
            assert_eq!(idx, 1, "epsilon=0 must always pick argmax predicted_reward");
            assert!(!was_exploration, "epsilon=0 is never exploration");
        }
    }

    #[test]
    fn epsilon_one_always_explores() {
        let scored = vec![
            scored_with_reward("a", 0.90),
            scored_with_reward("b", 0.50),
            scored_with_reward("c", 0.30),
        ];
        for _ in 0..30 {
            let (_, was_exploration) = select_epsilon_greedy(&scored, 1.0);
            assert!(was_exploration, "epsilon=1 must always explore");
        }
    }

    #[test]
    fn epsilon_zero_single_candidate_returns_index_zero() {
        let scored = vec![scored_with_reward("only", 0.70)];
        let (idx, was_exploration) = select_epsilon_greedy(&scored, 0.0);
        assert_eq!(idx, 0);
        assert!(!was_exploration);
    }

    // ── select_ucb ────────────────────────────────────────────────────────────

    #[test]
    fn ucb_beta_zero_picks_argmax_predicted_reward() {
        let scored = vec![
            scored_with_reward("low",  0.40),
            scored_with_reward("high", 0.85), // highest reward → index 1
            scored_with_reward("mid",  0.60),
        ];
        assert_eq!(select_ucb(&scored, 0.0), 1);
    }

    #[test]
    fn ucb_high_uncertainty_flips_winner() {
        // "low_reward" has lower predicted_reward but high uncertainty.
        // With beta=0.5: low_reward score = 0.55 + 0.5*0.80 = 0.95
        //                high_reward score = 0.80 + 0.5*0.10 = 0.85
        // → low_reward (index 1) wins.
        let mut low_reward = scored_with_reward("low_reward", 0.55);
        low_reward.uncertainty = 0.80;
        let mut high_reward = scored_with_reward("high_reward", 0.80);
        high_reward.uncertainty = 0.10;
        let scored = vec![high_reward, low_reward];
        assert_eq!(select_ucb(&scored, 0.5), 1);
    }

    #[test]
    fn ucb_single_candidate_returns_zero() {
        let scored = vec![scored_with_reward("only", 0.70)];
        assert_eq!(select_ucb(&scored, 1.0), 0);
    }

    #[test]
    fn ucb_tie_on_reward_resolved_by_uncertainty() {
        // Equal predicted_reward; beta > 0 → higher uncertainty wins.
        let mut low_u = scored_with_reward("low_u",  0.70);
        low_u.uncertainty = 0.10;
        let mut high_u = scored_with_reward("high_u", 0.70);
        high_u.uncertainty = 0.50;
        // high_u is index 1
        let scored = vec![low_u, high_u];
        assert_eq!(select_ucb(&scored, 0.5), 1);
    }

    // ── compute_request_drift_score ───────────────────────────────────────────

    #[test]
    fn drift_score_is_mean_uncertainty() {
        let mut a = scored_with_reward("a", 0.5); a.uncertainty = 0.20;
        let mut b = scored_with_reward("b", 0.6); b.uncertainty = 0.40;
        let mut c = scored_with_reward("c", 0.7); c.uncertainty = 0.60;
        let scored = vec![a, b, c];
        let score = compute_request_drift_score(&scored);
        assert!((score - 0.40).abs() < 1e-10, "expected 0.40, got {score}");
    }

    #[test]
    fn drift_score_single_candidate() {
        let mut s = scored_with_reward("only", 0.7); s.uncertainty = 0.30;
        assert!((compute_request_drift_score(&[s]) - 0.30).abs() < 1e-10);
    }

    #[test]
    fn drift_score_empty_slice_is_zero() {
        assert_eq!(compute_request_drift_score(&[]), 0.0);
    }

    // ── apply_exploration_adjustments ─────────────────────────────────────────

    fn test_config(base_epsilon: f64, ucb_beta: f64, rho: f64) -> AdaptiveRoutingConfig {
        AdaptiveRoutingConfig {
            enabled:                  true,
            policy_mode:              RoutingPolicyMode::EpsilonGreedy,
            exploration_rate:         base_epsilon,
            ucb_beta,
            beta_min:                 0.02,
            beta_max:                 1.50,
            epsilon_min:              0.01,
            epsilon_max:              0.40,
            drift_rho:                rho,
            drift_detection_enabled:  true,
            drift_threshold:          0.15,
            reward_weight_feedback:   0.50,
            reward_weight_latency:    0.30,
            reward_weight_cost:       0.20,
            snapshot_interval_seconds: 3600,
            min_sample_count:         10,
        }
    }

    #[test]
    fn adjustments_with_zero_drift_return_base_values() {
        let cfg = test_config(0.10, 0.25, 0.20);
        let (eff_eps, eff_beta) = apply_exploration_adjustments(&cfg, 0.0);
        assert!((eff_eps  - 0.10).abs() < 1e-10);
        assert!((eff_beta - 0.25).abs() < 1e-10);
    }

    #[test]
    fn adjustments_increase_with_positive_drift() {
        let cfg = test_config(0.10, 0.25, 0.20);
        let (eff_eps, eff_beta) = apply_exploration_adjustments(&cfg, 0.50);
        // 0.10 + 0.20 * 0.50 = 0.20
        assert!((eff_eps  - 0.20).abs() < 1e-10, "eps {eff_eps}");
        // 0.25 + 0.20 * 0.50 = 0.35
        assert!((eff_beta - 0.35).abs() < 1e-10, "beta {eff_beta}");
    }

    #[test]
    fn adjustments_clamp_to_epsilon_max() {
        let cfg = test_config(0.39, 1.49, 0.20);
        // drift=1.0 → raw 0.39+0.20=0.59 > epsilon_max=0.40; clamped
        let (eff_eps, eff_beta) = apply_exploration_adjustments(&cfg, 1.0);
        assert!((eff_eps  - 0.40).abs() < 1e-10, "eps {eff_eps}");
        assert!((eff_beta - 1.50).abs() < 1e-10, "beta {eff_beta}");
    }

    #[test]
    fn adjustments_clamp_to_epsilon_min() {
        // rho=0 and base values already at min — should stay there
        let cfg = test_config(0.01, 0.02, 0.0);
        let (eff_eps, eff_beta) = apply_exploration_adjustments(&cfg, 0.0);
        assert!((eff_eps  - 0.01).abs() < 1e-10);
        assert!((eff_beta - 0.02).abs() < 1e-10);
    }

    // ── select_thompson ────────────────────────────────────────────────────────

    #[test]
    fn thompson_same_seed_returns_same_index() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        let scored = vec![
            scored_with_reward("a", 0.80),
            scored_with_reward("b", 0.50),
            scored_with_reward("c", 0.30),
        ];
        let (idx1, _) = select_thompson(&scored, &mut StdRng::seed_from_u64(42));
        let (idx2, _) = select_thompson(&scored, &mut StdRng::seed_from_u64(42));
        assert_eq!(idx1, idx2, "same seed must produce the same winner");
    }

    #[test]
    fn thompson_different_seeds_produce_samples() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        let scored = vec![
            scored_with_reward("a", 0.60),
            scored_with_reward("b", 0.60),
        ];
        let (_, s1) = select_thompson(&scored, &mut StdRng::seed_from_u64(1));
        let (_, s2) = select_thompson(&scored, &mut StdRng::seed_from_u64(2));
        // Different seeds almost certainly produce different samples.
        assert_ne!(s1, s2, "different seeds should produce different samples");
    }

    #[test]
    fn thompson_samples_length_equals_candidate_count() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        let scored = vec![
            scored_with_reward("a", 0.5),
            scored_with_reward("b", 0.6),
            scored_with_reward("c", 0.7),
        ];
        let (_, samples) = select_thompson(&scored, &mut StdRng::seed_from_u64(0));
        assert_eq!(samples.len(), scored.len());
    }

    #[test]
    fn thompson_large_reward_gap_winner_is_stable() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        // Gap of 1.0 with std_dev floor 0.01 → P(high wins) ≈ Φ(100) ≈ 1.0.
        let mut low = scored_with_reward("low", 0.0);
        low.uncertainty = 0.0; // clamped to 0.01
        let mut high = scored_with_reward("high", 1.0);
        high.uncertainty = 0.0; // clamped to 0.01
        let scored = vec![low, high]; // high is at index 1
        let wins: usize = (0u64..50)
            .filter(|&seed| {
                let (idx, _) = select_thompson(&scored, &mut StdRng::seed_from_u64(seed));
                idx == 1
            })
            .count();
        assert!(wins >= 49, "high reward should win nearly every draw; got {wins}/50");
    }

    #[test]
    fn thompson_single_candidate_returns_zero() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        let scored = vec![scored_with_reward("only", 0.70)];
        let (idx, samples) = select_thompson(&scored, &mut StdRng::seed_from_u64(0));
        assert_eq!(idx, 0);
        assert_eq!(samples.len(), 1);
    }

    #[test]
    fn thompson_uncertainty_floor_prevents_panic() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        // uncertainty = 0.0 must not panic (floor clamps to 0.01).
        let mut s = scored_with_reward("zero_unc", 0.5);
        s.uncertainty = 0.0;
        let scored = vec![s];
        let (idx, _) = select_thompson(&scored, &mut StdRng::seed_from_u64(0));
        assert_eq!(idx, 0);
    }

    // ── bandit selection ──────────────────────────────────────────────────────

    /// Build a `ScoredModel` with explicit `final_score`, `predicted_reward`, and
    /// `uncertainty` so tests can put the three dimensions in different orders and
    /// verify which one drives each selection algorithm.
    fn scored_full(slug: &str, final_score: f64, predicted_reward: f64, uncertainty: f64) -> ScoredModel {
        let mut s = scored_with_reward(slug, predicted_reward);
        s.final_score = final_score;
        s.uncertainty = uncertainty;
        s
    }

    /// Static path: `score_models` sorts by weighted score descending; the
    /// static dispatch always takes index 0, so it must return the same winner
    /// as the highest-scored model.
    #[test]
    fn static_policy_selects_highest_weighted_score() {
        let models = vec![
            model("low_q",  40, 5, 4.0, 0.90, vec!["product_ad"]),
            model("high_q", 40, 5, 9.0, 0.90, vec!["product_ad"]),
        ];
        let r = req("test", 5, "9:16", None, "text");
        let weights = Weights {
            quality: 1.0, cost: 0.0, latency: 0.0, use_case_match: 0.0, reliability: 0.0,
        };
        let scored = score_models(&models, &r, weights);
        // Static path is always index 0 of the score-sorted slice.
        assert_eq!(
            scored[0].model.model_slug, "high_q",
            "static path must select the highest-weighted-score model (index 0)"
        );
    }

    /// epsilon=0 must follow `predicted_reward`, not `final_score`.
    /// The two orderings are deliberately inverted: index 0 has the highest
    /// static score, index 1 has the highest predicted_reward.
    #[test]
    fn epsilon_zero_selects_max_reward_not_max_static_score() {
        let scored = vec![
            scored_full("high_static", 0.90, 0.50, 0.20), // index 0: best final_score
            scored_full("high_reward", 0.70, 0.85, 0.20), // index 1: best predicted_reward
            scored_full("low",         0.50, 0.30, 0.20),
        ];
        for _ in 0..20 {
            let (idx, was_exploration) = select_epsilon_greedy(&scored, 0.0);
            assert_eq!(idx, 1, "epsilon=0 must pick argmax predicted_reward, not argmax final_score");
            assert!(!was_exploration);
        }
    }

    /// epsilon=1 forces pure exploration; the returned index must always be a
    /// valid position in the candidate slice.
    #[test]
    fn epsilon_one_always_returns_valid_candidate_index() {
        let scored = vec![
            scored_with_reward("a", 0.9),
            scored_with_reward("b", 0.5),
            scored_with_reward("c", 0.3),
        ];
        let n = scored.len();
        for _ in 0..50 {
            let (idx, was_exploration) = select_epsilon_greedy(&scored, 1.0);
            assert!(idx < n, "index {idx} is out of bounds for n={n}");
            assert!(was_exploration, "epsilon=1 must always explore");
        }
    }

    /// With a large enough beta, the UCB uncertainty bonus must overcome any
    /// predicted_reward gap.  beta=10 makes the arithmetic obvious:
    ///   high_unc: 0.30 + 10×0.80 = 8.30
    ///   low_unc:  0.70 + 10×0.05 = 1.20  → high_unc wins.
    #[test]
    fn ucb_large_beta_selects_high_uncertainty_arm() {
        let mut high_unc = scored_full("high_unc", 0.5, 0.30, 0.80);
        high_unc.uncertainty = 0.80;
        let mut low_unc  = scored_full("low_unc",  0.5, 0.70, 0.05);
        low_unc.uncertainty  = 0.05;
        // low_unc is index 0, high_unc is index 1.
        let scored = vec![low_unc, high_unc];
        assert_eq!(
            select_ucb(&scored, 10.0), 1,
            "beta=10 must favour the high-uncertainty arm over the high-reward arm"
        );
    }

    /// Thompson Sampling must always return an index that is a valid position
    /// in the candidate slice, regardless of the RNG seed.
    #[test]
    fn thompson_always_returns_valid_candidate_index() {
        use rand::SeedableRng;
        use rand::rngs::StdRng;
        let scored = vec![
            scored_with_reward("a", 0.7),
            scored_with_reward("b", 0.5),
            scored_with_reward("c", 0.3),
        ];
        let n = scored.len();
        for seed in 0u64..100 {
            let (idx, _) = select_thompson(&scored, &mut StdRng::seed_from_u64(seed));
            assert!(
                idx < n,
                "Thompson returned out-of-bounds index {idx} for n={n} at seed={seed}"
            );
        }
    }

    /// End-to-end: high candidate uncertainty → high drift score → effective
    /// epsilon and beta exceed their base values, and neither exceeds its max.
    #[test]
    fn adaptive_exploration_raises_and_clips_effective_values() {
        // Both candidates have high uncertainty → mean ≈ 0.75.
        let mut a = scored_with_reward("a", 0.5); a.uncertainty = 0.80;
        let mut b = scored_with_reward("b", 0.6); b.uncertainty = 0.70;
        let scored = vec![a, b];

        let drift = compute_request_drift_score(&scored);
        assert!((drift - 0.75).abs() < 1e-10, "expected drift 0.75, got {drift}");

        let cfg = test_config(0.10, 0.25, 0.20);
        // expected: ε = clip(0.10 + 0.20×0.75, 0.01, 0.40) = 0.25
        //           β = clip(0.25 + 0.20×0.75, 0.02, 1.50) = 0.40
        let (eff_eps, eff_beta) = apply_exploration_adjustments(&cfg, drift);

        assert!(eff_eps > cfg.exploration_rate,
            "effective_epsilon {eff_eps:.4} must exceed base {}", cfg.exploration_rate);
        assert!(eff_beta > cfg.ucb_beta,
            "effective_beta {eff_beta:.4} must exceed base {}", cfg.ucb_beta);
        assert!(eff_eps  <= cfg.epsilon_max, "effective_epsilon must not exceed epsilon_max");
        assert!(eff_beta <= cfg.beta_max,    "effective_beta must not exceed beta_max");

        // Verify the actual clipped values.
        assert!((eff_eps  - 0.25).abs() < 1e-10, "eff_eps {eff_eps}");
        assert!((eff_beta - 0.40).abs() < 1e-10, "eff_beta {eff_beta}");
    }

    // ── active_context_features ────────────────────────────────────────────────

    #[test]
    fn active_context_features_empty_when_no_flags_set() {
        let features = AdaptiveStateFeatures::default();
        assert!(active_context_features(&features).is_empty());
    }

    #[test]
    fn active_context_features_includes_set_flags() {
        let mut features = AdaptiveStateFeatures::default();
        features.quality_sensitive = true;
        features.budget_constrained = true;
        features.prompt_flags.cinematic = true;
        let names = active_context_features(&features);
        assert!(names.contains(&"quality_sensitive".to_string()));
        assert!(names.contains(&"budget_constrained".to_string()));
        assert!(names.contains(&"cinematic".to_string()));
        assert!(!names.contains(&"latency_sensitive".to_string()));
    }
}
