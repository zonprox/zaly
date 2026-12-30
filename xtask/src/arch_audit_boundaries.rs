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

use crate::arch_audit;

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
            check_ui_typography_hygiene(&norm, &text, errors);
            check_ui_token_hygiene(&norm, &text, errors);
        }
        if is_typed_crate {
            check_typed_public_boundary(&norm, &text, errors);
        }
    }
    Ok(())
}

/// Enforce clean-room documentation hygiene across all `.md` files (zero external client
/// or studio-site references).
pub(crate) fn check_markdown_clean_room(root: &Path, errors: &mut Vec<String>) -> Result<()> {
    let mut md_files = Vec::new();
    arch_audit::collect_files_by_ext(root, root, "md", &mut md_files)?;
    for rel in md_files {
        let norm = rel.replace('\\', "/");
        let text = fs::read_to_string(root.join(&rel))?;
        let hits = find_markdown_forbidden_terms(&text);
        if !hits.is_empty() {
            let preview: Vec<String> = hits
                .iter()
                .take(5)
                .map(|(line, term)| format!("line {line} (`{term}`)"))
                .collect();
            errors.push(format!(
                "clean-room `.md` violation in `{norm}`: {}",
                preview.join(", ")
            ));
        }
    }
    Ok(())
}

pub(crate) fn find_markdown_forbidden_terms(text: &str) -> Vec<(usize, &'static str)> {
    const FORBIDDEN_MD_TERMS: &[&str] = &[
        concat!("zep", "lao"),
        concat!("ctdoz", "lite"),
        concat!("muoi", ".net"),
    ];
    let mut hits = Vec::new();
    for (idx, raw) in text.lines().enumerate() {
        let low = raw.to_ascii_lowercase();
        for term in FORBIDDEN_MD_TERMS {
            if low.contains(term) {
                hits.push((idx + 1, *term));
            }
        }
    }
    hits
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

/// UI-05: Enforce integer `TypeScale` tokens (`pal.fs(TypeScale::*)`) across `zaly-ui`.
pub(crate) fn check_ui_typography_hygiene(rel: &str, text: &str, errors: &mut Vec<String>) {
    if is_test_source(rel) {
        return;
    }
    let is_tokens = rel == "crates/zaly-ui/src/design/tokens.rs";
    let mut in_typescale_impl = false;
    let mut brace_depth: i32 = 0;

    for (idx, raw) in non_test_lines(text) {
        let trimmed = raw.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();

        if !in_typescale_impl && compact.starts_with("implTypeScale{") {
            in_typescale_impl = true;
            brace_depth = 0;
        }

        if !is_tokens && compact.contains(".text_size(px(") {
            errors.push(format!(
                "UI-05 violation: raw `.text_size(px(...)` at `{rel}:{idx}` (use `pal.fs(TypeScale::*)`)"
            ));
        }

        let has_fractional_call = extract_call_args(&compact, ".text_size(")
            .into_iter()
            .chain(extract_call_args(&compact, "pal.fs("))
            .any(has_fractional_half_literal);
        let has_fractional_const = in_typescale_impl
            && compact.contains("const")
            && compact.contains('=')
            && has_fractional_half_literal(&compact);

        if has_fractional_call || has_fractional_const {
            errors.push(format!(
                "UI-05 violation: fractional `.5` font size at `{rel}:{idx}` (use integer `TypeScale::*` tokens)"
            ));
        }

        if in_typescale_impl {
            for ch in compact.chars() {
                match ch {
                    '{' => brace_depth += 1,
                    '}' => {
                        brace_depth -= 1;
                        if brace_depth <= 0 {
                            in_typescale_impl = false;
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// UI-12: Enforce concentric `Radius::*`, `Elevation::*`, and semantic `Palette` colors across `zaly-ui`.
pub(crate) fn check_ui_token_hygiene(rel: &str, text: &str, errors: &mut Vec<String>) {
    if is_test_source(rel) {
        return;
    }
    let is_tokens = rel == "crates/zaly-ui/src/design/tokens.rs";
    let is_theme = rel == "crates/zaly-ui/src/design/theme.rs";

    for (idx, raw) in non_test_lines(text) {
        let trimmed = raw.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();

        if !is_tokens {
            if has_raw_numeric_rounded(&compact) {
                errors.push(format!(
                    "UI-12 violation: raw numeric `.rounded*(px(<digits>))` at `{rel}:{idx}` (use `Radius::*` tokens)"
                ));
            }
            if has_struct_literal(&compact, "BoxShadow") {
                errors.push(format!(
                    "UI-12 violation: raw `BoxShadow {{` literal at `{rel}:{idx}` (use `Elevation::*` helpers)"
                ));
            }
        }

        if !is_theme {
            for (fn_name, arg_prefix, label) in [
                ("hex", "0x", "hex(0x...)"),
                ("rgb", "0x", "rgb(0x...)"),
                ("rgba", "0x", "rgba(0x...)"),
                ("hsla", "", "hsla(...)"),
            ] {
                if has_call_with_arg_prefix(&compact, fn_name, arg_prefix) {
                    errors.push(format!(
                        "UI-12 violation: hardcoded `{label}` color literal at `{rel}:{idx}` (define semantic colors in `Palette`)"
                    ));
                }
            }
        }
    }
}

fn is_test_source(rel: &str) -> bool {
    rel.contains("/tests/")
        || rel.ends_with("/tests.rs")
        || rel.ends_with("_tests.rs")
        || rel.ends_with("testutil.rs")
}

fn extract_call_args<'a>(compact: &'a str, call_prefix: &str) -> Vec<&'a str> {
    let mut args = Vec::new();
    let mut offset = 0;
    while let Some(pos) = compact[offset..].find(call_prefix) {
        let arg_start = offset + pos + call_prefix.len();
        let mut depth = 1usize;
        let mut end = compact.len();
        for (rel_idx, ch) in compact[arg_start..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = arg_start + rel_idx;
                        break;
                    }
                }
                _ => {}
            }
        }
        args.push(&compact[arg_start..end]);
        offset = end.min(compact.len());
    }
    args
}

fn has_fractional_half_literal(s: &str) -> bool {
    let bytes = s.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == b'.' && bytes[i - 1].is_ascii_digit() && bytes[i + 1] == b'5' {
            let after = bytes.get(i + 2).copied();
            if after.is_none_or(|b| !b.is_ascii_digit()) {
                return true;
            }
        }
    }
    false
}

fn has_raw_numeric_rounded(compact: &str) -> bool {
    const ROUNDED_CALLS: &[&str] = &[
        ".rounded(px(",
        ".rounded_t(px(",
        ".rounded_b(px(",
        ".rounded_l(px(",
        ".rounded_r(px(",
        ".rounded_tl(px(",
        ".rounded_tr(px(",
        ".rounded_bl(px(",
        ".rounded_br(px(",
    ];
    for pat in ROUNDED_CALLS {
        let mut offset = 0;
        while let Some(pos) = compact[offset..].find(pat) {
            let after = &compact[offset + pos + pat.len()..];
            if after.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                return true;
            }
            offset += pos + pat.len();
        }
    }
    false
}

fn has_struct_literal(compact: &str, name: &str) -> bool {
    let pat = format!("{name}{{");
    let bytes = compact.as_bytes();
    let mut offset = 0;
    while let Some(pos) = compact[offset..].find(&pat) {
        let start = offset + pos;
        let before_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        if before_ok {
            return true;
        }
        offset = start + pat.len();
    }
    false
}

fn has_call_with_arg_prefix(compact: &str, fn_name: &str, arg_prefix: &str) -> bool {
    let pat = format!("{fn_name}({arg_prefix}");
    let bytes = compact.as_bytes();
    let mut offset = 0;
    while let Some(pos) = compact[offset..].find(&pat) {
        let start = offset + pos;
        let before_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        if before_ok {
            return true;
        }
        offset = start + pat.len();
    }
    false
}

pub(crate) fn check_typed_public_boundary(rel: &str, text: &str, errors: &mut Vec<String>) {
    if is_test_source(rel) {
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

    #[test]
    fn markdown_clean_room_guard_flags_forbidden_external_terms() {
        let clean = "# Zaly\n\nIndependent Rust + GPUI desktop client.\n";
        assert!(find_markdown_forbidden_terms(clean).is_empty());

        let t1 = concat!("Zep", "lao");
        let t2 = concat!("ctdoz", "lite");
        let t3 = concat!("https://muoi", ".net");
        let dirty = format!("Line 1\n{t1}\n{t2}\n{t3}\n");
        let hits = find_markdown_forbidden_terms(&dirty);
        assert_eq!(hits.len(), 3, "expected 3 clean-room hits: {hits:?}");
        assert_eq!(hits[0].0, 2);
        assert_eq!(hits[1].0, 3);
        assert_eq!(hits[2].0, 4);
    }

    #[test]
    fn ui05_typography_hygiene_flags_raw_text_size_px_and_fractional_half_sizes() {
        let valid_view = r#"
pub fn label(pal: &Palette) {
    let _ = div().text_size(pal.fs(TypeScale::BODY));
}

#[cfg(test)]
mod tests {
    pub fn test_allowed() {
        let _ = div().text_size(px(12.5));
    }
}
"#;
        let mut ok_errs = Vec::new();
        check_ui_typography_hygiene(
            "crates/zaly-ui/src/features/chat/view.rs",
            valid_view,
            &mut ok_errs,
        );
        assert!(ok_errs.is_empty(), "unexpected UI-05 errors: {ok_errs:?}");

        let invalid_view = r#"
pub fn bad_view(pal: &Palette) {
    let _ = div().text_size(px(13.0));
    let _ = div().text_size(pal.fs(12.5));
    let _ = pal.fs(13.5);
}
"#;
        let mut bad_errs = Vec::new();
        check_ui_typography_hygiene(
            "crates/zaly-ui/src/features/chat/view.rs",
            invalid_view,
            &mut bad_errs,
        );
        assert_eq!(bad_errs.len(), 3, "expected 3 UI-05 errors: {bad_errs:?}");

        let bad_tokens = r#"
pub struct TypeScale;
impl TypeScale {
    pub const BODY: f32 = 13.0;
    pub const BAD: f32 = 12.5;
}
"#;
        let mut tok_errs = Vec::new();
        check_ui_typography_hygiene(
            "crates/zaly-ui/src/design/tokens.rs",
            bad_tokens,
            &mut tok_errs,
        );
        assert_eq!(
            tok_errs.len(),
            1,
            "expected 1 TypeScale .5 error: {tok_errs:?}"
        );
    }

    #[test]
    fn ui12_token_hygiene_flags_raw_radii_box_shadow_and_colors_outside_design_sources() {
        let valid_view = r#"
pub fn card(pal: &Palette) {
    let _ = div()
        .rounded(px(Radius::MD))
        .rounded_tl(px(Radius::PANEL))
        .rounded_full()
        .shadow(Elevation::popover(pal.is_dark))
        .bg(pal.bg)
        .text_color(hex(dynamic_rgb));
}
"#;
        let mut ok_errs = Vec::new();
        check_ui_token_hygiene(
            "crates/zaly-ui/src/features/chat/card.rs",
            valid_view,
            &mut ok_errs,
        );
        assert!(ok_errs.is_empty(), "unexpected UI-12 errors: {ok_errs:?}");

        let tokens_src = r#"
pub fn shadow_ok() -> BoxShadow {
    BoxShadow { color: pal_color }
}
"#;
        let mut tok_errs = Vec::new();
        check_ui_token_hygiene(
            "crates/zaly-ui/src/design/tokens.rs",
            tokens_src,
            &mut tok_errs,
        );
        assert!(
            tok_errs.is_empty(),
            "BoxShadow allowed in tokens.rs: {tok_errs:?}"
        );

        let theme_src = r#"
pub fn theme_colors() {
    let _ = (hex(0xffffff), gpui::rgb(0x111113), gpui::rgba(0x111113ff), hsla(0.0, 0.0, 0.0, 1.0));
}
"#;
        let mut theme_errs = Vec::new();
        check_ui_token_hygiene(
            "crates/zaly-ui/src/design/theme.rs",
            theme_src,
            &mut theme_errs,
        );
        assert!(
            theme_errs.is_empty(),
            "color literals allowed in theme.rs: {theme_errs:?}"
        );

        let mut test_file_errs = Vec::new();
        check_ui_token_hygiene(
            "crates/zaly-ui/src/design/theme_tests.rs",
            theme_src,
            &mut test_file_errs,
        );
        assert!(
            test_file_errs.is_empty(),
            "color literals allowed in theme_tests.rs: {test_file_errs:?}"
        );

        let invalid_view = r#"
pub fn bad_card() {
    let _ = div().rounded(px(8.0));
    let _ = div().rounded_tr(px(12.0));
    let _ = BoxShadow { color: pal_color };
    let _ = hex(0xffffff);
    let _ = gpui::rgb(0x111113);
    let _ = gpui::rgba(0x111113ff);
    let _ = hsla(0.0, 0.0, 0.0, 1.0);
}
"#;
        let mut bad_errs = Vec::new();
        check_ui_token_hygiene(
            "crates/zaly-ui/src/features/chat/card.rs",
            invalid_view,
            &mut bad_errs,
        );
        assert_eq!(bad_errs.len(), 7, "expected 7 UI-12 errors: {bad_errs:?}");
    }
}
