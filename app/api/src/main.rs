//! Sol-Sandbox API Server
//!
//! HTTP API for submitting build jobs and polling status.

use anyhow::Result;
use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, StatusCode},
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};
use redis::aio::ConnectionManager;
use serde_json::json;
use sol_sandbox_core::{
    config::Config,
    models::{BuildRequest, BuildStatusResponse, EnqueueResponse, JobState},
    queue::{self, ensure_consumer_group},
};
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
use tower_http::trace::TraceLayer;
use tracing::{error, info};
use uuid::Uuid;

/// Shared application state
#[derive(Clone)]
struct AppState {
    redis: ConnectionManager,
    config: Arc<Config>,
}

#[tokio::main]
async fn main() -> Result<()> {
    // Load .env file if present
    dotenvy::dotenv().ok();

    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("sol_sandbox_api=debug".parse().unwrap()),
        )
        .init();

    // Load configuration
    let config = Arc::new(Config::from_env()?);
    info!("Starting sol-sandbox API on port {}", config.port);

    // Connect to Redis
    let client = redis::Client::open(config.redis_url.as_str())?;
    let redis = ConnectionManager::new(client).await?;
    info!("Connected to Redis at {}", config.redis_url);

    // Ensure consumer group exists
    ensure_consumer_group(&redis).await?;

    let state = AppState {
        redis,
        config: config.clone(),
    };

    // Build router
    let app = Router::new()
        .route("/build", post(enqueue_build))
        .route("/build/:uuid", get(get_build_status))
        .route("/build/:uuid/program", get(get_build_program))
        .route("/health", get(health_check))
        .layer(TraceLayer::new_for_http())
        .layer(CorsLayer::new().allow_origin(Any).allow_methods(Any))
        .with_state(state);

    // Start server
    let listener = tokio::net::TcpListener::bind(format!("0.0.0.0:{}", config.port)).await?;
    info!("Listening on http://0.0.0.0:{}", config.port);
    axum::serve(listener, app).await?;

    Ok(())
}

/// POST /build - Enqueue a new build job
async fn enqueue_build(
    State(state): State<AppState>,
    Json(req): Json<BuildRequest>,
) -> impl IntoResponse {
    // Validate request
    if let Err(e) = sol_sandbox_core::validation::validate_build_request(&req) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": e.to_string() })),
        );
    }

    // Determine job UUID (use provided or generate new)
    let job_id = req.uuid.unwrap_or_else(Uuid::new_v4);

    // Check idempotency - if job already exists, return existing UUID
    let mut conn = state.redis.clone();
    match queue::job_exists(&mut conn, job_id).await {
        Ok(true) => {
            info!("Job {} already exists (idempotent)", job_id);
            return (
                StatusCode::OK,
                Json(json!(EnqueueResponse { uuid: job_id })),
            );
        }
        Ok(false) => {}
        Err(e) => {
            error!("Redis error checking job existence: {}", e);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Internal error" })),
            );
        }
    }

    // Enqueue the job
    match queue::enqueue_build_job(&mut conn, job_id, &req, state.config.job_ttl_secs).await {
        Ok(_) => {
            info!("Enqueued build job {}", job_id);
            (
                StatusCode::ACCEPTED,
                Json(json!(EnqueueResponse { uuid: job_id })),
            )
        }
        Err(e) => {
            error!("Failed to enqueue job: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Failed to enqueue job" })),
            )
        }
    }
}

/// GET /build/:uuid - Get build job status
async fn get_build_status(
    State(state): State<AppState>,
    Path(uuid): Path<Uuid>,
) -> impl IntoResponse {
    let mut conn = state.redis.clone();

    match queue::get_job_status(&mut conn, uuid).await {
        Ok(Some(status)) => {
            // Fetch logs
            let logs = queue::get_job_logs(&mut conn, uuid, 2000)
                .await
                .unwrap_or_default();

            let response = BuildStatusResponse {
                uuid,
                state: status.state,
                progress: status.progress,
                logs,
                result: if status.state == JobState::Completed {
                    status
                        .result_json
                        .and_then(|s| serde_json::from_str(&s).ok())
                } else {
                    None
                },
                error: status.error,
                created_at: status.created_at,
                started_at: status.started_at,
                finished_at: status.finished_at,
            };
            (StatusCode::OK, Json(json!(response)))
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "error": "Job not found" })),
        ),
        Err(e) => {
            error!("Failed to get job status: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Internal error" })),
            )
        }
    }
}

/// GET /build/:uuid/program - Download compiled program binary (.so file)
async fn get_build_program(
    State(state): State<AppState>,
    Path(uuid): Path<Uuid>,
) -> impl IntoResponse {
    let mut conn = state.redis.clone();

    // First check if job exists and is completed
    match queue::get_job_status(&mut conn, uuid).await {
        Ok(Some(status)) => {
            if status.state != JobState::Completed {
                return (
                    StatusCode::BAD_REQUEST,
                    [(header::CONTENT_TYPE, "application/json")],
                    Body::from(format!(
                        r#"{{"error": "Build not completed", "state": "{}"}}"#,
                        status.state
                    )),
                );
            }
        }
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "application/json")],
                Body::from(r#"{"error": "Job not found"}"#),
            );
        }
        Err(e) => {
            error!("Failed to get job status: {}", e);
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "application/json")],
                Body::from(r#"{"error": "Internal error"}"#),
            );
        }
    }

    // Try to get the artifact - we look for any .so file
    // First, get the job result to find the artifact name
    let artifact_name = match queue::get_job_status(&mut conn, uuid).await {
        Ok(Some(status)) => {
            if let Some(result_json) = status.result_json {
                if let Ok(result) = serde_json::from_str::<serde_json::Value>(&result_json) {
                    result["artifacts"].as_array().and_then(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .find(|s| s.ends_with(".so"))
                            .map(|s| {
                                // Extract just the filename from path like "target/deploy/hello.so"
                                s.rsplit('/').next().unwrap_or(s).to_string()
                            })
                    })
                } else {
                    None
                }
            } else {
                None
            }
        }
        _ => None,
    };

    let artifact_name = match artifact_name {
        Some(name) => name,
        None => {
            return (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "application/json")],
                Body::from(r#"{"error": "No program artifact found"}"#),
            );
        }
    };

    // Get the artifact binary
    match queue::get_artifact(&mut conn, uuid, &artifact_name).await {
        Ok(Some(data)) => {
            info!(
                "Serving program binary for job {}: {} ({} bytes)",
                uuid,
                artifact_name,
                data.len()
            );
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "application/octet-stream")],
                Body::from(data),
            )
        }
        Ok(None) => (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "application/json")],
            Body::from(r#"{"error": "Program binary not found (may have expired)"}"#),
        ),
        Err(e) => {
            error!("Failed to get artifact: {}", e);
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                [(header::CONTENT_TYPE, "application/json")],
                Body::from(r#"{"error": "Internal error"}"#),
            )
        }
    }
}

/// GET /health - Health check endpoint
async fn health_check() -> impl IntoResponse {
    Json(json!({ "status": "ok" }))
}
