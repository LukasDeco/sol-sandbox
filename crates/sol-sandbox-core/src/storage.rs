//! Workspace storage management

use crate::{
    error::{Error, Result},
    models::BuildFlags,
    validation::validate_file_path,
};
use std::fs;
use std::path::{Path, PathBuf};
use tracing::{debug, info, warn};
use uuid::Uuid;

/// Base directory for workspaces
const WORKSPACE_BASE: &str = "/tmp/sol-sandbox";

/// Manages a job's workspace directory
pub struct WorkspaceManager {
    #[allow(dead_code)]
    job_id: Uuid,
    base_path: PathBuf,
}

impl WorkspaceManager {
    /// Create a new workspace manager for a job
    pub fn new(job_id: Uuid) -> Self {
        let base_path = PathBuf::from(WORKSPACE_BASE).join(job_id.to_string());
        WorkspaceManager { job_id, base_path }
    }

    /// Get the workspace path
    pub fn workspace_path(&self) -> PathBuf {
        self.base_path.join("workspace")
    }

    /// Create the workspace directory
    pub fn create_workspace(&self) -> Result<()> {
        let ws_path = self.workspace_path();
        fs::create_dir_all(&ws_path)?;
        debug!("Created workspace at {:?}", ws_path);
        Ok(())
    }

    /// Write a file to the workspace
    pub fn write_file(&self, path: &str, content: &str) -> Result<()> {
        // Validate path
        validate_file_path(path)?;

        // Remove leading slash and construct full path
        let relative_path = path.strip_prefix('/').unwrap_or(path);
        let full_path = self.workspace_path().join(relative_path);

        // Ensure the file is within workspace (defense in depth)
        let canonical_ws = self
            .workspace_path()
            .canonicalize()
            .unwrap_or_else(|_| self.workspace_path());
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).ok();
            let canonical_file = parent
                .canonicalize()
                .unwrap_or_else(|_| parent.to_path_buf());
            if !canonical_file.starts_with(&canonical_ws) {
                return Err(Error::PathTraversal(path.to_string()));
            }
        }

        // Create parent directories
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent)?;
        }

        // Write file
        fs::write(&full_path, content)?;
        debug!("Wrote file {:?}", full_path);
        Ok(())
    }

    /// Scaffold a minimal Anchor workspace if needed
    ///
    /// This is for SolPG-style projects that only provide /src/lib.rs
    pub fn scaffold_anchor_workspace(&self, _flags: &BuildFlags) -> Result<()> {
        let ws_path = self.workspace_path();

        // Check if this looks like a SolPG project (only /src/lib.rs)
        let src_lib = ws_path.join("src/lib.rs");
        let anchor_toml = ws_path.join("Anchor.toml");
        let cargo_toml = ws_path.join("Cargo.toml");

        // If Anchor.toml already exists, skip scaffolding
        if anchor_toml.exists() {
            debug!("Anchor.toml exists, skipping scaffold");
            return Ok(());
        }

        // If src/lib.rs doesn't exist, nothing to scaffold
        if !src_lib.exists() {
            return Err(Error::Validation(
                "No /src/lib.rs found for scaffolding".to_string(),
            ));
        }

        // Read the source file to extract program name
        let source = fs::read_to_string(&src_lib)?;
        let program_name = extract_program_name(&source).unwrap_or_else(|| "program".to_string());

        debug!("Scaffolding Anchor workspace for program: {}", program_name);

        // Create programs/<name>/src directory
        let program_src = ws_path.join(format!("programs/{}/src", program_name));
        fs::create_dir_all(&program_src)?;

        // Move src/lib.rs to programs/<name>/src/lib.rs
        let program_lib = program_src.join("lib.rs");
        fs::rename(&src_lib, &program_lib)?;

        // Remove empty src directory
        let _ = fs::remove_dir(ws_path.join("src"));

        // Create Anchor.toml
        let anchor_toml_content = format!(
            r#"[features]
seeds = false
skip-lint = false

[programs.localnet]
{} = "Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS"

[registry]
url = "https://api.apr.dev"

[provider]
cluster = "Localnet"
wallet = "~/.config/solana/id.json"

[scripts]
test = "yarn run ts-mocha -p ./tsconfig.json -t 1000000 tests/**/*.ts"
"#,
            program_name
        );
        fs::write(&anchor_toml, anchor_toml_content)?;

        // Create program Cargo.toml
        let program_cargo = ws_path.join(format!("programs/{}/Cargo.toml", program_name));
        let cargo_content = format!(
            r#"[package]
name = "{}"
version = "0.1.0"
description = "Created with Anchor"
edition = "2021"

[lib]
crate-type = ["cdylib", "lib"]
name = "{}"

[features]
no-entrypoint = []
no-idl = []
no-log-ix-name = []
cpi = ["no-entrypoint"]
default = []
idl-build = ["anchor-lang/idl-build"]

[dependencies]
anchor-lang = "0.32.1"
"#,
            program_name,
            program_name.replace('-', "_")
        );
        fs::write(&program_cargo, cargo_content)?;

        // Create workspace Cargo.toml if not exists
        if !cargo_toml.exists() {
            let workspace_cargo = format!(
                r#"[workspace]
members = [
    "programs/*"
]
resolver = "2"

[profile.release]
overflow-checks = true
lto = "fat"
codegen-units = 1
[profile.release.build-override]
opt-level = 3
incremental = false
codegen-units = 1
"#
            );
            fs::write(&cargo_toml, workspace_cargo)?;
        }

        debug!("Anchor workspace scaffolded successfully");
        Ok(())
    }

    /// Clean up the workspace directory
    pub fn cleanup(&self) -> Result<()> {
        if self.base_path.exists() {
            fs::remove_dir_all(&self.base_path)?;
            debug!("Cleaned up workspace {:?}", self.base_path);
        }
        Ok(())
    }
}

