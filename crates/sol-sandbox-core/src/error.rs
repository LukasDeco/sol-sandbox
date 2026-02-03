//! Error types for sol-sandbox-core

use thiserror::Error;

/// Core error type
#[derive(Error, Debug)]
pub enum Error {
    #[error("Redis error: {0}")]
    Redis(#[from] redis::RedisError),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Validation error: {0}")]
    Validation(String),

    #[error("Docker execution error: {0}")]
    Docker(String),

    #[error("Build timeout after {0} seconds")]
    Timeout(u64),

    #[error("Path traversal attempt detected: {0}")]
    PathTraversal(String),

    #[error("Content too large: {size} bytes exceeds limit of {limit} bytes")]
    ContentTooLarge { size: usize, limit: usize },

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Job not found: {0}")]
    JobNotFound(uuid::Uuid),
}

/// Result type alias using our Error
pub type Result<T> = std::result::Result<T, Error>;
