//! Redis key naming conventions

use uuid::Uuid;

/// Prefix for all sol-sandbox keys
pub const PREFIX: &str = "sol-sandbox";

/// Stream key for build jobs
pub const STREAM_KEY: &str = "sol-sandbox:build_jobs";

/// Consumer group name
pub const CONSUMER_GROUP: &str = "sol-sandbox";

/// Get the hash key for a job's status
pub fn job_key(uuid: Uuid) -> String {
    format!("{}:job:{}", PREFIX, uuid)
}

/// Get the list key for a job's logs
pub fn job_logs_key(uuid: Uuid) -> String {
    format!("{}:job:{}:logs", PREFIX, uuid)
}

/// Get the key for a job's artifact (e.g., .so binary)
pub fn job_artifact_key(uuid: Uuid, name: &str) -> String {
    format!("{}:job:{}:artifact:{}", PREFIX, uuid, name)
}