/// Try to extract program name from Anchor source code
fn extract_program_name(source: &str) -> Option<String> {
    // Look for declare_id! or #[program] mod name
    // Simple heuristic: find "mod <name>" after use anchor_lang
    for line in source.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("pub mod ") || trimmed.starts_with("mod ") {
            let parts: Vec<&str> = trimmed.split_whitespace().collect();
            if parts.len() >= 2 {
                let name = parts[1].trim_end_matches('{').trim();
                if !name.is_empty() && name != "tests" {
                    return Some(name.to_string());
                }
            }
        }
    }
    None
}

/// Find and parse IDL JSON files from build output
pub fn find_and_parse_idl(workspace_path: &Path) -> Option<serde_json::Value> {
    let idl_dir = workspace_path.join("target/idl");

    info!("Looking for IDL at {:?}", idl_dir);

    if !idl_dir.exists() {
        warn!("No IDL directory found at {:?}", idl_dir);
        // List what's in target/ for debugging
        let target_dir = workspace_path.join("target");
        if target_dir.exists() {
            if let Ok(entries) = fs::read_dir(&target_dir) {
                let dirs: Vec<_> = entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .collect();
                debug!("Contents of target/: {:?}", dirs);
            }
        } else {
            warn!("target/ directory doesn't exist at all!");
        }
        return None;
    }

    // Find first .json file in target/idl
    let entries = match fs::read_dir(&idl_dir) {
        Ok(e) => e,
        Err(e) => {
            warn!("Failed to read IDL directory: {}", e);
            return None;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map(|e| e == "json").unwrap_or(false) {
            match fs::read_to_string(&path) {
                Ok(content) => match serde_json::from_str(&content) {
                    Ok(idl) => {
                        debug!("Parsed IDL from {:?}", path);
                        return Some(idl);
                    }
                    Err(e) => {
                        warn!("Failed to parse IDL JSON: {}", e);
                    }
                },
                Err(e) => {
                    warn!("Failed to read IDL file: {}", e);
                }
            }
        }
    }

    None
}

/// List artifact files in the build output
pub fn list_artifacts(workspace_path: &Path) -> Vec<String> {
    let mut artifacts = Vec::new();
    let target_deploy = workspace_path.join("target/deploy");

    if target_deploy.exists() {
        if let Ok(entries) = fs::read_dir(&target_deploy) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(name) = path.file_name() {
                    let name_str = name.to_string_lossy().to_string();
                    // Include .so files and keypairs
                    if name_str.ends_with(".so") || name_str.ends_with("-keypair.json") {
                        artifacts.push(format!("target/deploy/{}", name_str));
                    }
                }
            }
        }
    }

    artifacts
}

/// Read the compiled program binary (.so file) from the build output
/// Returns (filename, bytes) if found
pub fn read_program_binary(workspace_path: &Path) -> Option<(String, Vec<u8>)> {
    let deploy_dir = workspace_path.join("target/deploy");

    if !deploy_dir.exists() {
        debug!("Deploy directory not found at {:?}", deploy_dir);
        return None;
    }

    // Find first .so file
    if let Ok(entries) = fs::read_dir(&deploy_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if let Some(name) = path.file_name() {
                let name_str = name.to_string_lossy().to_string();
                if name_str.ends_with(".so") {
                    match fs::read(&path) {
                        Ok(bytes) => {
                            info!("Read program binary: {} ({} bytes)", name_str, bytes.len());
                            return Some((name_str, bytes));
                        }
                        Err(e) => {
                            warn!("Failed to read .so file {:?}: {}", path, e);
                        }
                    }
                }
            }
        }
    }

    debug!("No .so file found in {:?}", deploy_dir);
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_program_name() {
        let source = r#"
use anchor_lang::prelude::*;

declare_id!("Fg6PaFpoGXkYsidMpWTK6W2BeZ7FEfcYkg476zPFsLnS");

#[program]
pub mod my_program {
    use super::*;
}
"#;
        assert_eq!(extract_program_name(source), Some("my_program".to_string()));
    }
}
