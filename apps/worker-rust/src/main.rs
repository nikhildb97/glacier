use anyhow::{Context, Result};
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{postgres::PgPoolOptions, PgPool};
use std::{env, time::Duration};
use tracing::{error, info, warn};
use uuid::Uuid;

#[derive(Clone)]
struct AppState {
    db: PgPool,
    redis: redis::Client,
    queue_name: String,
    poll_interval: Duration,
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
}

#[derive(Debug)]
struct GenerationState {
    status: String,
}

#[tokio::main]
async fn main() -> Result<()> {
    let _ = dotenvy::dotenv();
    let _ = dotenvy::from_filename(".env.example");

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "worker_rust=info,sqlx=warn".into()),
        )
        .init();

    let database_url = env::var("DATABASE_URL").context("DATABASE_URL is required")?;
    let redis_addr = env::var("REDIS_ADDR").unwrap_or_else(|_| "localhost:6379".to_string());
    let redis_password = env::var("REDIS_PASSWORD").unwrap_or_default();
    let queue_name = env::var("GENERATION_QUEUE_NAME").unwrap_or_else(|_| "generation_jobs".to_string());
    let poll_interval_ms = env::var("WORKER_POLL_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(500);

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

    let state = AppState {
        db,
        redis,
        queue_name,
        poll_interval: Duration::from_millis(poll_interval_ms),
    };

    info!(queue = %state.queue_name, "worker-rust started");
    run_worker_loop(state).await
}

async fn run_worker_loop(state: AppState) -> Result<()> {
    loop {
        if let Err(err) = process_next_job(&state).await {
            error!(error = %err, "worker iteration failed");
            tokio::time::sleep(state.poll_interval).await;
        }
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

    info!(generation_id = %generation_id, selected_model = %payload.selected_model, "dequeued job");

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
        mark_generation_running(state, generation_id).await?;
    }

    let provider = payload
        .selected_model
        .split('_')
        .next()
        .unwrap_or("mock")
        .to_string();

    run_mock_provider(state, generation_id, &provider, &payload).await?;

    Ok(())
}

async fn fetch_generation(state: &AppState, generation_id: Uuid) -> Result<Option<GenerationState>> {
    let row = sqlx::query_as::<_, (String, Option<Uuid>)>(
        r#"
        SELECT status, selected_model_id
        FROM generations
        WHERE id = $1
        "#,
    )
    .bind(generation_id)
    .fetch_optional(&state.db)
    .await?;

    Ok(row.map(|(status, _selected_model_id)| GenerationState { status }))
}

async fn mark_generation_running(state: &AppState, generation_id: Uuid) -> Result<()> {
    let mut tx = state.db.begin().await?;

    sqlx::query(
        r#"
        UPDATE generations
        SET status = 'running', error_message = NULL
        WHERE id = $1
        "#,
    )
    .bind(generation_id)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
        INSERT INTO generation_status_events (generation_id, status, message)
        VALUES ($1, 'running', 'Worker started provider execution')
        "#,
    )
    .bind(generation_id)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    info!(generation_id = %generation_id, "generation moved to running");
    Ok(())
}

async fn run_mock_provider(
    state: &AppState,
    generation_id: Uuid,
    provider: &str,
    payload: &JobPayload,
) -> Result<()> {
    let request_payload = json!({
        "prompt": payload.prompt,
        "intent": payload.intent,
        "duration_seconds": payload.duration_seconds,
        "aspect_ratio": payload.aspect_ratio,
        "selected_model": payload.selected_model,
        "fallback_model": payload.fallback_model,
    });

    let provider_job_id = format!("mock-{}", Uuid::new_v4());

    let provider_request_id: Uuid = sqlx::query_scalar(
        r#"
        INSERT INTO provider_requests (
            generation_id,
            provider,
            provider_job_id,
            request_payload,
            status,
            started_at
        )
        VALUES ($1, $2, $3, $4, 'running', now())
        RETURNING id
        "#,
    )
    .bind(generation_id)
    .bind(provider)
    .bind(&provider_job_id)
    .bind(request_payload)
    .fetch_one(&state.db)
    .await?;

    tokio::time::sleep(Duration::from_millis(1200)).await;

    let response_payload = json!({
        "provider_job_id": provider_job_id,
        "status": "accepted",
        "note": "mock provider execution complete"
    });

    sqlx::query(
        r#"
        UPDATE provider_requests
        SET status = 'completed',
            response_payload = $2,
            completed_at = now()
        WHERE id = $1
        "#,
    )
    .bind(provider_request_id)
    .bind(response_payload)
    .execute(&state.db)
    .await?;

    info!(
        generation_id = %generation_id,
        provider = %provider,
        provider_request_id = %provider_request_id,
        "mock provider execution recorded"
    );

    Ok(())
}
