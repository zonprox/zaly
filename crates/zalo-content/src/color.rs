//! Pure hex and CSS color parsing & sanitization helpers.
//!
//! Unifies color normalization across RTF/ZStyle cards, theme badges,
//! conversation label dots, and gradient extraction without GPUI dependencies.

/// Validate and normalize a 3- or 6-character hex color (`rrggbb`, `#rrggbb`, `rgb`, `#rgb`)
/// into lowercase `#rrggbb`.
pub fn sanitize_hex_color(raw: &str) -> Option<String> {
    let s = raw.trim().trim_start_matches('#');
    if s.len() == 6 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!("#{}", s.to_ascii_lowercase()));
    }
    if s.len() == 3 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        let mut out = String::with_capacity(7);
        out.push('#');
        for c in s.chars() {
            let lc = c.to_ascii_lowercase();
            out.push(lc);
            out.push(lc);
        }
        return Some(out);
    }
    None
}

/// Parse a 3- or 6-character hex color (`#rrggbb`, `rrggbb`, `#rgb`, `rgb`) into a 24-bit `0xRRGGBB` value.
pub fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let normalized = sanitize_hex_color(raw)?;
    u32::from_str_radix(&normalized[1..], 16).ok()
}

/// Sanitize a color or gradient value for ZStyle card backgrounds.
///
/// Only allows `#hex`, `rgb(...)`, `rgba(...)`, `linear-gradient(...)`, or `radial-gradient(...)`
/// with safe characters — strictly rejecting `url(`, `expression`, `;`, and `<`.
pub fn sanitize_bg_css(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 240 {
        return None;
    }
    let low = t.to_ascii_lowercase();
    if low.contains("url(") || low.contains("expression") || low.contains(';') || low.contains('<')
    {
        return None;
    }
    if let Some(hex) = sanitize_hex_color(t) {
        return Some(hex);
    }
    if (low.starts_with("linear-gradient(")
        || low.starts_with("radial-gradient(")
        || low.starts_with("rgb(")
        || low.starts_with("rgba("))
        && t.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '(' | ')' | ',' | '.' | '%' | '#' | ' ' | '-' | '+')
        })
    {
        return Some(t.to_string());
    }
    None
}

/// Extract the first `#hex` color from a solid hex color or safe CSS gradient string as `0xRRGGBB`.
pub fn extract_first_hex_rgb(bg: &str) -> Option<u32> {
    if let Some(c) = parse_hex_rgb(bg) {
        return Some(c);
    }
    let bytes = bg.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'#' {
            if let Some(hex7) = bytes.get(i..i + 7)
                && hex7[1..].iter().all(u8::is_ascii_hexdigit)
                && bytes.get(i + 7).is_none_or(|b| !b.is_ascii_alphanumeric())
                && let Ok(s) = std::str::from_utf8(hex7)
                && let Some(c) = parse_hex_rgb(s)
            {
                return Some(c);
            }
            if let Some(hex4) = bytes.get(i..i + 4)
                && hex4[1..].iter().all(u8::is_ascii_hexdigit)
                && bytes.get(i + 4).is_none_or(|b| !b.is_ascii_alphanumeric())
                && let Ok(s) = std::str::from_utf8(hex4)
                && let Some(c) = parse_hex_rgb(s)
            {
                return Some(c);
            }
        }
    }
    None
}

/// Extract `#hex` color stops from a `linear-gradient(...)` CSS string as `0xRRGGBB` values.
pub fn extract_linear_gradient_rgb_stops(bg: &str) -> Option<Vec<u32>> {
    let low = bg.to_ascii_lowercase();
    if !low.starts_with("linear-gradient(") {
        return None;
    }
    let mut colors = Vec::new();
    for tok in bg.split(['(', ')', ',', ' ']) {
        let t = tok.trim();
        if t.starts_with('#')
            && let Some(c) = parse_hex_rgb(t)
        {
            colors.push(c);
        }
    }
    if colors.len() >= 2 {
        Some(colors)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_and_parse_hex_colors() {
        assert_eq!(sanitize_hex_color("DB342E").as_deref(), Some("#db342e"));
        assert_eq!(sanitize_hex_color(" #f0a ").as_deref(), Some("#ff00aa"));
        assert_eq!(sanitize_hex_color("#xyz"), None);
        assert_eq!(parse_hex_rgb("#0b7cff"), Some(0x0b7cff));
        assert_eq!(parse_hex_rgb("abc"), Some(0xaabbcc));
        assert_eq!(parse_hex_rgb(""), None);
    }

    #[test]
    fn sanitize_bg_css_allows_safe_gradients_and_blocks_injection() {
        assert_eq!(
            sanitize_bg_css("linear-gradient(135deg, #0b7cff 0%, #7c3aed 100%)").as_deref(),
            Some("linear-gradient(135deg, #0b7cff 0%, #7c3aed 100%)")
        );
        assert_eq!(sanitize_bg_css("#fff").as_deref(), Some("#ffffff"));
        assert!(sanitize_bg_css("url(javascript:alert(1))").is_none());
        assert!(sanitize_bg_css("#fff; position:fixed").is_none());
        assert!(sanitize_bg_css("expression(alert(1))").is_none());
    }

    #[test]
    fn extract_gradient_stops_and_first_hex() {
        let grad = "linear-gradient(135deg, #0b7cff 0%, #7c3aed 100%)";
        assert_eq!(extract_first_hex_rgb(grad), Some(0x0b7cff));
        assert_eq!(
            extract_linear_gradient_rgb_stops(grad),
            Some(vec![0x0b7cff, 0x7c3aed])
        );
        assert_eq!(extract_linear_gradient_rgb_stops("#0b7cff"), None);
    }

    #[test]
    fn extract_first_hex_rgb_handles_multibyte_utf8_without_panic() {
        assert_eq!(extract_first_hex_rgb("#12é"), None);
        assert_eq!(extract_first_hex_rgb("#12345é"), None);
        assert_eq!(extract_first_hex_rgb("é#0f0é"), Some(0x00ff00));
        assert_eq!(extract_first_hex_rgb("é#112233é"), Some(0x112233));
    }
}
