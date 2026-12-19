//! Additional architectural boundary checks invoked by `cargo xtask arch-audit`.
//!
//! Enforces:
//! - Centralized external/internal dependency versions in root `[workspace.dependencies]`.
//! - Zero `std::fs::` syscalls or `serde_json` usage in `crates/zaly-ui/src/`.
//! - Zero `serde_json::Value` leaks in public signatures of pure-typed crates
//!   (`zalo-domain`, `zalo-content`, `zalo-storage`, `zaly-platform`, `zaly-state`).

use std::fs;
use std::path::Path;

use anyhow::Result;

const TYPED_PUBLIC_CRATE_PREFIXES: &[&str] = &[
    "crates/zalo-domain/src/",
    "crates/zalo-content/src/",
    "crates/zalo-storage/src/",
    "crates/zaly-platform/src/",
    "crates/zaly-state/src/",
];

/// Ensure a workspace member manifest does not hardcode external `version = "..."` or
/// `path = "..."` inside dependency sections (all dependencies must come from root
/// `[workspace.dependencies]`).
pub(crate) fn check_manifest_centralized_deps(
    member_path: &str,
    manifest_toml: &str,
    errors: &mut Vec<String>,
) {
    let mut in_dep_section = false;
    for (idx, raw) in manifest_toml.lines().enumerate() {
        let line = strip_toml_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let header = &line[1..line.len() - 1].trim();
            in_dep_section = is_dependency_header(header);
            continue;
        }
        if !in_dep_section {
            continue;
        }
        if has_hardcoded_dep_attr(line, "version") {
            errors.push(format!(
                "non-centralized dependency version in `{member_path}/Cargo.toml:{}` (declare in root `[workspace.dependencies]` and use `workspace = true`)",
                idx + 1
            ));
        }
        if has_hardcoded_dep_attr(line, "path") {
            errors.push(format!(
                "non-centralized dependency path in `{member_path}/Cargo.toml:{}` (declare in root `[workspace.dependencies]` and use `workspace = true`)",
                idx + 1
            ));
        }
    }
}

/// Audit `zaly-ui` layer isolation and typed public crate boundaries across workspace `.rs` files.
pub(crate) fn check_source_boundaries(
    root: &Path,
    rs_files: &[(usize, String)],
    errors: &mut Vec<String>,
) -> Result<()> {
    for (_, rel) in rs_files {
        let norm = rel.replace('\\', "/");
        let is_ui = norm.starts_with("crates/zaly-ui/src/");
        let is_typed_crate = TYPED_PUBLIC_CRATE_PREFIXES
            .iter()
            .any(|prefix| norm.starts_with(prefix));
        if !is_ui && !is_typed_crate {
            continue;
        }
        let text = fs::read_to_string(root.join(rel))?;
        if is_ui {
            check_ui_layer_hygiene(&norm, &text, errors);
        }
        if is_typed_crate {
            check_typed_public_boundary(&norm, &text, errors);
        }
    }
    Ok(())
}

pub(crate) fn check_ui_layer_hygiene(rel: &str, text: &str, errors: &mut Vec<String>) {
    for (idx, raw) in non_test_lines(text) {
        let trimmed = raw.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if trimmed.contains("std::fs::") {
            errors.push(format!(
                "UI layer boundary violation: direct `std::fs::` call at `{rel}:{idx}` (route through `zaly-state::runtime`)"
            ));
        }
        if trimmed.contains("serde_json") {
            errors.push(format!(
                "UI layer boundary violation: `serde_json` usage at `{rel}:{idx}` (UI must consume typed domain DTOs)"
            ));
        }
    }
}

pub(crate) fn check_typed_public_boundary(rel: &str, text: &str, errors: &mut Vec<String>) {
    if rel.contains("/tests/") || rel.ends_with("/tests.rs") || rel.ends_with("testutil.rs") {
        return;
    }
    let imports_json_value = non_test_lines(text).any(|(_, raw)| {
        let s = raw.trim();
        !s.starts_with("//")
            && s.starts_with("use ")
            && s.contains("serde_json")
            && contains_ident(s, "Value")
    });

    let lines: Vec<(usize, &str)> = non_test_lines(text).collect();
    for pos in 0..lines.len() {
        let (line_no, raw) = lines[pos];
        let trimmed = raw.trim();
        if trimmed.starts_with("//") || !is_public_item_start(trimmed) {
            continue;
        }
        // Inspect up to 5 lines of a multi-line signature, stopping at body `{` or `;`.
        let mut sig = String::new();
        for &(_, part) in lines.iter().skip(pos).take(5) {
            let p = part.trim();
            if p.starts_with("//") {
                continue;
            }
            sig.push(' ');
            if let Some((head, _)) = p.split_once('{') {
                sig.push_str(head);
                break;
            }
            sig.push_str(p);
            if p.ends_with(';')
                || p.ends_with(',') && trimmed.contains(':') && !trimmed.contains("fn ")
            {
                break;
            }
        }
        let exposes_value = sig.contains("serde_json::Value")
            || (imports_json_value && contains_ident(&sig, "Value"));
        if exposes_value {
            errors.push(format!(
                "typed boundary violation: public item exposes `serde_json::Value` at `{rel}:{line_no}`"
            ));
        }
    }
}

