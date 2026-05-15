use anyhow::{Context, Result};
use axum::{extract::State, http::StatusCode, routing::get, Json, Router};
use chrono;
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::{env, net::SocketAddr, sync::Arc, time::Duration};
use tokio::sync::broadcast;
use tokio::time::Instant;
use tracing::{error, info, warn};
use uuid::Uuid;

/// Status-event messages emitted by the worker. Mirrored to api-go's
/// const block (apps/api-go/cmd/api/main.go) — the "queued" message
/// here describes a *retry* requeue and is intentionally distinct from
/// api-go's `msgGenerationQueued` ("Generation queued for processing"),
/// which describes the initial enqueue.
const MSG_RUNNING_STARTED: &str = "Worker started provider execution";
const MSG_PROVIDER_OUTPUT: &str = "Mock provider produced output";

#[derive(Clone)]
struct AppState {
    db: PgPool,
    redis: redis::Client,
    queue_name: String,
    poll_interval: Duration,
    max_retries: i32,
    mock_output_base_url: String,
    worker_port: u16,
    reaper_interval: Duration,
    outbox_poll_interval: Duration,
    running_timeout: Duration,
}

#[derive(Debug, Deserialize, Serialize)]
struct JobPayload {
    generation_id: String,
    user_id: String,
    project_id: String,
    prompt: String,
    intent: String,
    priority: String,
    duration_seconds: i32,
    aspect_ratio: String,
    selected_model: String,
    fallback_model: Option<String>,
    created_at: String,
    #[serde(default)]
    traceparent: Option<String>,
}

#[derive(Debug)]
struct GenerationState {
    status: String,
    retry_count: i32,
    estimated_cost_cents: Option<i32>,
}

#[derive(sqlx::FromRow)]
struct PendingOutboxRow {
    generation_id: Uuid,
    payload: sqlx::types::Json<serde_json::Value>,
}

