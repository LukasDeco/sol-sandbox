//! Request validation utilities

use crate::{
    config::Config,
    error::{Error, Result},
    models::BuildRequest,
};

/// Maximum file path length
const MAX_PATH_LENGTH: usize = 500;

/// Validate a build request
pub fn validate_build_request(request: &BuildRequest) -> Result<()> {
    let config = Config::default();
    validate_build_request_with_config(request, &config)
}

/// Validate a build request with custom config
pub fn validate_build_request_with_config(request: &BuildRequest, config: &Config) -> Result<()> {
    // Check file count
    if request.files.is_empty() {
        return Err(Error::Validation("No files provided".to_string()));
    }

    if request.files.len() > config.max_files {
        return Err(Error::Validation(format!(
            "Too many files: {} exceeds limit of {}",
            request.files.len(),
            config.max_files
        )));
    }

    // Validate each file
    for (path, content) in &request.files {
        validate_file_path(path)?;
        validate_file_content(content, config.max_file_size)?;
    }

    Ok(())
}

/// Validate a file path for safety
pub fn validate_file_path(path: &str) -> Result<()> {
    // Path must not be empty
    if path.is_empty() {
        return Err(Error::Validation("Empty file path".to_string()));
    }

    // Path must start with /
    if !path.starts_with('/') {
        return Err(Error::Validation(format!(
            "Path must start with /: {}",
            path
        )));
    }

    // Path must not be too long
    if path.len() > MAX_PATH_LENGTH {
        return Err(Error::Validation(format!(
            "Path too long: {} chars exceeds limit of {}",
            path.len(),
            MAX_PATH_LENGTH
        )));
    }

    // Check for path traversal attempts
    if path.contains("..") {
        return Err(Error::PathTraversal(path.to_string()));
    }

    // Check for null bytes
    if path.contains('\0') {
        return Err(Error::Validation(format!(
            "Path contains null byte: {}",
            path
        )));
    }

    // Check for absolute paths outside workspace (double slashes, etc.)
    let normalized = path.replace("//", "/");
    if normalized != path {
        return Err(Error::Validation(format!(
            "Path contains invalid sequences: {}",
            path
        )));
    }

    Ok(())
}

/// Validate file content size
pub fn validate_file_content(content: &str, max_size: usize) -> Result<()> {
    let size = content.len();
    if size > max_size {
        return Err(Error::ContentTooLarge {
            size,
            limit: max_size,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_path() {
        assert!(validate_file_path("/src/lib.rs").is_ok());
        assert!(validate_file_path("/programs/my-program/src/lib.rs").is_ok());
        assert!(validate_file_path("/Cargo.toml").is_ok());
    }

    #[test]
    fn test_invalid_path_no_leading_slash() {
        assert!(validate_file_path("src/lib.rs").is_err());
    }

    #[test]
    fn test_invalid_path_traversal() {
        assert!(validate_file_path("/src/../etc/passwd").is_err());
        assert!(validate_file_path("/../../../etc/passwd").is_err());
    }

    #[test]
    fn test_invalid_path_empty() {
        assert!(validate_file_path("").is_err());
    }

    #[test]
    fn test_content_size() {
        let small = "hello";
        let large = "x".repeat(20_000_000);

        assert!(validate_file_content(small, 1_000_000).is_ok());
        assert!(validate_file_content(&large, 1_000_000).is_err());
    }
}