fn non_test_lines(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l))
        .take_while(|(_, l)| {
            let compact: String = l.chars().filter(|c| !c.is_whitespace()).collect();
            compact != "#[cfg(test)]"
        })
}

fn is_public_item_start(trimmed: &str) -> bool {
    if !trimmed.starts_with("pub ") {
        return false;
    }
    let rest = trimmed["pub ".len()..].trim_start();
    if rest.starts_with("fn ")
        || rest.starts_with("async fn ")
        || rest.starts_with("const fn ")
        || rest.starts_with("struct ")
        || rest.starts_with("enum ")
        || rest.starts_with("type ")
        || rest.starts_with("trait ")
    {
        return true;
    }
    // Public struct field (`pub field_name: Type,`).
    if let Some((ident, _)) = rest.split_once(':') {
        let ident = ident.trim();
        return !ident.is_empty() && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    }
    false
}

fn contains_ident(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let nlen = needle.len();
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find(needle) {
        let start = offset + pos;
        let end = start + nlen;
        let before_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let after_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if before_ok && after_ok {
            return true;
        }
        offset = end;
    }
    false
}

fn strip_toml_comment(raw: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    for (idx, ch) in raw.char_indices() {
        match ch {
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            '#' if !in_single && !in_double => return &raw[..idx],
            _ => {}
        }
    }
    raw
}

fn is_dependency_header(header: &str) -> bool {
    if matches!(
        header,
        "dependencies" | "dev-dependencies" | "build-dependencies"
    ) {
        return true;
    }
    if header.starts_with("dependencies.")
        || header.starts_with("dev-dependencies.")
        || header.starts_with("build-dependencies.")
    {
        return true;
    }
    header.starts_with("target.")
        && (header.ends_with(".dependencies")
            || header.ends_with(".dev-dependencies")
            || header.ends_with(".build-dependencies")
            || header.contains(".dependencies.")
            || header.contains(".dev-dependencies.")
            || header.contains(".build-dependencies."))
}

fn has_hardcoded_dep_attr(line: &str, attr: &str) -> bool {
    let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.starts_with(&format!("{attr}=\"")) {
        return true;
    }
    compact.contains(&format!("{{{attr}=\"")) || compact.contains(&format!(",{attr}=\""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centralized_deps_accepts_workspace_and_rejects_hardcoded_versions_or_paths() {
        let valid = r#"
[package]
name = "zaly-platform"
version.workspace = true

[dependencies]
zalo-domain.workspace = true
tokio = { workspace = true, features = ["rt-multi-thread"] }

[target.'cfg(target_os = "windows")'.dependencies]
windows-sys = { workspace = true, features = ["Win32_Foundation"] }
"#;
        let mut errs = Vec::new();
        check_manifest_centralized_deps("crates/zaly-platform", valid, &mut errs);
        assert!(errs.is_empty(), "unexpected errors: {errs:?}");

        let invalid = r#"
[package]
name = "zaly-platform"

[dependencies]
zalo-domain = { path = "../zalo-domain" }

[target.'cfg(target_os = "windows")'.dependencies]
windows-sys = { version = "0.61", features = ["Win32_Foundation"] }

[dependencies.extra]
version = "1.0"
"#;
        let mut bad_errs = Vec::new();
        check_manifest_centralized_deps("crates/zaly-platform", invalid, &mut bad_errs);
        assert_eq!(bad_errs.len(), 3, "expected 3 errors: {bad_errs:?}");
    }

    #[test]
    fn ui_layer_hygiene_rejects_std_fs_and_serde_json_outside_tests() {
        let src = r#"
pub fn open_dir(p: &str) {
    let _ = std::fs::create_dir_all(p);
    let _ = serde_json::json!({});
}

#[cfg(test)]
mod tests {
    #[test]
    fn test_only_fs_allowed() {
        let _ = std::fs::metadata(".");
    }
}
"#;
        let mut errs = Vec::new();
        check_ui_layer_hygiene("crates/zaly-ui/src/example.rs", src, &mut errs);
        assert_eq!(errs.len(), 2, "expected 2 errors: {errs:?}");
    }

    #[test]
    fn typed_public_boundary_flags_pub_value_and_allows_pub_crate_or_tests() {
        let src = r#"
use serde_json::Value;

pub(crate) fn internal_ok(v: &Value) -> Value {
    v.clone()
}

pub fn leaked_api(v: &Value) -> Option<Value> {
    Some(v.clone())
}

pub struct LeakedStruct {
    pub raw: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    pub fn test_helper(v: &Value) -> Value {
        v.clone()
    }
}
"#;
        let mut errs = Vec::new();
        check_typed_public_boundary("crates/zaly-state/src/example.rs", src, &mut errs);
        assert_eq!(errs.len(), 2, "expected 2 errors: {errs:?}");
    }
}
