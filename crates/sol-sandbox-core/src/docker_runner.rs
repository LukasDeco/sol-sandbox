//! Docker build execution

use crate::{
    config::Config,
    error::{Error, Result},
    queue,
};
use redis::aio::ConnectionManager;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;
use tracing::{debug, error, info, warn};
use uuid::Uuid;

/// Output from a Docker build execution
#[derive(Debug)]
pub struct DockerOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Docker build runner
pub struct DockerRunner {
    config: Arc<Config>,
}

impl DockerRunner {
    pub fn new(config: Arc<Config>) -> Self {
        DockerRunner { config }
    }

    /// Run the anchor build inside Docker
    pub async fn run_build(
        &self,
        workspace_path: &Path,
        job_id: Uuid,
        redis_conn: ConnectionManager,
    ) -> Result<DockerOutput> {
        let workspace_str = workspace_path
            .to_str()
            .ok_or_else(|| Error::Docker("Invalid workspace path".to_string()))?;

        // Build docker command
        // docker run --rm --network=none --cpus=2 --memory=4g --pids-limit=256
        //   -v <ws>:/work -w /work <BUILDER_IMAGE> bash -lc "anchor build -- --release"
        // TODO: For production, consider --network=none with pre-cached dependencies
        // For MVP, we need network access to download crates
        let docker_args = vec![
            "run".to_string(),
            "--rm".to_string(),
            // "--network=none".to_string(),  // Disabled: cargo needs network for dependencies
            "--cpus=2".to_string(),
            "--memory=4g".to_string(),
            "--pids-limit=256".to_string(),
            "-v".to_string(),
            format!("{}:/work", workspace_str),
            "-w".to_string(),
            "/work".to_string(),
            self.config.builder_image.clone(),
            "bash".to_string(),
            "-c".to_string(),
            "export PATH=\"/usr/local/cargo/bin:/root/.local/share/solana/install/active_release/bin:$PATH\" && anchor build 2>&1 && echo '=== Build artifacts ===' && ls -la target/deploy/ 2>/dev/null && ls -la target/idl/ 2>/dev/null || true".to_string(),
        ];

        // Log the full command for debugging
        info!(
            "Starting Docker build for job {} with image {}",
            job_id, self.config.builder_image
        );
        debug!("Docker command: docker {}", docker_args.join(" "));

        let build_start = Instant::now();

        let mut cmd = Command::new("docker");
        cmd.args(&docker_args);
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        // Quick sanity check: verify image exists before running
        if !check_image_exists(&self.config.builder_image).await? {
            error!(
                "Docker image '{}' not found locally",
                self.config.builder_image
            );
            return Err(Error::Docker(format!(
                "Docker image '{}' not found. Build it with: docker build -f Dockerfile.builder -t {} .",
                self.config.builder_image, self.config.builder_image
            )));
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| Error::Docker(format!("Failed to spawn Docker process: {}", e)))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        // Stream stdout
        let job_id_clone = job_id;
        let mut redis_clone = redis_conn.clone();
        let stdout_handle = tokio::spawn(async move {
            let mut lines = Vec::new();
            if let Some(stdout) = stdout {
                let reader = BufReader::new(stdout);
                let mut line_reader = reader.lines();
                while let Ok(Some(line)) = line_reader.next_line().await {
                    // Append to Redis logs
                    if let Err(e) = queue::append_log(&mut redis_clone, job_id_clone, &line).await {
                        warn!("Failed to append log: {}", e);
                    }
                    lines.push(line);
                }
            }
            lines
        });

        // Stream stderr
        let job_id_clone2 = job_id;
        let mut redis_clone2 = redis_conn.clone();
        let stderr_handle = tokio::spawn(async move {
            let mut lines = Vec::new();
            if let Some(stderr) = stderr {
                let reader = BufReader::new(stderr);
                let mut line_reader = reader.lines();
                while let Ok(Some(line)) = line_reader.next_line().await {
                    // Append to Redis logs with [stderr] prefix
                    let log_line = format!("[stderr] {}", line);
                    if let Err(e) =
                        queue::append_log(&mut redis_clone2, job_id_clone2, &log_line).await
                    {
                        warn!("Failed to append stderr log: {}", e);
                    }
                    lines.push(line);
                }
            }
            lines
        });

        // Wait for completion with timeout
        let timeout_duration = Duration::from_secs(self.config.build_timeout_secs);

        let result = timeout(timeout_duration, child.wait()).await;

        match result {
            Ok(Ok(status)) => {
                // Collect output
                let stdout_lines = stdout_handle.await.unwrap_or_default();
                let stderr_lines = stderr_handle.await.unwrap_or_default();

                let exit_code = status.code().unwrap_or(-1);

                let build_duration = build_start.elapsed();

                // Log based on exit code
                if exit_code == 0 {
                    info!(
                        "Docker build completed successfully for job {} in {:.2}s",
                        job_id,
                        build_duration.as_secs_f64()
                    );
                } else {
                    error!(
                        "Docker build failed for job {} with exit code {} after {:.2}s",
                        job_id,
                        exit_code,
                        build_duration.as_secs_f64()
                    );

                    // Log common exit codes with explanations
                    match exit_code {
                        1 => error!("Exit 1: General error or build failure"),
                        125 => error!("Exit 125: Docker daemon error (image not found, permission denied, etc.)"),
                        126 => error!("Exit 126: Command cannot be invoked (permission issue)"),
                        127 => error!("Exit 127: Command not found in container (something is not in PATH?)"),
                        137 => error!("Exit 137: Container killed (OOM or manual kill)"),
                        _ => {}
                    }

                    // Log captured output for debugging
                    if !stdout_lines.is_empty() {
                        let last_lines: Vec<_> = stdout_lines.iter().rev().take(20).rev().collect();
                        error!(
                            "Last stdout lines:\n{}",
                            last_lines
                                .into_iter()
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("\n")
                        );
                    }
                    if !stderr_lines.is_empty() {
                        error!("Stderr output:\n{}", stderr_lines.join("\n"));
                    }

                    // Build detailed error message
                    let error_detail = if !stderr_lines.is_empty() {
                        format!(
                            "Build failed with exit code {}. Stderr: {}",
                            exit_code,
                            stderr_lines.join("\n")
                        )
                    } else if !stdout_lines.is_empty() {
                        let last_10: Vec<_> =
                            stdout_lines.iter().rev().take(10).rev().cloned().collect();
                        format!(
                            "Build failed with exit code {}. Last output: {}",
                            exit_code,
                            last_10.join("\n")
                        )
                    } else {
                        format!(
                            "Build failed with exit code {} (no output captured)",
                            exit_code
                        )
                    };

                    return Err(Error::Docker(error_detail));
                }

                Ok(DockerOutput {
                    exit_code,
                    stdout: stdout_lines.join("\n"),
                    stderr: stderr_lines.join("\n"),
                })
            }
            Ok(Err(e)) => {
                let build_duration = build_start.elapsed();
                error!(
                    "Docker process error for job {} after {:.2}s: {}",
                    job_id,
                    build_duration.as_secs_f64(),
                    e
                );
                Err(Error::Docker(format!("Docker process error: {}", e)))
            }
            Err(_) => {
                // Timeout - kill the process
                error!(
                    "Build timeout after {} seconds",
                    self.config.build_timeout_secs
                );

                // Try to kill the container
                if let Err(e) = child.kill().await {
                    warn!("Failed to kill Docker process: {}", e);
                }

                // Also try to stop any running container (best effort)
                let _ = Command::new("docker")
                    .args(["stop", "-t", "1"])
                    .arg(format!("sol-sandbox-{}", job_id))
                    .output()
                    .await;

                Err(Error::Timeout(self.config.build_timeout_secs))
            }
        }
    }
}

/// Check if Docker is available
pub async fn check_docker_available() -> Result<()> {
    let output = Command::new("docker")
        .args(["version", "--format", "{{.Server.Version}}"])
        .output()
        .await
        .map_err(|e| Error::Docker(format!("Docker not available: {}", e)))?;

    if !output.status.success() {
        return Err(Error::Docker(
            "Docker daemon not running or not accessible".to_string(),
        ));
    }

    let version = String::from_utf8_lossy(&output.stdout);
    debug!("Docker version: {}", version.trim());
    Ok(())
}

/// Check if a Docker image exists locally
pub async fn check_image_exists(image: &str) -> Result<bool> {
    let output = Command::new("docker")
        .args(["image", "inspect", image])
        .output()
        .await
        .map_err(|e| Error::Docker(format!("Failed to check image: {}", e)))?;

    Ok(output.status.success())
}
