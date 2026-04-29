use axum::{
    extract::State,
    http::StatusCode,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use sqlx::{postgres::PgPoolOptions, FromRow, PgPool};
use std::{cmp::Ordering, env, net::SocketAddr, sync::Arc, time::Duration};
use tracing::info;
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    db: PgPool,
    reliability_floor: f64,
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
}

#[derive(Serialize)]
struct CandidateScore {
    model_id: Uuid,
    model_slug: String,
    final_score: f64,
    score_breakdown: ScoreBreakdown,
    estimated_cost_cents: i32,
    estimated_latency_seconds: i32,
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

#[derive(Clone)]
struct ScoredModel {
    model: ModelRecord,
    final_score: f64,
    breakdown: ScoreBreakdown,
    estimated_cost_cents: i32,
    estimated_latency_seconds: i32,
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

    let state = Arc::new(AppState {
        db: pool,
        reliability_floor,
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

    let scored = score_models(&eligible, &req, weights);
    if scored.is_empty() {
        return Err(AppError::NoRoutableModel);
    }

    let selected = scored.first().ok_or(AppError::NoRoutableModel)?;
    let fallback = scored.get(1);

    let reason = build_reason(
        selected,
        fallback,
        &req.priority,
        req.budget_limit_cents,
        &policy_used,
    );

    let response = RouteResponse {
        selected_model_id: selected.model.id,
        selected_model_slug: selected.model.model_slug.clone(),
        fallback_model_id: fallback.map(|m| m.model.id),
        fallback_model_slug: fallback.map(|m| m.model.model_slug.clone()),
        estimated_cost_cents: selected.estimated_cost_cents,
        estimated_latency_seconds: selected.estimated_latency_seconds,
        reason,
        decision_version: "v1".to_string(),
        policy_used: policy_used.clone(),
        candidates: scored
            .into_iter()
            .map(|s| CandidateScore {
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
            })
            .collect(),
        weights,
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
}
