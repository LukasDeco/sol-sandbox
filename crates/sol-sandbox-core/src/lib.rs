//! Sol-Sandbox Core Library
//!
//! Shared functionality for the Sol-Sandbox build service including:
//! - Configuration management
//! - Redis queue operations
//! - Docker build execution
//! - Workspace storage management
//! - Request validation

pub mod config;
pub mod docker_runner;
pub mod error;
pub mod models;
pub mod queue;
pub mod redis_keys;
pub mod storage;
pub mod validation;

pub use error::{Error, Result};
