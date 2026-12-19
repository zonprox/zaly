//! FlatBuffers ZInstant payload extraction and gzip decompression helpers.

use std::collections::HashSet;

use super::model::{collapse_ws, is_static_asset_url, sanitize_url, sanitize_zinstant_url};

const MAX_FLATBUF_STRINGS: usize = 512;

/// Detect binary or corrupted ZInstant response bodies.
pub fn is_corrupt_binary_body(body: &str) -> bool {
    if body.is_empty() || body.starts_with('\u{1f}') || body.contains('\0') {
        return true;
    }
    let bad = body
        .chars()
        .take(128)
        .filter(|&c| c == '\u{FFFD}' || (c < ' ' && !matches!(c, '\n' | '\r' | '\t')))
        .count();
    bad > 4
}

fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn is_internal_flatbuf_token(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 3 {
        return true;
    }
    let low = t.to_ascii_lowercase();
    if low.starts_with("oa_event_")
        || low.starts_with("__zinstant__")
        || low.starts_with("templateid=")
        || low.starts_with("action.")
        || low.starts_with("zalo.")
        || low.starts_with("com.")
        || low.starts_with("[ \"")
        || low.starts_with("[\"")
        || low.starts_with("[{")
        || low.starts_with("const ")
        || low.starts_with("let ")
        || low.starts_with("var ")
        || low.starts_with("function ")
        || low.starts_with("return ")
        || low.contains(" = \"")
        || low.contains(" = '")
        || t.ends_with(';')
        || (t.starts_with('{') && t.ends_with('}'))
        || (t.starts_with('[') && t.ends_with(']'))
        || low == "thông tin tham khảo"
        || low == "chất lượng không khí:"
    {
        return true;
    }
    if t.chars().count() <= 3 && !t.chars().any(|c| c.is_alphabetic()) {
        return true;
    }
    if !t.contains(' ')
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '='))
    {
        return true;
    }
    false
}

/// Extract UTF-8 text, banner images, sub-items, and CTA links from binary FlatBuffers ZInstant payloads
/// into clean HTML for `parse_zinstant_html`.
pub(crate) fn extract_flatbuffers_zinstant_html(raw: &[u8]) -> Option<String> {
    if raw.len() < 16 {
        return None;
    }
    let mut strings: Vec<String> = Vec::new();
    let mut seen_strings: HashSet<String> = HashSet::new();
    let mut i = 0usize;
    while i + 8 <= raw.len() && strings.len() < MAX_FLATBUF_STRINGS {
        let len = u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]) as usize;
        if (4..=1024).contains(&len) && i + 4 + len < raw.len() && raw[i + 4 + len] == 0 {
            let slice = &raw[i + 4..i + 4 + len];
            if let Ok(s) = std::str::from_utf8(slice) {
                let clean = collapse_ws(s);
                let ctrl = clean
                    .chars()
                    .filter(|c| c.is_control() && !c.is_whitespace())
                    .count();
                if ctrl == 0 && !clean.is_empty() && seen_strings.insert(clean.clone()) {
                    strings.push(clean);
                }
                i = (i + 4 + len + 4) & !3;
                continue;
            }
        }
        i += 4;
    }
    if strings.is_empty() {
        return None;
    }

    let is_image_url = |u: &str| -> bool {
        let low = u.to_ascii_lowercase();
        low.ends_with(".png")
            || low.ends_with(".jpg")
            || low.ends_with(".jpeg")
            || low.ends_with(".webp")
            || low.contains("/upload/media/")
            || low.contains("photo-baomoi")
            || low.contains("zcast-photo")
            || low.contains("photo-resize-zmp3")
    };
    let is_internal_img = |u: &str| -> bool {
        let low = u.to_ascii_lowercase();
        low.contains("icon_")
            || low.contains("icn_")
            || low.contains("chat_tip_icon_")
            || low.contains("bggradient")
            || low.contains("gradient")
    };

    let mut used = vec![false; strings.len()];
    let mut sub_items: Vec<(String, String, String)> = Vec::new();
    let mut idx = 0usize;
    while idx + 2 < strings.len() {
        let a = &strings[idx];
        let b = &strings[idx + 1];
        let c = &strings[idx + 2];
        if sanitize_url(a).is_none()
            && !is_internal_flatbuf_token(a)
            && a.chars().any(|ch| ch.is_alphabetic())
            && let (Some(u1), Some(u2)) = (sanitize_url(b), sanitize_url(c))
            && is_image_url(&u1)
            && !is_image_url(&u2)
            && !is_static_asset_url(&u2)
            && !is_internal_img(&u1)
        {
            sub_items.push((a.clone(), u1, u2));
            used[idx] = true;
            used[idx + 1] = true;
            used[idx + 2] = true;
            idx += 3;
            continue;
        }
        idx += 1;
    }

    let mut banner: Option<String> = None;
    let mut cta_url: Option<String> = None;
    let mut texts: Vec<String> = Vec::new();
    for (k, s) in strings.iter().enumerate() {
        if used[k] {
            continue;
        }
        if let Some(u) = sanitize_url(s) {
            if is_image_url(&u) {
                if !is_internal_img(&u) && banner.is_none() {
                    banner = Some(u);
                }
            } else if !is_static_asset_url(&u) && cta_url.is_none() {
                cta_url = Some(u);
            }
            continue;
        }
        if !is_internal_flatbuf_token(s) && s.chars().any(|c| c.is_alphabetic()) {
            texts.push(s.clone());
        }
    }

    if banner.is_none() && cta_url.is_none() && texts.is_empty() && sub_items.is_empty() {
        return None;
    }

    texts.reverse();
    let mut cta_label: Option<String> = None;
    let mut body_lines: Vec<String> = Vec::new();
    for t in texts {
        if cta_url.is_some() && cta_label.is_none() && t.chars().count() <= 36 {
            cta_label = Some(t);
        } else {
            body_lines.push(t);
        }
    }

    let mut html = String::from("<div>");
    if let Some(b) = banner {
        html.push_str(&format!("<img src=\"{}\" alt=\"\"/>", escape_html_text(&b)));
    }
    if let Some((first, rest)) = body_lines.split_first() {
        html.push_str(&format!("<h3>{}</h3>", escape_html_text(first)));
        for line in rest {
            html.push_str(&format!("<p>{}</p>", escape_html_text(line)));
        }
    }
    for (title, _thumb, link) in sub_items {
        html.push_str(&format!(
            "<p><a href=\"{}\">{}</a></p>",
            escape_html_text(&link),
            escape_html_text(&title)
        ));
    }
    if let Some(u) = cta_url {
        let lbl = cta_label.unwrap_or_else(|| "Xem chi tiết".to_string());
        html.push_str(&format!(
            "<a class=\"btn\" href=\"{}\">{}</a>",
            escape_html_text(&u),
            escape_html_text(&lbl)
        ));
    }
    html.push_str("</div>");
    Some(html)
}

