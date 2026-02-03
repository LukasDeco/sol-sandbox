//! Sol-Sandbox Worker
//!
//! Consumes build jobs from Redis Streams, executes Docker builds,
//! streams logs, and stores results.

use anyhow::Result;
use redis::aio::ConnectionManager;
use sol_sandbox_core::{
    config::Config,
    docker_runner::DockerRunner,
    models::{BuildFlags, BuildResult, JobState},
    queue::{self, ensure_consumer_group, JobPayload},
    storage::{self, WorkspaceManager},
};
use std::sync::Arc;
use tracing::{error, info, warn};

/// Worker instance name (for Redis consumer identification)
fn worker_name() -> String {
    format!(
        "worker-{}-{}",
        hostname::get()
            .map(|h| h.to_string_lossy().to_string())
            .unwrap_or_else(|_| "unknown".to_string()),
        std::process::id()
    )
}

#[tokio::main]
async fn main() -> Result<()> {
    // Load .env file if present
    dotenvy::dotenv().ok();

    // Initialize tracing
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::from_default_env()
                .add_directive("sol_sandbox_workers=debug".parse().unwrap()),
        )
        .init();

    // Load configuration
    let config = Arc::new(Config::from_env()?);
    info!("Starting sol-sandbox worker");

    // Connect to Redis
    let client = redis::Client::open(config.redis_url.as_str())?;
    let redis = ConnectionManager::new(client).await?;
    info!("Connected to Redis at {}", config.redis_url);

    // Ensure consumer group exists
    ensure_consumer_group(&redis).await?;

    let worker_id = worker_name();
    info!("Worker ID: {}", worker_id);

    // Main worker loop
    loop {
        match process_next_job(&redis, &config, &worker_id).await {
            Ok(true) => {
                // Job processed, continue immediately
            }
            Ok(false) => {
                // No job available, will block in next iteration
            }
            Err(e) => {
                error!("Error processing job: {}", e);
                // Brief backoff on error
                tokio::time::sleep(tokio::time::Duration::from_secs(1)).await;
            }
        }
    }
}

/// Process the next available job from the queue
async fn process_next_job(
    redis: &ConnectionManager,
    config: &Arc<Config>,
    worker_id: &str,
) -> Result<bool> {
    let mut conn = redis.clone();

    // Try to claim a job (blocks for up to 5 seconds)
    let job = match queue::claim_job(&mut conn, worker_id, 5000).await? {
        Some(job) => job,
        None => return Ok(false),
    };

    let job_id = job.uuid;
    info!("Claimed job {}", job_id);

    // Process the job
    let result = process_job(&mut conn, config.clone(), &job).await;

    // Ack the message regardless of success/failure (MVP behavior)
    // TODO: Implement retry/DLQ logic for production
    if let Err(e) = queue::ack_job(&mut conn, &job.stream_id).await {
        error!("Failed to ack job {}: {}", job_id, e);
    }

    match result {
        Ok(_) => {
            info!("Job {} completed successfully", job_id);
        }
        Err(e) => {
            error!("Job {} failed: {}", job_id, e);
        }
    }

    Ok(true)
}

/// Process a single build job
async fn process_job(
    conn: &mut ConnectionManager,
    config: Arc<Config>,
    job: &JobPayload,
) -> Result<()> {
    let job_id = job.uuid;

    // Update state to active
    queue::update_job_state(conn, job_id, JobState::Active, 1).await?;
    queue::set_job_started(conn, job_id).await?;

    // Create workspace
    let workspace = WorkspaceManager::new(job_id);
    queue::append_log(conn, job_id, "[worker] Creating workspace...").await?;
    queue::update_job_state(conn, job_id, JobState::Active, 10).await?;

    // Parse files from job payload
    let files: Vec<(String, String)> = serde_json::from_str(&job.files_json)?;
    let flags: BuildFlags = serde_json::from_str(&job.flags_json)?;

    // Write files to workspace
    workspace.create_workspace()?;
    for (path, content) in &files {
        workspace.write_file(path, content)?;
    }
    queue::append_log(
        conn,
        job_id,
        &format!("[worker] Wrote {} files to workspace", files.len()),
    )
    .await?;

    // Optionally scaffold Anchor workspace
    if config.scaffold_anchor_workspace {
        if let Err(e) = workspace.scaffold_anchor_workspace(&flags) {
            warn!("Anchor scaffolding skipped: {}", e);
            queue::append_log(
                conn,
                job_id,
                &format!("[worker] Anchor scaffolding skipped: {}", e),
            )
            .await?;
        } else {
            queue::append_log(conn, job_id, "[worker] Anchor workspace scaffolded").await?;
        }
    }

    queue::update_job_state(conn, job_id, JobState::Active, 30).await?;
    queue::append_log(conn, job_id, "[worker] Starting Docker build...").await?;

    // Run Docker build
    let docker = DockerRunner::new(config.clone());
    let docker_result = docker
        .run_build(&workspace.workspace_path(), job_id, conn.clone())
        .await;

    queue::update_job_state(conn, job_id, JobState::Active, 80).await?;

    match docker_result {
        Ok(output) => {
            queue::append_log(conn, job_id, "[worker] Build completed, extracting IDL...").await?;
            queue::update_job_state(conn, job_id, JobState::Active, 90).await?;

            // Try to extract IDL
            let idl = storage::find_and_parse_idl(&workspace.workspace_path());
            let artifacts = storage::list_artifacts(&workspace.workspace_path());

            // Store program binary (.so file) in Redis before cleanup
            if let Some((filename, bytes)) =
                storage::read_program_binary(&workspace.workspace_path())
            {
                queue::append_log(
                    conn,
                    job_id,
                    &format!(
                        "[worker] Storing program binary: {} ({} bytes)",
                        filename,
                        bytes.len()
                    ),
                )
                .await?;
                if let Err(e) =
                    queue::store_artifact(conn, job_id, &filename, &bytes, config.job_ttl_secs)
                        .await
                {
                    warn!("Failed to store artifact: {}", e);
                    queue::append_log(
                        conn,
                        job_id,
                        &format!("[worker] Warning: Failed to store program binary: {}", e),
                    )
                    .await?;
                }
            }

            let result = BuildResult {
                stderr: output.stderr,
                idl,
                artifacts,
            };

            let result_json = serde_json::to_string(&result)?;
            queue::set_job_result(conn, job_id, &result_json).await?;
            queue::update_job_state(conn, job_id, JobState::Completed, 100).await?;
            queue::set_job_finished(conn, job_id).await?;

            queue::append_log(conn, job_id, "[worker] Job completed successfully").await?;
        }
        Err(e) => {
            let error_msg = e.to_string();
            queue::append_log(
                conn,
                job_id,
                &format!("[worker] Build failed: {}", error_msg),
            )
            .await?;
            queue::set_job_error(conn, job_id, &error_msg).await?;
            queue::update_job_state(conn, job_id, JobState::Failed, 100).await?;
            queue::set_job_finished(conn, job_id).await?;
        }
    }

    // Cleanup workspace
    if let Err(e) = workspace.cleanup() {
        warn!("Failed to cleanup workspace: {}", e);
    }

    Ok(())
}
