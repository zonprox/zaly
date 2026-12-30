//! Automated architectural governance checks (`cargo xtask arch-audit`).
//!
//! Enforces mandatory Zaly project invariants:
//! - Zero forbidden dependencies (GTK/GDK/WebKitGTK/Cairo/Dioxus/Tauri/Wry/Tao).
//! - Uniform workspace metadata (`version.workspace`, `edition.workspace`, `license.workspace`).
//! - Compile-time crate dependency DAG boundaries (`docs/ARCHITECTURE.md` §1).
//! - Centralized dependency versions in root `[workspace.dependencies]`.
//! - Typed public API boundaries and `zaly-ui` layer isolation.
//! - `#![deny(unsafe_code)]` at every crate root and isolated `unsafe` submodule allowlist.
//! - Zero retired legacy paths (`ui/assets`, `scripts`, `crates/zalo-core`, `crates/zalo-app`, `apps/zaly-desktop/src/api.rs`).
//! - Zero blanket `allow(dead_code)`, `allow(unused_imports)`, `allow(unused)`, or `allow(clippy::too_many_arguments)` suppressions.
//! - Zero Vietnamese diacritics in `.md` documentation (excluding `"Muối"`).
//! - Hard file-size ceiling (`<= 1,000` LOC by default, overridable via `--strict-loc N`).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::{arch_audit_boundaries, workspace};

const DEFAULT_STRICT_LOC: usize = 1000;

const FORBIDDEN_CRATES: &[&str] = &[
    "gtk",
    "gtk4",
    "gdk",
    "gdk4",
    "webkit2gtk",
    "webkit2gtk-sys",
    "cairo-rs",
    "dioxus",
    "tauri",
    "wry",
    "tao",
];

const RETIRED_PATHS: &[&str] = &[
    "ui/assets",
    "scripts",
    "crates/zalo-core",
    "crates/zalo-app",
    "apps/zaly-desktop/src/api.rs",
];

/// All 11 pure-safe crates that enforce `#![deny(unsafe_code)]` with zero `allow(unsafe_code)`.
const PURE_SAFE_CRATES: &[(&str, &str)] = &[
    ("crates/zalo-domain", "src/lib.rs"),
    ("crates/zaly-assets", "src/lib.rs"),
    ("crates/zalo-protocol", "src/lib.rs"),
    ("crates/zalo-content", "src/lib.rs"),
    ("crates/zalo-storage", "src/lib.rs"),
    ("crates/zalo-rtc", "src/lib.rs"),
    ("crates/zalo-engine", "src/lib.rs"),
    ("crates/zaly-state", "src/lib.rs"),
    ("crates/zaly-ui", "src/lib.rs"),
    ("apps/zaly-desktop", "src/main.rs"),
    ("xtask", "src/main.rs"),
];

/// Crates that enforce `#![deny(unsafe_code)]` at crate root and isolate `unsafe` to approved submodules.
const FFI_ISOLATED_CRATES: &[(&str, &str)] = &[
    ("crates/zalo-media", "src/lib.rs"),
    ("crates/zaly-platform", "src/lib.rs"),
];

const APPROVED_UNSAFE_SUBMODULES: &[&str] = &[
    "crates/zalo-media/src/audio/devices/linux.rs",
    "crates/zalo-media/src/video/capture.rs",
    "crates/zaly-platform/src/memory.rs",
    "crates/zaly-platform/src/process.rs",
    "crates/zaly-platform/src/fs_stats.rs",
    "crates/zaly-platform/src/dock_badge/macos.rs",
    "crates/zaly-platform/src/dock_badge/windows.rs",
    "crates/zaly-platform/src/hotkey_probe/macos.rs",
    "crates/zaly-platform/src/hotkey_probe/windows.rs",
    "crates/zaly-platform/src/notification/macos.rs",
    "crates/zaly-platform/src/ocr/macos.rs",
    "crates/zaly-platform/src/os_auth/macos.rs",
    "crates/zaly-platform/src/os_auth/windows.rs",
    "crates/zaly-platform/src/screenshot/macos.rs",
    "crates/zaly-platform/src/screenshot/windows.rs",
    "crates/zaly-platform/src/tray/windows.rs",
    "crates/zaly-platform/src/sound/windows.rs",
    "crates/zaly-platform/src/window_theme/windows.rs",
    "crates/zaly-platform/src/clipboard/windows.rs",
];