const MAX_ZINSTANT_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;

/// Decompress gzipped ZInstant payloads and decode UTF-8 or FlatBuffers fallback HTML.
pub fn decode_zinstant_bytes(bytes: &[u8]) -> Result<String, String> {
    use std::io::Read;
    let raw: Vec<u8> = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut dec =
            flate2::read::GzDecoder::new(bytes).take((MAX_ZINSTANT_DECOMPRESSED_BYTES + 1) as u64);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)
            .map_err(|e| format!("gzip decompression failed: {e}"))?;
        if out.len() > MAX_ZINSTANT_DECOMPRESSED_BYTES {
            return Err("gzip payload exceeds maximum decompressed size".to_string());
        }
        out
    } else {
        if bytes.len() > MAX_ZINSTANT_DECOMPRESSED_BYTES {
            return Err("ZInstant payload exceeds maximum size".to_string());
        }
        bytes.to_vec()
    };
    let text = String::from_utf8_lossy(&raw).to_string();
    if is_corrupt_binary_body(&text) {
        if let Some(html) = extract_flatbuffers_zinstant_html(&raw) {
            return Ok(html);
        }
        return Err("binary FlatBuffers template has no readable content".to_string());
    }
    Ok(text)
}

/// Candidate fetch URLs for ZInstant templates (prefers `?data=html` variant first).
///
/// Returns an empty list if `url` is not a trusted HTTPS Zalo/ZInstant URL.
pub fn zinstant_candidate_urls(url: &str) -> Vec<String> {
    let Some(clean) = sanitize_zinstant_url(url) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let lower = clean.to_ascii_lowercase();
    let looks_zinst =
        lower.contains("zinst") || lower.contains(".zadn.vn") || lower.contains("zaloapp.com");
    if looks_zinst && !lower.contains("data=html") {
        let sep = if clean.contains('?') { '&' } else { '?' };
        out.push(format!("{clean}{sep}data=html"));
    }
    out.push(clean);
    out
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn decode_zinstant_bytes_rejects_gzip_bomb() {
        use std::io::Write as _;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&vec![b'A'; MAX_ZINSTANT_DECOMPRESSED_BYTES + 1024])
            .unwrap();
        let gz = enc.finish().unwrap();
        let err = decode_zinstant_bytes(&gz).unwrap_err();
        assert!(err.contains("exceeds maximum"), "unexpected err: {err}");
    }

    #[test]
    fn zinstant_candidate_urls_rejects_untrusted_hosts_and_http() {
        assert!(zinstant_candidate_urls("http://zinst-stc.zadn.vn/tpl").is_empty());
        assert!(zinstant_candidate_urls("https://evil.example.com/tpl").is_empty());
        assert!(zinstant_candidate_urls("https://user@zinst-stc.zadn.vn/tpl").is_empty());
        assert!(zinstant_candidate_urls("https://zinst-stc.zadn.vn.evil.com/tpl").is_empty());
        let cands = zinstant_candidate_urls("https://zinst-stc.zadn.vn/static/4e/16321/sample");
        assert_eq!(
            cands,
            vec![
                "https://zinst-stc.zadn.vn/static/4e/16321/sample?data=html".to_string(),
                "https://zinst-stc.zadn.vn/static/4e/16321/sample".to_string(),
            ]
        );
    }
}
