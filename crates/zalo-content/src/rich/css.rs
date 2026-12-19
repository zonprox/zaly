//! Minimal CSS rule scanner for extracting light and dark ZInstant banner URLs.

use super::html_dom::{HN, collapse_ws_ref};
use super::model::sanitize_url;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CssUrl {
    pub selector: String,
    pub prop: String,
    pub url: String,
}

const MAX_CSS_DEPTH: usize = 32;
const MAX_CSS_URLS: usize = 128;

/// Scan `selector { ... }` (including `@media` / `@supports`) for `content: url(...)`
/// and `background(-image): url(...)`.
pub(crate) fn collect_css_urls(css: &str, out: &mut Vec<CssUrl>) {
    let src = strip_css_comments(css);
    collect_css_urls_inner(&src, out, 0);
}

fn collect_css_urls_inner(src: &str, out: &mut Vec<CssUrl>, depth: usize) {
    if depth >= MAX_CSS_DEPTH || out.len() >= MAX_CSS_URLS {
        return;
    }
    let b = src.as_bytes();
    let mut i = 0usize;
    let mut sel_start = 0usize;
    while i < b.len() && out.len() < MAX_CSS_URLS {
        if b[i] == b'{' {
            let selector = collapse_ws_ref(&src[sel_start..i]);
            let mut depth_brace = 1usize;
            let mut j = i + 1;
            while j < b.len() {
                match b[j] {
                    b'{' => depth_brace += 1,
                    b'}' => {
                        depth_brace -= 1;
                        if depth_brace == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                j += 1;
            }
            let body = &src[i + 1..j.min(b.len())];
            if selector.starts_with("@media") || selector.starts_with("@supports") {
                collect_css_urls_inner(body, out, depth + 1);
            } else if !selector.starts_with('@') {
                for decl in body.split(';') {
                    if out.len() >= MAX_CSS_URLS {
                        break;
                    }
                    let Some((prop, value)) = decl.split_once(':') else {
                        continue;
                    };
                    let prop = prop.trim().to_ascii_lowercase();
                    if !matches!(prop.as_str(), "content" | "background" | "background-image") {
                        continue;
                    }
                    if let Some(u) = css_url_token(value) {
                        out.push(CssUrl {
                            selector: selector.clone(),
                            prop,
                            url: u,
                        });
                    }
                }
            }
            i = j + 1;
            sel_start = i;
        } else {
            i += 1;
        }
    }
}

pub(crate) fn collect_css_all(nodes: &[HN], out: &mut Vec<CssUrl>) {
    for n in nodes {
        if let HN::El(el) = n {
            if el.tag == "style" {
                collect_css_urls(&el.raw, out);
            }
            if let Some(style) = el.attr("style") {
                let sel = el
                    .attr("class")
                    .filter(|c| !c.trim().is_empty())
                    .unwrap_or(".inline");
                collect_css_urls(&format!("{sel}{{{style}}}"), out);
            }
            if el.tag == "zinstant-attr-theme" {
                continue;
            }
            collect_css_all(&el.kids, out);
        }
    }
}

fn strip_css_comments(css: &str) -> String {
    let mut out = String::with_capacity(css.len());
    let mut rest = css;
    while let Some(p) = rest.find("/*") {
        out.push_str(&rest[..p]);
        match rest[p..].find("*/") {
            Some(end) => rest = &rest[p + end + 2..],
            None => rest = "",
        }
    }
    out.push_str(rest);
    out
}

fn css_url_token(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let at = lower.find("url(")?;
    let rest = &value[at + 4..];
    let close = rest.find(')')?;
    let inner = rest[..close]
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .trim();
    sanitize_url(inner)
}

fn selector_is_dark(sel: &str) -> bool {
    sel.to_ascii_lowercase().contains("dark")
}

/// Select light/dark banner: `content:` takes precedence over `background:`.
pub(crate) fn pick_banners(urls: &[CssUrl]) -> (String, Option<String>) {
    let raster = |u: &str| {
        let l = u.to_ascii_lowercase();
        [".jpg", ".jpeg", ".png", ".webp"]
            .iter()
            .any(|ext| l.contains(&format!("{ext}?")) || l.ends_with(ext))
    };
    let mut light_content: Option<String> = None;
    let mut light_bg: Option<String> = None;
    let mut dark = None;
    for rule in urls {
        if selector_is_dark(&rule.selector) {
            if dark.is_none() {
                dark = Some(rule.url.clone());
            }
            continue;
        }
        if rule.prop == "content" {
            if light_content.is_none() {
                light_content = Some(rule.url.clone());
            }
        } else if light_bg.is_none() && raster(&rule.url) {
            light_bg = Some(rule.url.clone());
        }
    }
    (light_content.or(light_bg).unwrap_or_default(), dark)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deeply_nested_media_rules_stop_at_depth_cap_without_stack_overflow() {
        let mut css = "@media all {".repeat(4_000);
        css.push_str(".banner { content: url(https://cdn.zadn.vn/deep.png); }");
        css.push_str(&"}".repeat(4_000));
        let mut out = Vec::new();
        collect_css_urls(&css, &mut out);
        assert!(out.is_empty());

        let ok = "@media all { .a { content: url(https://cdn.zadn.vn/ok.png); } }";
        collect_css_urls(ok, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].url, "https://cdn.zadn.vn/ok.png");
    }
}
