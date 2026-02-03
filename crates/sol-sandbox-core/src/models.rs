//! Data models for sol-sandbox

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Build request payload
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildRequest {
    /// List of files as [[path, content], ...]
    pub files: Vec<(String, String)>,
    
    /// Optional UUID for idempotency
    #[serde(default)]
    pub uuid: Option<Uuid>,
    
    /// Build flags
    #[serde(default)]
    pub flags: BuildFlags,
}

/// Build configuration flags
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildFlags {
    /// Skip generating documentation
    #[serde(default)]
    pub no_docs: bool,
    
    /// Disable safety checks
    #[serde(default)]
    pub safety_checks: bool,
    
    /// Enable seeds feature
    #[serde(default)]
    pub seeds_feature: bool,
}

/// Response when enqueueing a build
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnqueueResponse {
    pub uuid: Uuid,
}

/// Job state enum
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Queued,
    Active,
    Completed,
    Failed,
}

impl std::fmt::Display for JobState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobState::Queued => write!(f, "queued"),
            JobState::Active => write!(f, "active"),
            JobState::Completed => write!(f, "completed"),
            JobState::Failed => write!(f, "failed"),
        }
    }
}

impl std::str::FromStr for JobState {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "queued" => Ok(JobState::Queued),
            "active" => Ok(JobState::Active),
            "completed" => Ok(JobState::Completed),
            "failed" => Ok(JobState::Failed),
            _ => Err(format!("Unknown job state: {}", s)),
        }
    }
}

/// Job status stored in Redis hash
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobStatus {
    pub state: JobState,
    pub progress: u8,
    pub created_at: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub error: Option<String>,
    pub result_json: Option<String>,
}

/// Full build status response
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildStatusResponse {
    pub uuid: Uuid,
    pub state: JobState,
    pub progress: u8,
    pub logs: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<BuildResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<String>,
}

/// Build result containing output and artifacts
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildResult {
    /// Stderr output from the build
    pub stderr: String,
    
    /// Parsed IDL JSON (if found)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idl: Option<serde_json::Value>,
    
    /// List of artifact file paths
    pub artifacts: Vec<String>,
}
