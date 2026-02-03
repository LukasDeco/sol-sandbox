//! Configuration management

use crate::error::Error;
use std::env;

/// Application configuration
#[derive(Debug, Clone)]
pub struct Config {
    /// Redis connection URL
    pub redis_url: String,
    
    /// API server port
    pub port: u16,
    
    /// Docker builder image name
    pub builder_image: String,
    
    /// Job TTL in seconds
    pub job_ttl_secs: u64,
    
    /// Build timeout in seconds
    pub build_timeout_secs: u64,
    
    /// Whether to scaffold Anchor workspace for simple projects
    pub scaffold_anchor_workspace: bool,
    
    /// Maximum file content size (10MB default)
    pub max_file_size: usize,
    
    /// Maximum number of files per request
    pub max_files: usize,
}

impl Config {
    /// Load configuration from environment variables
    pub fn from_env() -> Result<Self, Error> {
        Ok(Config {
            redis_url: env::var("REDIS_URL")
                .unwrap_or_else(|_| "redis://127.0.0.1:6379".to_string()),
            port: env::var("PORT")
                .unwrap_or_else(|_| "3000".to_string())
                .parse()
                .map_err(|_| Error::Config("Invalid PORT".to_string()))?,
            builder_image: env::var("BUILDER_IMAGE")
                .unwrap_or_else(|_| "solana-anchor-builder:latest".to_string()),
            job_ttl_secs: env::var("JOB_TTL_SECS")
                .unwrap_or_else(|_| "3600".to_string())
                .parse()
                .map_err(|_| Error::Config("Invalid JOB_TTL_SECS".to_string()))?,
            build_timeout_secs: env::var("BUILD_TIMEOUT_SECS")
                .unwrap_or_else(|_| "120".to_string())
                .parse()
                .map_err(|_| Error::Config("Invalid BUILD_TIMEOUT_SECS".to_string()))?,
            scaffold_anchor_workspace: env::var("SCAFFOLD_ANCHOR_WORKSPACE")
                .unwrap_or_else(|_| "true".to_string())
                .parse()
                .unwrap_or(true),
            max_file_size: env::var("MAX_FILE_SIZE")
                .unwrap_or_else(|_| "10485760".to_string()) // 10MB
                .parse()
                .map_err(|_| Error::Config("Invalid MAX_FILE_SIZE".to_string()))?,
            max_files: env::var("MAX_FILES")
                .unwrap_or_else(|_| "100".to_string())
                .parse()
                .map_err(|_| Error::Config("Invalid MAX_FILES".to_string()))?,
        })
    }
}

impl Default for Config {
    fn default() -> Self {
        Config {
            redis_url: "redis://127.0.0.1:6379".to_string(),
            port: 3000,
            builder_image: "solana-anchor-builder:latest".to_string(),
            job_ttl_secs: 3600,
            build_timeout_secs: 120,
            scaffold_anchor_workspace: true,
            max_file_size: 10 * 1024 * 1024, // 10MB
            max_files: 100,
        }
    }
}
