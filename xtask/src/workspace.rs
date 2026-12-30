//! Workspace path and manifest helpers shared across `xtask` commands.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

/// Resolve the repository workspace root directory (parent of `xtask/`).
pub fn root_dir() -> Result<PathBuf> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest_dir.parent().map(Path::to_path_buf).ok_or_else(|| {
        anyhow!(
            "failed to resolve workspace root from {}",
            manifest_dir.display()
        )
    })
}

/// Extract `[workspace.package].version` from root `Cargo.toml`.
pub fn workspace_version(root: &Path) -> Result<String> {
    let path = root.join("Cargo.toml");
    let content =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    parse_workspace_version(&content)
}

pub fn parse_workspace_version(toml_text: &str) -> Result<String> {
    let mut in_ws_pkg = false;
    for raw in toml_text.lines() {
        let line = raw.trim();
        if line.starts_with('[') {
            in_ws_pkg = line == "[workspace.package]";
            continue;
        }
        if in_ws_pkg
            && let Some(rest) = line.strip_prefix("version")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            let trimmed = val.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                return Ok(trimmed.to_string());
            }
        }
    }
    bail!("could not locate [workspace.package] version in Cargo.toml")
}

/// List workspace member relative paths declared under `[workspace].members`.
pub fn workspace_members(root: &Path) -> Result<Vec<String>> {
    let path = root.join("Cargo.toml");
    let content =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut in_members = false;
    let mut out = Vec::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.starts_with("members") && line.contains('[') {
            in_members = true;
            continue;
        }
        if in_members {
            if line.starts_with(']') {
                break;
            }
            let cleaned = line.trim_end_matches(',').trim();
            if let Some(s) = cleaned.strip_prefix('"').and_then(|v| v.strip_suffix('"'))
                && !s.is_empty()
            {
                out.push(s.to_string());
            }
        }
    }
    if out.is_empty() {
        bail!("no workspace members found in {}", path.display());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_workspace_package_version() {
        let sample = r#"
[workspace]
resolver = "3"

[workspace.package]
version = "1.2.3"
edition = "2024"
"#;
        assert_eq!(parse_workspace_version(sample).unwrap(), "1.2.3");
    }

    #[test]
    fn workspace_root_has_valid_members_and_version() {
        let root = root_dir().unwrap();
        let ver = workspace_version(&root).unwrap();
        assert!(!ver.is_empty());
        let members = workspace_members(&root).unwrap();
        assert!(members.iter().any(|m| m == "apps/zaly-desktop"));
        assert!(members.iter().any(|m| m == "crates/zaly-assets"));
    }
}