#[tokio::main]
async fn main() -> Result<()> {
    load_first_available_env_files(&[".env", "../../.env", "../../../.env"]);

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "worker_rust=info,sqlx=warn".into()),
        )
        .init();

    let database_url = env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    let redis_addr = env::var("REDIS_ADDR").unwrap_or_else(|_| "localhost:6379".to_string());
    let redis_password = env::var("REDIS_PASSWORD").unwrap_or_default();
    let queue_name =
        env::var("GENERATION_QUEUE_NAME").unwrap_or_else(|_| "generation_jobs".to_string());
    let poll_interval_ms = env::var("WORKER_POLL_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(500);
    let max_retries = env::var("WORKER_MAX_RETRIES")
        .ok()
        .and_then(|v| v.parse::<i32>().ok())
        .unwrap_or(2)
        .max(0);
    let mock_output_base_url = env::var("MOCK_OUTPUT_BASE_URL")
        .unwrap_or_else(|_| "https://example.com/mock".to_string())
        .trim_end_matches('/')
        .to_string();
    let worker_port = env::var("WORKER_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(8082);

    let db = PgPoolOptions::new()
        .max_connections(10)
        .connect(&database_url)
        .await
        .context("failed to connect to postgres")?;

    let redis_url = if redis_password.is_empty() {
        format!("redis://{redis_addr}")
    } else {
        format!("redis://:{redis_password}@{redis_addr}")
    };

    let redis = redis::Client::open(redis_url).context("failed to create redis client")?;
    {
        let mut conn = redis
            .get_multiplexed_async_connection()
            .await
            .context("failed to connect to redis")?;
        let pong: String = redis::cmd("PING")
            .query_async(&mut conn)
            .await
            .context("failed to ping redis")?;
        info!(pong = %pong, "redis connected");
    }

    let reaper_interval_s = env::var("REAPER_INTERVAL_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(60);
    let outbox_poll_s = env::var("OUTBOX_POLL_INTERVAL_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(3);
    let running_timeout_s = env::var("RUNNING_TIMEOUT_SECONDS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(300);

    let state = AppState {
        db,
        redis,
        queue_name,
        poll_interval: Duration::from_millis(poll_interval_ms),
        max_retries,
        mock_output_base_url,
        worker_port,
        reaper_interval: Duration::from_secs(reaper_interval_s),
        outbox_poll_interval: Duration::from_secs(outbox_poll_s),
        running_timeout: Duration::from_secs(running_timeout_s),
    };

    info!(
        queue = %state.queue_name,
        max_retries = state.max_retries,
        worker_port = state.worker_port,
        reaper_interval_s,
        outbox_poll_s,
        running_timeout_s,
        "worker-rust started"
    );

    let (shutdown_tx, _) = broadcast::channel::<()>(1);
    let shutdown_tx_ctrl = shutdown_tx.clone();
    tokio::spawn(async move {
        match tokio::signal::ctrl_c().await {
            Ok(()) => {
                info!("worker-rust received shutdown signal");
                let _ = shutdown_tx_ctrl.send(());
            }
            Err(err) => error!(%err, "failed to listen for ctrl_c"),
        }
    });

    let health_task = tokio::spawn(run_health_server(
        Arc::new(state.clone()),
        shutdown_tx.subscribe(),
    ));
    let worker_task = tokio::spawn(run_worker_loop(state.clone(), shutdown_tx.subscribe()));
    let reaper_task = tokio::spawn(run_reaper_loop(state.clone(), shutdown_tx.subscribe()));
    let outbox_task = tokio::spawn(run_outbox_loop(state.clone(), shutdown_tx.subscribe()));

    let (h, w, r, o) = tokio::join!(health_task, worker_task, reaper_task, outbox_task);

    h.map_err(|e| anyhow::anyhow!("health task join error: {e}"))??;
    w.map_err(|e| anyhow::anyhow!("worker task join error: {e}"))??;
    r.map_err(|e| anyhow::anyhow!("reaper task join error: {e}"))??;
    o.map_err(|e| anyhow::anyhow!("outbox task join error: {e}"))??;

    Ok(())
}

async fn run_worker_loop(state: AppState, mut shutdown: broadcast::Receiver<()>) -> Result<()> {
    loop {
        tokio::select! {
            _ = shutdown.recv() => {
                info!("worker loop shutting down");
                return Ok(());
            }
            job_result = process_next_job(&state) => {
                if let Err(err) = job_result {
                    error!(error = %err, "worker iteration failed");
                    tokio::time::sleep(state.poll_interval).await;
                }
            }
        }
    }
}

async fn run_reaper_loop(state: AppState, mut shutdown: broadcast::Receiver<()>) -> Result<()> {
    loop {
        tokio::select! {
            _ = shutdown.recv() => {
                info!("reaper loop shutting down");
                return Ok(());
            }
            _ = tokio::time::sleep(state.reaper_interval) => {
                if let Err(err) = reap_stuck_jobs(&state).await {
                    error!(error = %err, "reaper iteration failed");
                }
            }
        }
    }
}

async fn run_outbox_loop(state: AppState, mut shutdown: broadcast::Receiver<()>) -> Result<()> {
    loop {
        tokio::select! {
            _ = shutdown.recv() => {
                info!("outbox pump shutting down");
                return Ok(());
            }
            _ = tokio::time::sleep(state.outbox_poll_interval) => {
                if let Err(err) = pump_generation_outbox(&state).await {
                    error!(error = %err, "outbox pump iteration failed");
                }
            }
        }
    }
}

async fn reap_stuck_jobs(state: &AppState) -> Result<()> {
    let secs = state.running_timeout.as_secs().max(1) as i64;
    let gen_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        UPDATE generations
        SET status = 'failed',
            error_message = 'timed out in running state',
            completed_at = now(),
            started_at = NULL
        WHERE status = 'running'
          AND started_at IS NOT NULL
          AND started_at < now() - ($1::bigint * interval '1 second')
        RETURNING id
        "#,
    )
    .bind(secs)
    .fetch_all(&state.db)
    .await?;

    for gid in gen_ids.iter() {
        sqlx::query(
            r#"
            INSERT INTO generation_status_events (generation_id, status, message)
            VALUES ($1, 'failed', 'Reaper: timed out in running state')
            "#,
        )
        .bind(gid)
        .execute(&state.db)
        .await?;
        warn!(generation_id = %gid, "reaper marked generation failed (running timeout)");
    }

    let pr_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"
        UPDATE provider_requests
        SET status = 'failed',
            error_message = 'timed out (orphaned provider request)',
            completed_at = now()
        WHERE status = 'running'
          AND started_at IS NOT NULL
          AND started_at < now() - ($1::bigint * interval '1 second')
        RETURNING id
        "#,
    )
    .bind(secs)
    .fetch_all(&state.db)
    .await?;

    for pid in pr_ids.iter() {
        warn!(provider_request_id = %pid, "reaper marked provider_request failed");
    }

    Ok(())
}

async fn pump_generation_outbox(state: &AppState) -> Result<()> {
    let rows: Vec<PendingOutboxRow> = sqlx::query_as(
        r#"
        SELECT generation_id, payload
        FROM generation_outbox
        WHERE enqueued_at IS NULL
        ORDER BY created_at ASC
        LIMIT 50
        "#,
    )
    .fetch_all(&state.db)
    .await?;

    for row in rows {
        let generation_id = row.generation_id;
        let data = serde_json::to_string(&*row.payload).context("serialize outbox payload")?;
        let mut conn = state
            .redis
            .get_multiplexed_async_connection()
            .await
            .context("redis connection for outbox pump")?;
        let _: i32 = conn
            .rpush(&state.queue_name, data)
            .await
            .context("outbox RPUSH failed")?;
        sqlx::query(r#"UPDATE generation_outbox SET enqueued_at = now() WHERE generation_id = $1"#)
            .bind(generation_id)
            .execute(&state.db)
            .await
            .context("outbox mark enqueued failed")?;
        info!(generation_id = %generation_id, "outbox: pushed job to redis");
    }

    Ok(())
}

async fn run_health_server(
    state: Arc<AppState>,
    mut shutdown: broadcast::Receiver<()>,
) -> Result<()> {
    let port = state.worker_port;
    let app = Router::new()
        .route("/health", get(worker_health))
        .with_state(state);
    let addr: SocketAddr = format!("0.0.0.0:{port}").parse()?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    info!(addr = %addr, "worker health server listening");
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = shutdown.recv().await;
            info!("worker health server graceful shutdown");
        })
        .await?;

    Ok(())
}

async fn worker_health(
    State(state): State<Arc<AppState>>,
) -> (StatusCode, Json<serde_json::Value>) {
    let db_check = check_db(&state.db).await;
    let redis_check = check_redis(&state.redis).await;
    let healthy = db_check == "ok" && redis_check == "ok";
    let status = if healthy { "ok" } else { "degraded" };
    let code = if healthy {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    (
        code,
        Json(json!({
            "status": status,
            "checks": { "db": db_check, "redis": redis_check },
        })),
    )
}

/// Run SELECT 1 against the pool with a 1-second timeout.
async fn check_db(db: &PgPool) -> String {
    match tokio::time::timeout(Duration::from_secs(1), sqlx::query("SELECT 1").execute(db)).await {
        Ok(Ok(_)) => "ok".to_string(),
        Ok(Err(e)) => format!("error: {e}"),
        Err(_) => "timeout".to_string(),
    }
}

/// PING redis with a 1-second timeout. Uses a fresh multiplexed connection
/// so a stuck connection in the main pool doesn't poison the health check.
async fn check_redis(client: &redis::Client) -> String {
    let fut = async {
        let mut conn = client.get_multiplexed_async_connection().await?;
        let pong: String = redis::cmd("PING").query_async(&mut conn).await?;
        Ok::<String, redis::RedisError>(pong)
    };
    match tokio::time::timeout(Duration::from_secs(1), fut).await {
        Ok(Ok(_)) => "ok".to_string(),
        Ok(Err(e)) => format!("error: {e}"),
        Err(_) => "timeout".to_string(),
    }
}

fn load_first_available_env_files(paths: &[&str]) {
    for path in paths {
        let _ = dotenvy::from_filename(path);
    }
}

async fn update_routing_event_telemetry(db: &PgPool, generation_id: Uuid, patch: serde_json::Value) {
    let result = sqlx::query(
        r#"
        UPDATE routing_events
        SET telemetry = telemetry || $1::jsonb,
            updated_at = now()
        WHERE generation_id = $2
        "#,
    )
    .bind(patch)
    .bind(generation_id)
    .execute(db)
    .await;

    if let Err(err) = result {
        warn!(
            generation_id = %generation_id,
            error = %err,
            "routing_events telemetry update failed; continuing"
        );
    }
}

/// Pure helpers extracted from inline logic to make worker behavior unit-testable.
///
/// `derive_provider` extracts the provider name from a model slug.
/// Slugs follow the convention `provider_model_variant` (e.g., `runway_gen3`),
/// so we split on `_` and take the first segment. Slugs without underscores
/// (e.g., `kling-1.5`) return the whole slug as the provider — pinned by tests.
fn derive_provider(slug: &str) -> &str {
    slug.split('_').next().unwrap_or("mock")
}

/// Returns true if the prompt should force a mock-provider failure.
///
/// **Substring match (case-insensitive)**: any prompt containing the letters
/// "fail" anywhere triggers a failure. This includes prompts like
/// "failsafe demonstration" — known footgun, kept for Phase 1 simplicity.
fn should_force_failure(prompt: &str) -> bool {
    prompt.to_lowercase().contains("fail")
}

#[derive(Debug, PartialEq, Eq)]
enum RetryDecision {
    Retry { next: i32 },
    Terminal { attempts: i32 },
}

/// Decides whether to retry a failed generation given the current retry count
/// and max-retries configuration. `next` is the new retry_count to persist on
/// retry; `attempts` is the total number of attempts made before giving up.
fn compute_retry_decision(retry_count: i32, max_retries: i32) -> RetryDecision {
    let next = retry_count + 1;
    if next <= max_retries {
        RetryDecision::Retry { next }
    } else {
        RetryDecision::Terminal { attempts: next }
    }
}

#[derive(Debug)]
enum MockWork {
    Success {
        provider_job_id: String,
        request_payload: serde_json::Value,
        response_payload: serde_json::Value,
    },
    Failure {
        provider_job_id: String,
        request_payload: serde_json::Value,
        error_message: String,
    },
}

async fn mock_provider_execution(payload: &JobPayload) -> MockWork {
    let request_payload = json!({
        "prompt": payload.prompt,
        "intent": payload.intent,
        "duration_seconds": payload.duration_seconds,
        "aspect_ratio": payload.aspect_ratio,
        "selected_model": payload.selected_model,
        "fallback_model": payload.fallback_model,
    });

    let provider_job_id = format!("mock-{}", Uuid::new_v4());

    tokio::time::sleep(Duration::from_millis(1200)).await;

    if should_force_failure(&payload.prompt) {
        return MockWork::Failure {
            provider_job_id,
            request_payload,
            error_message: "mock provider forced failure by prompt keyword".to_string(),
        };
    }

    let response_payload = json!({
        "provider_job_id": provider_job_id,
        "status": "accepted",
        "note": "mock provider execution complete"
    });

    MockWork::Success {
        provider_job_id,
        request_payload,
        response_payload,
    }
}

async fn process_next_job(state: &AppState) -> Result<()> {
    let mut conn = state
        .redis
        .get_multiplexed_async_connection()
        .await
        .context("failed to open redis connection")?;

    let maybe_item: Option<[String; 2]> = conn
        .brpop(&state.queue_name, 2.0)
        .await
        .context("failed BRPOP on queue")?;

    let Some([_queue, raw_payload]) = maybe_item else {
        return Ok(());
    };

    let payload: JobPayload = match serde_json::from_str(&raw_payload) {
        Ok(v) => v,
        Err(err) => {
            warn!(error = %err, payload = %raw_payload, "invalid job payload; dropping job");
            return Ok(());
        }
    };

    let generation_id = match Uuid::parse_str(&payload.generation_id) {
        Ok(v) => v,
        Err(err) => {
            warn!(error = %err, generation_id = %payload.generation_id, "invalid generation_id in job; dropping");
            return Ok(());
        }
    };

    info!(
        generation_id = %generation_id,
        selected_model = %payload.selected_model,
        traceparent = ?payload.traceparent,
        "dequeued job"
    );

    let generation = fetch_generation(state, generation_id).await?;
    let Some(generation) = generation else {
        warn!(generation_id = %generation_id, "generation missing; dropping job");
        return Ok(());
    };

    if generation.status == "succeeded" || generation.status == "failed" {
        info!(generation_id = %generation_id, status = %generation.status, "generation already terminal; skipping");
        return Ok(());
    }

    if generation.status == "queued" {
        let claimed = mark_generation_running(state, generation_id).await?;
        if !claimed {
            // Another worker grabbed this job between our fetch_generation and
            // the UPDATE; nothing more to do for this iteration.
            return Ok(());
        }
        let now_str = chrono::Utc::now().to_rfc3339();
        update_routing_event_telemetry(
            &state.db,
            generation_id,
            serde_json::json!({
                "worker_started_at": now_str,
                "provider_attempted_at": now_str,
                "retry_count": generation.retry_count,
            }),
        )
        .await;
    }

    let provider = derive_provider(&payload.selected_model).to_string();

    let started = Instant::now();
    let work = mock_provider_execution(&payload).await;
    let latency_ms = started.elapsed().as_millis() as i32;

    match work {
        MockWork::Success {
            provider_job_id,
            request_payload,
            response_payload,
        } => {
            persist_mock_success(
                state,
                generation_id,
                &provider,
                &provider_job_id,
                &request_payload,
                &response_payload,
                generation.estimated_cost_cents.unwrap_or(0),
                latency_ms,
            )
            .await?;
            info!(
                generation_id = %generation_id,
                provider_job_id = %provider_job_id,
                provider = %provider,
                latency_ms,
                "generation succeeded (mock provider)"
            );
        }
        MockWork::Failure {
            provider_job_id,
            request_payload,
            error_message,
        } => {
            warn!(
                generation_id = %generation_id,
                error = %error_message,
                "provider execution failed"
            );
            persist_mock_failure(
                state,
                generation_id,
                &provider,
                &provider_job_id,
                &request_payload,
                &error_message,
                &payload,
                &generation,
            )
            .await?;
        }
    }

    Ok(())
}

async fn fetch_generation(
    state: &AppState,
    generation_id: Uuid,
) -> Result<Option<GenerationState>> {
    let row = sqlx::query_as::<_, (String, i32, Option<i32>)>(
        r#"
        SELECT status, retry_count, estimated_cost_cents
        FROM generations
        WHERE id = $1
        "#,
    )
    .bind(generation_id)
    .fetch_optional(&state.db)
    .await?;

    Ok(row.map(
        |(status, retry_count, estimated_cost_cents)| GenerationState {
            status,
            retry_count,
            estimated_cost_cents,
        },
    ))
}

/// Returns true when the UPDATE actually flipped queued -> running
/// (i.e., this worker won the race). When false, another worker has
/// already claimed the job and the caller should bail out of further
/// processing for this iteration.
async fn mark_generation_running(state: &AppState, generation_id: Uuid) -> Result<bool> {
    let mut tx = state.db.begin().await?;

    let result = sqlx::query(
        r#"
        UPDATE generations
        SET status = 'running', error_message = NULL, started_at = now()
        WHERE id = $1 AND status = 'queued'
        "#,
    )
    .bind(generation_id)
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() == 0 {
        tx.rollback().await?;
        warn!(
            generation_id = %generation_id,
            "skipped queued -> running transition (another worker won the race or status changed)"
        );
        return Ok(false);
    }

    sqlx::query(
        r#"
        INSERT INTO generation_status_events (generation_id, status, message)
        VALUES ($1, 'running', $2)
        "#,
    )
    .bind(generation_id)
    .bind(MSG_RUNNING_STARTED)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    info!(generation_id = %generation_id, "generation moved to running");
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
async fn persist_mock_success(
    state: &AppState,
    generation_id: Uuid,
    provider: &str,
    provider_job_id: &str,
    request_payload: &serde_json::Value,
    response_payload: &serde_json::Value,
    actual_cost_cents: i32,
    latency_ms: i32,
) -> Result<()> {
    let output_url = format!("{}/{}.mp4", state.mock_output_base_url, generation_id);
    let mut tx = state.db.begin().await?;

    sqlx::query(
        r#"
        INSERT INTO provider_requests (
            generation_id,
            provider,
            provider_job_id,
            request_payload,
            response_payload,
            status,
            error_message,
            started_at,
            completed_at
        )
        VALUES ($1, $2, $3, $4, $5, 'completed', NULL, now(), now())
        "#,
    )
    .bind(generation_id)
    .bind(provider)
    .bind(provider_job_id)
    .bind(request_payload)
    .bind(response_payload)
    .execute(&mut *tx)
    .await?;

    let result = sqlx::query(
        r#"
        UPDATE generations
        SET status = 'succeeded',
            output_url = $2,
            actual_cost_cents = $3,
            latency_ms = $4,
            completed_at = now(),
            error_message = NULL
        WHERE id = $1 AND status = 'running'
        "#,
    )
    .bind(generation_id)
    .bind(&output_url)
    .bind(actual_cost_cents)
    .bind(latency_ms)
    .execute(&mut *tx)
    .await?;

    if result.rows_affected() == 0 {
        tx.rollback().await?;
        warn!(
            generation_id = %generation_id,
            "skipped running -> succeeded transition (status changed concurrently)"
        );
        return Ok(());
    }

    sqlx::query(
        r#"
        INSERT INTO generation_status_events (generation_id, status, message)
        VALUES ($1, 'succeeded', $2)
        "#,
    )
    .bind(generation_id)
    .bind(MSG_PROVIDER_OUTPUT)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;

    let now_str = chrono::Utc::now().to_rfc3339();
    update_routing_event_telemetry(
        &state.db,
        generation_id,
        serde_json::json!({
            "completed_at": now_str,
            "final_status": "succeeded",
            "provider_error": false,
            "latency_ms": latency_ms,
            "result_reference": output_url,
        }),
    )
    .await;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn persist_mock_failure(
    state: &AppState,
    generation_id: Uuid,
    provider: &str,
    provider_job_id: &str,
    request_payload: &serde_json::Value,
    error_message: &str,
    job_payload: &JobPayload,
    generation: &GenerationState,
) -> Result<()> {
    let decision = compute_retry_decision(generation.retry_count, state.max_retries);
    let (next_retry, should_retry) = match decision {
        RetryDecision::Retry { next } => (next, true),
        RetryDecision::Terminal { attempts } => (attempts, false),
    };

    let mut tx = state.db.begin().await?;

    sqlx::query(
        r#"
        INSERT INTO provider_requests (
            generation_id,
            provider,
            provider_job_id,
            request_payload,
            response_payload,
            status,
            error_message,
            started_at,
            completed_at
        )
        VALUES ($1, $2, $3, $4, NULL, 'failed', $5, now(), now())
        "#,
    )
    .bind(generation_id)
    .bind(provider)
    .bind(provider_job_id)
    .bind(request_payload)
    .bind(error_message)
    .execute(&mut *tx)
    .await?;

    let applied = if should_retry {
        let result = sqlx::query(
            r#"
            UPDATE generations
            SET status = 'queued',
                retry_count = $2,
                error_message = $3,
                started_at = NULL
            WHERE id = $1 AND status = 'running'
            "#,
        )
        .bind(generation_id)
        .bind(next_retry)
        .bind(error_message)
        .execute(&mut *tx)
        .await?;

        if result.rows_affected() == 0 {
            false
        } else {
            sqlx::query(
                r#"
                INSERT INTO generation_status_events (generation_id, status, message)
                VALUES ($1, 'queued', $2)
                "#,
            )
            .bind(generation_id)
            .bind(format!(
                "Retry {} queued after failure: {}",
                next_retry, error_message
            ))
            .execute(&mut *tx)
            .await?;
            true
        }
    } else {
        let result = sqlx::query(
            r#"
            UPDATE generations
            SET status = 'failed',
                retry_count = $2,
                error_message = $3,
                completed_at = now()
            WHERE id = $1 AND status IN ('queued', 'running')
            "#,
        )
        .bind(generation_id)
        .bind(next_retry)
        .bind(error_message)
        .execute(&mut *tx)
        .await?;

        if result.rows_affected() == 0 {
            false
        } else {
            sqlx::query(
                r#"
                INSERT INTO generation_status_events (generation_id, status, message)
                VALUES ($1, 'failed', $2)
                "#,
            )
            .bind(generation_id)
            .bind(format!(
                "Retries exhausted after {} attempts: {}",
                next_retry, error_message
            ))
            .execute(&mut *tx)
            .await?;
            true
        }
    };

    if !applied {
        tx.rollback().await?;
        warn!(
            generation_id = %generation_id,
            "skipped failure transition after mock failure (status changed concurrently)"
        );
        return Ok(());
    }

    tx.commit().await?;

    {
        let now_str = chrono::Utc::now().to_rfc3339();
        let patch = if should_retry {
            serde_json::json!({
                "final_status": "retrying",
                "provider_error": true,
                "retry_count": next_retry,
            })
        } else {
            serde_json::json!({
                "final_status": "failed",
                "provider_error": true,
                "retry_count": next_retry,
                "completed_at": now_str,
            })
        };
        update_routing_event_telemetry(&state.db, generation_id, patch).await;
    }

    if should_retry {
        requeue_job(state, job_payload).await?;
        info!(
            generation_id = %generation_id,
            retry_count = next_retry,
            "requeued generation after failure"
        );
    } else {
        warn!(
            generation_id = %generation_id,
            retry_count = next_retry,
            "generation marked failed after retries exhausted"
        );
    }

    Ok(())
}

async fn requeue_job(state: &AppState, payload: &JobPayload) -> Result<()> {
    let mut conn = state
        .redis
        .get_multiplexed_async_connection()
        .await
        .context("failed to open redis connection for requeue")?;

    let data = serde_json::to_string(payload)?;
    let _: i32 = conn
        .rpush(&state.queue_name, data)
        .await
        .context("failed to requeue job")?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- derive_provider -----------------------------------------------------

    #[test]
    fn derive_provider_extracts_first_segment() {
        assert_eq!(derive_provider("fal_kling_video"), "fal");
        assert_eq!(derive_provider("runway_gen3"), "runway");
    }

    #[test]
    fn derive_provider_returns_whole_slug_when_no_underscore() {
        assert_eq!(derive_provider("kling-1.5"), "kling-1.5");
    }

    #[test]
    fn derive_provider_returns_empty_for_empty_slug() {
        // split('_').next() on "" returns Some("") — the unwrap_or("mock")
        // fallback only fires on None. Pin this current behavior so a future
        // refactor doesn't silently change it.
        assert_eq!(derive_provider(""), "");
    }

    // ---- should_force_failure ------------------------------------------------

    #[test]
    fn should_force_failure_matches_lowercase_fail() {
        assert!(should_force_failure("please fail this"));
    }

    #[test]
    fn should_force_failure_is_case_insensitive() {
        assert!(should_force_failure("FAIL"));
        assert!(should_force_failure("Fail"));
    }

    #[test]
    fn should_force_failure_substring_match_is_a_known_footgun() {
        // Pinned: "failsafe" still triggers a forced failure because the
        // implementation is a substring match. Documented in AGENTS.md.
        assert!(should_force_failure("failsafe demonstration"));
    }

    #[test]
    fn should_force_failure_false_when_no_substring() {
        assert!(!should_force_failure("safe and stable"));
        assert!(!should_force_failure(""));
    }

    // ---- compute_retry_decision ---------------------------------------------

    #[test]
    fn compute_retry_decision_under_budget_returns_retry() {
        assert_eq!(
            compute_retry_decision(0, 2),
            RetryDecision::Retry { next: 1 }
        );
        assert_eq!(
            compute_retry_decision(1, 2),
            RetryDecision::Retry { next: 2 }
        );
    }

    #[test]
    fn compute_retry_decision_at_boundary_returns_terminal() {
        assert_eq!(
            compute_retry_decision(2, 2),
            RetryDecision::Terminal { attempts: 3 }
        );
    }

    #[test]
    fn compute_retry_decision_with_zero_max_retries_is_immediately_terminal() {
        assert_eq!(
            compute_retry_decision(0, 0),
            RetryDecision::Terminal { attempts: 1 }
        );
    }
}