/// Forbidden workspace/external dependency rules per crate (`docs/ARCHITECTURE.md` §1).
const DAG_FORBIDDEN_DEPS: &[(&str, &[&str])] = &[
    (
        "zalo-domain",
        &[
            "gpui",
            "gpui-component",
            "zaly-assets",
            "zalo-content",
            "zalo-protocol",
            "zalo-storage",
            "zalo-media",
            "zalo-rtc",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zaly-assets",
        &[
            "gpui",
            "gpui-component",
            "zalo-domain",
            "zalo-content",
            "zalo-protocol",
            "zalo-storage",
            "zalo-media",
            "zalo-rtc",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zalo-protocol",
        &[
            "gpui",
            "gpui-component",
            "zaly-assets",
            "zalo-content",
            "zalo-storage",
            "zalo-media",
            "zalo-rtc",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zalo-content",
        &[
            "gpui",
            "gpui-component",
            "zaly-assets",
            "zalo-protocol",
            "zalo-storage",
            "zalo-media",
            "zalo-rtc",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zalo-storage",
        &[
            "gpui",
            "gpui-component",
            "zaly-assets",
            "zalo-protocol",
            "zalo-media",
            "zalo-rtc",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zalo-media",
        &[
            "gpui",
            "gpui-component",
            "zaly-assets",
            "zalo-content",
            "zalo-protocol",
            "zalo-storage",
            "zalo-rtc",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zalo-rtc",
        &[
            "gpui",
            "gpui-component",
            "zalo-content",
            "zalo-storage",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zaly-platform",
        &[
            "gpui",
            "gpui-component",
            "zalo-content",
            "zalo-protocol",
            "zalo-storage",
            "zalo-media",
            "zalo-rtc",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    (
        "zalo-engine",
        &[
            "gpui",
            "gpui-component",
            "zaly-platform",
            "zaly-state",
            "zaly-ui",
        ],
    ),
    ("zaly-state", &["zaly-ui", "zalo-protocol", "zalo-storage"]),
    (
        "zaly-ui",
        &[
            "zalo-engine",
            "zalo-rtc",
            "zalo-protocol",
            "zalo-storage",
            "zalo-media",
            "zaly-platform",
            "reqwest",
            "rusqlite",
        ],
    ),
    (
        "xtask",
        &[
            "gpui",
            "gpui-component",
            "zaly-assets",
            "zalo-domain",
            "zalo-content",
            "zalo-protocol",
            "zalo-storage",
            "zalo-media",
            "zalo-rtc",
            "zaly-platform",
            "zalo-engine",
            "zaly-state",
            "zaly-ui",
        ],
    ),
];

pub fn run(args: &[String]) -> Result<()> {
    let strict_loc = parse_strict_loc(args)?;
    let root = workspace::root_dir()?;
    let mut errors: Vec<String> = Vec::new();

    // 1. Forbidden dependencies check across Cargo.lock.
    check_forbidden_deps(&root, &mut errors)?;

    // 2. Workspace member metadata consistency + compile-time DAG enforcement.
    let members = workspace::workspace_members(&root)?;
    for member in &members {
        let manifest = root.join(member).join("Cargo.toml");
        let text = fs::read_to_string(&manifest)
            .with_context(|| format!("failed to read {}", manifest.display()))?;
        for required in [
            "version.workspace = true",
            "edition.workspace = true",
            "license.workspace = true",
            "publish.workspace = true",
        ] {
            if !text.contains(required) {
                errors.push(format!(
                    "{} missing required workspace inheritance `{required}`",
                    manifest.display()
                ));
            }
        }
        check_manifest_dag(member, &text, &mut errors);
        arch_audit_boundaries::check_manifest_centralized_deps(member, &text, &mut errors);
    }

    // 3. Disallow legacy directories and retired files.
    for retired in RETIRED_PATHS {
        if root.join(retired).exists() {
            errors.push(format!("retired legacy path still exists: `{retired}`"));
        }
    }

    // 4. Collect Rust files across workspace, enforce LOC ceiling, suppression bans, and unsafe policy.
    let mut rs_files: Vec<(usize, String)> = Vec::new();
    collect_rs_files(&root, &root, &mut rs_files)?;
    rs_files.sort_by_key(|a| std::cmp::Reverse(a.0));

    let total_loc: usize = rs_files.iter().map(|(loc, _)| *loc).sum();
    let over_limit: Vec<&(usize, String)> = rs_files
        .iter()
        .filter(|(loc, _)| *loc > strict_loc)
        .collect();

    println!(
        "[arch-audit] workspace crates: {} | .rs files: {} | total LOC: {} | files >{} LOC: {}",
        members.len(),
        rs_files.len(),
        total_loc,
        strict_loc,
        over_limit.len()
    );
    if !over_limit.is_empty() {
        println!("[arch-audit] files exceeding {strict_loc} LOC:");
        for (loc, rel) in over_limit.iter().take(10) {
            println!("  {loc:6} LOC  {rel}");
        }
    }

    for (loc, rel) in &rs_files {
        if *loc > strict_loc {
            errors.push(format!("file `{rel}` has {loc} LOC (limit {strict_loc})"));
        }
    }

    check_suppressions(&root, &rs_files, &mut errors)?;
    check_unsafe_policy(&root, &rs_files, &mut errors)?;
    arch_audit_boundaries::check_source_boundaries(&root, &rs_files, &mut errors)?;
    check_markdown_english(&root, &mut errors)?;
    arch_audit_boundaries::check_markdown_clean_room(&root, &mut errors)?;

    if !errors.is_empty() {
        eprintln!("[arch-audit] FAILED with {} violation(s):", errors.len());
        for err in &errors {
            eprintln!("  - {err}");
        }
        bail!("architecture audit failed");
    }

    println!(
        "[arch-audit] PASSED (zero forbidden deps, DAG valid, unsafe isolated, zero suppressions, LOC <= {strict_loc})."
    );
    Ok(())
}

fn parse_strict_loc(args: &[String]) -> Result<usize> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--strict-loc" {
            let val = args
                .get(i + 1)
                .ok_or_else(|| anyhow::anyhow!("--strict-loc requires an integer argument"))?;
            let parsed: usize = val
                .parse()
                .with_context(|| format!("invalid --strict-loc value: {val}"))?;
            return Ok(parsed);
        }
        i += 1;
    }
    Ok(DEFAULT_STRICT_LOC)
}

fn check_forbidden_deps(root: &Path, errors: &mut Vec<String>) -> Result<()> {
    let lock_path = root.join("Cargo.lock");
    if lock_path.is_file() {
        let lock = fs::read_to_string(&lock_path)
            .with_context(|| format!("failed to read {}", lock_path.display()))?;
        for crate_name in FORBIDDEN_CRATES {
            let needle = format!("name = \"{crate_name}\"");
            if lock.contains(&needle) {
                errors.push(format!(
                    "forbidden dependency `{crate_name}` present in Cargo.lock"
                ));
            }
        }
    }
    Ok(())
}

fn parse_package_name(toml_text: &str) -> Option<String> {
    let mut in_pkg = false;
    for raw in toml_text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_pkg = line == "[package]";
            continue;
        }
        if in_pkg
            && let Some(rest) = line.strip_prefix("name")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            let name = val.trim().trim_matches('"').trim();
            if !name.is_empty() {
                return Some(name.to_string());
            }
        }
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DepSection {
    None,
    Flat,
    Subtable,
}

fn strip_toml_dep_key(raw: &str) -> String {
    let mut out = String::new();
    let mut in_quotes = false;
    let mut quote_char = '\0';
    for ch in raw.trim().chars() {
        if !in_quotes && (ch == '"' || ch == '\'') {
            in_quotes = true;
            quote_char = ch;
            continue;
        }
        if in_quotes && ch == quote_char {
            break;
        }
        if !in_quotes && ch == '.' {
            break;
        }
        out.push(ch);
    }
    out.trim().to_string()
}

fn parse_dep_suffix(after_kind: &str) -> Option<Option<String>> {
    if after_kind.is_empty() {
        return Some(None);
    }
    if let Some(sub) = after_kind.strip_prefix('.') {
        let name = strip_toml_dep_key(sub);
        if !name.is_empty() {
            return Some(Some(name));
        }
    }
    None
}

fn parse_dependency_section(header: &str) -> Option<Option<String>> {
    let inner = header
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(rest) = inner.strip_prefix(kind)
            && let Some(parsed) = parse_dep_suffix(rest)
        {
            return Some(parsed);
        }
    }
    if let Some(after_target) = inner.strip_prefix("target.") {
        let rest_after_cfg = if let Some(q) = after_target
            .chars()
            .next()
            .filter(|c| *c == '\'' || *c == '"')
        {
            after_target[1..]
                .split_once(q)
                .map(|(_, r)| r.trim_start())
                .unwrap_or("")
        } else {
            after_target.split_once('.').map(|(_, r)| r).unwrap_or("")
        };
        let rest_after_cfg = rest_after_cfg.trim_start_matches('.');
        for kind in ["dependencies", "dev-dependencies", "build-dependencies"] {
            if let Some(rest) = rest_after_cfg.strip_prefix(kind)
                && let Some(parsed) = parse_dep_suffix(rest)
            {
                return Some(parsed);
            }
        }
    }
    None
}

fn parse_manifest_deps(toml_text: &str) -> BTreeSet<String> {
    let mut deps = BTreeSet::new();
    let mut section = DepSection::None;
    let mut brace_depth: i32 = 0;

    for raw in toml_text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if brace_depth == 0 && line.starts_with('[') && line.ends_with(']') {
            section = match parse_dependency_section(line) {
                Some(None) => DepSection::Flat,
                Some(Some(dep_name)) => {
                    deps.insert(dep_name);
                    DepSection::Subtable
                }
                None => DepSection::None,
            };
            continue;
        }
        if section == DepSection::None {
            continue;
        }
        if brace_depth == 0
            && let Some((lhs, rhs)) = line.split_once('=')
        {
            let key = lhs.trim();
            match section {
                DepSection::Flat => {
                    let dep_key = strip_toml_dep_key(key);
                    if !dep_key.is_empty() {
                        deps.insert(dep_key);
                    }
                    if let Some(pkg_idx) = rhs.find("package") {
                        let after = &rhs[pkg_idx + "package".len()..];
                        if let Some(eq_rest) = after.trim_start().strip_prefix('=') {
                            let pkg = eq_rest
                                .trim_start()
                                .trim_start_matches('"')
                                .split('"')
                                .next()
                                .unwrap_or("")
                                .trim();
                            if !pkg.is_empty() {
                                deps.insert(pkg.to_string());
                            }
                        }
                    }
                }
                DepSection::Subtable => {
                    if key.trim_matches('"') == "package" {
                        let pkg = rhs
                            .trim()
                            .trim_start_matches('"')
                            .split('"')
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !pkg.is_empty() {
                            deps.insert(pkg.to_string());
                        }
                    }
                }
                DepSection::None => {}
            }
        }
        for ch in line.chars() {
            match ch {
                '{' => brace_depth += 1,
                '}' => brace_depth = (brace_depth - 1).max(0),
                _ => {}
            }
        }
    }
    deps
}

fn check_manifest_dag(member_path: &str, manifest_toml: &str, errors: &mut Vec<String>) {
    let Some(pkg_name) = parse_package_name(manifest_toml) else {
        errors.push(format!("{member_path}/Cargo.toml missing `[package].name`"));
        return;
    };
    let deps = parse_manifest_deps(manifest_toml);
    for (crate_name, forbidden_list) in DAG_FORBIDDEN_DEPS {
        if pkg_name == *crate_name {
            for forbidden in *forbidden_list {
                if deps.contains(*forbidden) {
                    errors.push(format!(
                        "DAG violation in `{member_path}/Cargo.toml` (`{pkg_name}`): forbidden dependency `{forbidden}`"
                    ));
                }
            }
        }
    }
}

fn check_suppressions(
    root: &Path,
    rs_files: &[(usize, String)],
    errors: &mut Vec<String>,
) -> Result<()> {
    for (_, rel) in rs_files {
        let path = root.join(rel);
        let text = fs::read_to_string(&path)?;
        check_file_suppressions(rel, &text, errors);
    }
    Ok(())
}

fn check_file_suppressions(rel: &str, text: &str, errors: &mut Vec<String>) {
    const FORBIDDEN_ALLOW_LINTS: &[&str] = &[
        concat!("dead_", "code"),
        concat!("clippy::too_many_", "arguments"),
        concat!("unused_", "imports"),
        "unused",
    ];

    for (idx, raw) in text.lines().enumerate() {
        let trimmed = raw.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        if !(compact.starts_with("#![") || compact.starts_with("#[")) {
            continue;
        }
        let mut rest = compact.as_str();
        while let Some(allow_pos) = rest.find("allow(") {
            let after = &rest[allow_pos + "allow(".len()..];
            let inner = after.split(')').next().unwrap_or("");
            for lint in inner.split(',') {
                if FORBIDDEN_ALLOW_LINTS.contains(&lint) {
                    errors.push(format!(
                        "forbidden `allow({lint})` attribute at `{rel}:{}`",
                        idx + 1
                    ));
                }
            }
            rest = &after[inner.len()..];
        }
    }
}

fn check_unsafe_policy(
    root: &Path,
    rs_files: &[(usize, String)],
    errors: &mut Vec<String>,
) -> Result<()> {
    let deny_unsafe = "#![deny(unsafe_code)]";
    let allow_unsafe = "allow(unsafe_code)";

    for (crate_dir, entry_rel) in PURE_SAFE_CRATES.iter().chain(FFI_ISOLATED_CRATES.iter()) {
        let entry_path = root.join(crate_dir).join(entry_rel);
        let text = fs::read_to_string(&entry_path)
            .with_context(|| format!("failed to read {}", entry_path.display()))?;
        let has_deny = text.lines().any(|l| {
            let compact: String = l.chars().filter(|c| !c.is_whitespace()).collect();
            compact == deny_unsafe
        });
        if !has_deny {
            errors.push(format!(
                "crate root `{crate_dir}/{entry_rel}` missing `#![deny(unsafe_code)]`"
            ));
        }
    }

    for (_, rel) in rs_files {
        let norm = rel.replace('\\', "/");
        let path = root.join(rel);
        let text = fs::read_to_string(&path)?;
        for (idx, raw) in text.lines().enumerate() {
            let trimmed = raw.trim();
            if trimmed.starts_with("//") {
                continue;
            }
            let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
            if (compact.starts_with("#![") || compact.starts_with("#["))
                && compact.contains(allow_unsafe)
                && !APPROVED_UNSAFE_SUBMODULES.contains(&norm.as_str())
            {
                errors.push(format!(
                    "unapproved `allow(unsafe_code)` at `{norm}:{}`",
                    idx + 1
                ));
            }
        }
    }
    Ok(())
}

fn is_vietnamese_diacritic(ch: char) -> bool {
    matches!(
        ch,
        '\u{0102}' | '\u{0103}' // A-breve
        | '\u{00C2}' | '\u{00E2}' // A-circumflex
        | '\u{0110}' | '\u{0111}' // D-stroke
        | '\u{00CA}' | '\u{00EA}' // E-circumflex
        | '\u{00D4}' | '\u{00F4}' // O-circumflex
        | '\u{01A0}' | '\u{01A1}' // O-horn
        | '\u{01AF}' | '\u{01B0}' // U-horn
        | '\u{1EA0}'
            ..='\u{1EF9}' // Vietnamese precomposed tone vowels
        | '\u{00C1}' | '\u{00E1}' | '\u{00C0}' | '\u{00E0}' | '\u{00C3}' | '\u{00E3}' // A acute/grave/tilde
        | '\u{00C9}' | '\u{00E9}' | '\u{00C8}' | '\u{00E8}' // E acute/grave
        | '\u{00CD}' | '\u{00ED}' | '\u{00CC}' | '\u{00EC}' | '\u{0128}' | '\u{0129}' // I acute/grave/tilde
        | '\u{00D3}' | '\u{00F3}' | '\u{00D2}' | '\u{00F2}' | '\u{00D5}' | '\u{00F5}' // O acute/grave/tilde
        | '\u{00DA}' | '\u{00FA}' | '\u{00D9}' | '\u{00F9}' | '\u{0168}' | '\u{0169}' // U acute/grave/tilde
        | '\u{00DD}' | '\u{00FD}' // Y acute
    )
}

fn find_markdown_vietnamese_lines(text: &str) -> Vec<usize> {
    let mut hits = Vec::new();
    for (idx, line) in text.lines().enumerate() {
        let scrubbed = line.replace("Muối", "");
        if scrubbed.chars().any(is_vietnamese_diacritic) {
            hits.push(idx + 1);
        }
    }
    hits
}

fn is_markdown_exempt_from_english(rel: &str) -> bool {
    rel == "README.md"
}

fn check_markdown_english(root: &Path, errors: &mut Vec<String>) -> Result<()> {
    let mut md_files = Vec::new();
    collect_files_by_ext(root, root, "md", &mut md_files)?;
    for rel in md_files {
        let norm = rel.replace('\\', "/");
        if is_markdown_exempt_from_english(&norm) {
            continue;
        }
        let text = fs::read_to_string(root.join(&rel))?;
        let lines = find_markdown_vietnamese_lines(&text);
        if !lines.is_empty() {
            let preview: Vec<String> = lines.iter().take(5).map(|n| n.to_string()).collect();
            errors.push(format!(
                "Vietnamese diacritics found in `{norm}` at line(s) {}",
                preview.join(", ")
            ));
        }
    }
    Ok(())
}

fn collect_rs_files(root: &Path, dir: &Path, out: &mut Vec<(usize, String)>) -> Result<()> {
    let mut paths = Vec::new();
    collect_files_by_ext(root, dir, "rs", &mut paths)?;
    for rel in paths {
        let text = fs::read_to_string(root.join(&rel))?;
        out.push((text.lines().count(), rel));
    }
    Ok(())
}

pub(crate) fn collect_files_by_ext(
    root: &Path,
    dir: &Path,
    ext: &str,
    out: &mut Vec<String>,
) -> Result<()> {
    for entry in fs::read_dir(dir).with_context(|| format!("read_dir {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if path.is_dir() {
            if matches!(
                name_str.as_ref(),
                ".git" | "target" | "dist" | "node_modules"
            ) {
                continue;
            }
            collect_files_by_ext(root, &path, ext, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(rel);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_loc_defaults_to_1000_and_accepts_override() {
        assert_eq!(parse_strict_loc(&[]).unwrap(), 1000);
        assert_eq!(
            parse_strict_loc(&["--strict-loc".into(), "800".into()]).unwrap(),
            800
        );
        assert!(parse_strict_loc(&["--strict-loc".into()]).is_err());
        assert!(parse_strict_loc(&["--strict-loc".into(), "abc".into()]).is_err());
    }

    #[test]
    fn dag_validation_accepts_valid_and_rejects_forbidden_edges() {
        let valid_ui = r#"
[package]
name = "zaly-ui"
version.workspace = true

[dependencies]
zaly-state.workspace = true
zalo-domain.workspace = true
zalo-content.workspace = true
zaly-assets.workspace = true
"#;
        let mut errs = Vec::new();
        check_manifest_dag("crates/zaly-ui", valid_ui, &mut errs);
        assert!(errs.is_empty(), "unexpected DAG errors: {errs:?}");

        let invalid_ui = r#"
[package]
name = "zaly-ui"

[dependencies]
zalo-engine.workspace = true
reqwest.workspace = true

[dev-dependencies]
rusqlite.workspace = true
"#;
        let mut errs = Vec::new();
        check_manifest_dag("crates/zaly-ui", invalid_ui, &mut errs);
        assert_eq!(errs.len(), 3, "expected 3 violations: {errs:?}");

        let invalid_proto = r#"
[package]
name = "zalo-protocol"

[dependencies]
zalo-domain.workspace = true

[dev-dependencies]
zalo-media.workspace = true
"#;
        let mut proto_errs = Vec::new();
        check_manifest_dag("crates/zalo-protocol", invalid_proto, &mut proto_errs);
        assert_eq!(proto_errs.len(), 1);
        assert!(proto_errs[0].contains("zalo-media"));

        let invalid_domain = r#"
[package]
name = "zalo-domain"

[target.'cfg(target_os = "linux")'.dependencies]
zaly-platform.workspace = true
"#;
        let mut dom_errs = Vec::new();
        check_manifest_dag("crates/zalo-domain", invalid_domain, &mut dom_errs);
        assert_eq!(dom_errs.len(), 1);
        assert!(dom_errs[0].contains("zaly-platform"));
    }

    #[test]
    fn dag_validation_parses_dependency_subtables_and_blocks_gpui_in_headless_crates() {
        let subtable_gpui = r#"
[package]
name = "zalo-engine"

[dependencies.gpui]
workspace = true

[dev-dependencies."gpui-component"]
version = "0.5"

[target.'cfg(target_os = "linux")'.dependencies.zaly-platform]
path = "../zaly-platform"

[dependencies.aliased_ui]
package = "zaly-ui"
path = "../zaly-ui"
"#;
        let mut errs = Vec::new();
        check_manifest_dag("crates/zalo-engine", subtable_gpui, &mut errs);
        assert_eq!(errs.len(), 4, "expected 4 violations: {errs:?}");
        assert!(errs.iter().any(|e| e.contains("gpui`")));
        assert!(errs.iter().any(|e| e.contains("gpui-component")));
        assert!(errs.iter().any(|e| e.contains("zaly-platform")));
        assert!(errs.iter().any(|e| e.contains("zaly-ui")));

        for headless in [
            "zalo-domain",
            "zaly-assets",
            "zalo-protocol",
            "zalo-content",
            "zalo-storage",
            "zalo-media",
            "zalo-rtc",
            "zalo-engine",
            "zaly-platform",
        ] {
            let manifest = format!(
                "[package]\nname = \"{headless}\"\n\n[dependencies]\ngpui.workspace = true\n"
            );
            let mut herrs = Vec::new();
            check_manifest_dag(&format!("crates/{headless}"), &manifest, &mut herrs);
            assert_eq!(
                herrs.len(),
                1,
                "expected gpui rejection for headless crate {headless}: {herrs:?}"
            );
        }

        let valid_ui = r#"
[package]
name = "zaly-ui"

[dependencies.gpui]
workspace = true

[dependencies."gpui-component"]
workspace = true
"#;
        let mut ui_errs = Vec::new();
        check_manifest_dag("crates/zaly-ui", valid_ui, &mut ui_errs);
        assert!(ui_errs.is_empty(), "unexpected UI errors: {ui_errs:?}");
    }

    #[test]
    fn suppression_check_flags_dead_code_unused_and_too_many_arguments() {
        let dead_attr = concat!("#[allow(dead_", "code)]");
        let args_attr = concat!("#[allow(clippy::too_many_", "arguments)]");
        let unused_imports_attr = concat!("#![allow(unused_", "imports)]");
        let unused_attr = concat!("#[allow(", "unused)]");
        let sample = format!(
            "// {dead_attr} in comment is ignored\n{dead_attr}\nfn foo() {{}}\n{args_attr}\nfn bar() {{}}\n{unused_imports_attr}\n{unused_attr}\nfn baz() {{}}\n"
        );
        let mut errs = Vec::new();
        check_file_suppressions("crates/example/src/lib.rs", &sample, &mut errs);
        assert_eq!(errs.len(), 4, "expected 4 suppression errors: {errs:?}");
    }

    #[test]
    fn markdown_vietnamese_check_allows_brand_and_exempts_root_readme_only() {
        assert!(is_markdown_exempt_from_english("README.md"));
        assert!(!is_markdown_exempt_from_english("README.en.md"));
        assert!(!is_markdown_exempt_from_english("docs/README.md"));
        assert!(!is_markdown_exempt_from_english("TOS.md"));

        let ok = "# Zaly\n\nBuilt with love by Muối.\n";
        assert!(find_markdown_vietnamese_lines(ok).is_empty());

        let bad = "# Zaly\n\nBuilt by Muối.\nĐây là tiếng Việt.\n";
        assert_eq!(find_markdown_vietnamese_lines(bad), vec![4]);
    }
}
