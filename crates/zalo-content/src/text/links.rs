//! URL extraction, Meet/Zavi link detection, and long-URL wrap chunking.

/// Segment produced by splitting message text into plain runs and HTTP(S) URLs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextLinkPart<'a> {
    Plain(&'a str),
    Url(&'a str),
}

fn is_url_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '<' | '>' | '"' | '\'' | '`' | '{' | '}' | '|')
}

/// Split text into plain segments and `http://` / `https://` links.
///
/// Strips trailing sentence punctuation (`.,;:!?`) while preserving balanced parentheses in URLs.
pub fn split_urls(text: &str) -> Vec<TextLinkPart<'_>> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = 0usize;
    let bytes = text.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let rest = &text[i..];
        let is_http = rest.starts_with("https://") || rest.starts_with("http://");
        if is_http {
            let prefix_len = if rest.starts_with("https://") { 8 } else { 7 };
            let mut end = i + prefix_len;
            for (rel, ch) in text[end..].char_indices() {
                if !is_url_char(ch) {
                    break;
                }
                end = i + prefix_len + rel + ch.len_utf8();
            }

            let candidate = &text[i..end];
            let mut open_parens = 0usize;
            let mut close_parens = 0usize;
            let mut open_brackets = 0usize;
            let mut close_brackets = 0usize;
            for ch in candidate.chars() {
                match ch {
                    '(' => open_parens += 1,
                    ')' => close_parens += 1,
                    '[' => open_brackets += 1,
                    ']' => close_brackets += 1,
                    _ => {}
                }
            }

            let mut trimmed_end = end;
            while trimmed_end > i + prefix_len {
                let Some(last_ch) = text[..trimmed_end].chars().next_back() else {
                    break;
                };
                let strip = match last_ch {
                    '.' | ',' | ';' | ':' | '!' | '?' => true,
                    ')' if close_parens > open_parens => {
                        close_parens -= 1;
                        true
                    }
                    ']' if close_brackets > open_brackets => {
                        close_brackets -= 1;
                        true
                    }
                    _ => false,
                };
                if strip {
                    trimmed_end -= last_ch.len_utf8();
                } else {
                    break;
                }
            }

            if trimmed_end > i + prefix_len {
                if i > cursor {
                    out.push(TextLinkPart::Plain(&text[cursor..i]));
                }
                out.push(TextLinkPart::Url(&text[i..trimmed_end]));
                cursor = trimmed_end;
                i = trimmed_end;
                continue;
            }
        }
        let step = rest.chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += step;
    }

    if cursor < text.len() {
        out.push(TextLinkPart::Plain(&text[cursor..]));
    }
    out
}

/// Extract the first `http://` or `https://` URL in plain text, trimming trailing punctuation.
pub fn extract_first_url(text: &str) -> Option<String> {
    let hay = text.as_bytes();
    let mut i = 0usize;
    while i < hay.len() {
        let (scheme_len, matched) = if hay[i..].starts_with(b"https://") {
            (8usize, true)
        } else if hay[i..].starts_with(b"http://") {
            (7usize, true)
        } else {
            (0usize, false)
        };
        if !matched {
            i += 1;
            while i < hay.len() && (hay[i] & 0b1100_0000) == 0b1000_0000 {
                i += 1;
            }
            continue;
        }
        let start = i;
        i += scheme_len;
        while i < hay.len() {
            let ch = text[i..].chars().next().expect("valid utf-8 boundary");
            if ch.is_whitespace() || matches!(ch, ')' | '>' | '"' | '<' | ']') {
                break;
            }
            i += ch.len_utf8();
        }
        let mut end = i;
        while end > start
            && matches!(
                text[..end].chars().next_back().unwrap_or(' '),
                '.' | ',' | ';' | ':'
            )
        {
            end -= 1;
        }
        let url = &text[start..end];
        if url.len() > scheme_len + 3 {
            return Some(url.to_string());
        }
        i = end.max(start + scheme_len);
    }
    None
}

/// Returns `true` when `url` is a Google Meet or Zavi meeting link.
pub fn is_meet_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let host = parsed
        .host_str()
        .unwrap_or("")
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host == "meet.google.com" || host == "zavi.me" || host.ends_with(".zavi.me") {
        return true;
    }
    (host == "zalo.me" || host.ends_with(".zalo.me")) && parsed.path().starts_with("/zv/")
}

/// Extract a canonical Zalo group invite link (`https://zalo.me/g/<code>`) from `url`,
/// rejecting userinfo, non-HTTP(S) schemes, spoofed hosts, or malformed/empty invite codes.
pub fn extract_zalo_group_invite_link(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host != "zalo.me" && host != "www.zalo.me" {
        return None;
    }
    let mut segs = parsed.path_segments()?;
    let first = segs.next()?;
    if !first.eq_ignore_ascii_case("g") {
        return None;
    }
    let code = segs.next()?.trim();
    if code.is_empty() || code.len() > 64 {
        return None;
    }
    if !code
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    if segs.any(|s| !s.is_empty()) {
        return None;
    }
    Some(format!("https://zalo.me/g/{code}"))
}

/// Extract the host segment from an HTTP(S) URL, discarding scheme, userinfo, port, path, and query/fragment.
///
/// Returns an empty string for non-HTTP(S) schemes (e.g. `mailto:`, `javascript:`).
pub fn host_of(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if matches!(parsed.scheme(), "http" | "https") {
            return parsed
                .host_str()
                .map(|h| h.trim_end_matches('.').to_ascii_lowercase())
                .unwrap_or_default();
        }
        return String::new();
    }
    let after_scheme = if trimmed
        .as_bytes()
        .get(..8)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"https://"))
    {
        &trimmed[8..]
    } else if trimmed
        .as_bytes()
        .get(..7)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"http://"))
    {
        &trimmed[7..]
    } else {
        if let Some(colon) = trimmed.find(':') {
            let prefix = &trimmed[..colon];
            let is_valid_scheme = !prefix.is_empty()
                && prefix.as_bytes()[0].is_ascii_alphabetic()
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'));
            let after_colon = &trimmed[colon + 1..];
            if is_valid_scheme
                && (after_colon.starts_with("//")
                    || prefix.eq_ignore_ascii_case("javascript")
                    || prefix.eq_ignore_ascii_case("mailto")
                    || prefix.eq_ignore_ascii_case("data")
                    || prefix.eq_ignore_ascii_case("file")
                    || prefix.eq_ignore_ascii_case("vbscript")
                    || prefix.eq_ignore_ascii_case("tel")
                    || prefix.eq_ignore_ascii_case("blob")
                    || prefix.eq_ignore_ascii_case("about"))
            {
                return String::new();
            }
        }
        trimmed
    };
    let authority = after_scheme
        .split(['/', '?', '#', '\\'])
        .next()
        .unwrap_or("");
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    if host_port.starts_with('[') {
        if let Some(end) = host_port.find(']') {
            return host_port[..=end].to_ascii_lowercase();
        }
        return host_port.to_ascii_lowercase();
    }
    host_port
        .split_once(':')
        .map_or(host_port, |(h, _)| h)
        .trim_end_matches('.')
        .to_ascii_lowercase()
}

/// Split long spaceless URLs into <=28-char chunks at natural delimiters for clean wrapping.
pub fn split_url_wrap_chunks(url: &str) -> Vec<&str> {
    if url.len() <= 28 {
        return vec![url];
    }
    let mut out = Vec::new();
    let mut start = 0usize;
    let mut chars_in_seg = 0usize;
    for (idx, ch) in url.char_indices() {
        chars_in_seg += 1;
        let is_break = matches!(ch, '/' | '?' | '&' | '=' | '#' | '-') && chars_in_seg >= 6;
        if is_break || chars_in_seg >= 28 {
            let end = idx + ch.len_utf8();
            out.push(&url[start..end]);
            start = end;
            chars_in_seg = 0;
        }
    }
    if start < url.len() {
        out.push(&url[start..]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_urls_detects_meet_and_trims_punctuation() {
        let parts = split_urls("Vào họp https://meet.google.com/abc-defg-hij, nhanh nhé!");
        assert_eq!(
            parts,
            vec![
                TextLinkPart::Plain("Vào họp "),
                TextLinkPart::Url("https://meet.google.com/abc-defg-hij"),
                TextLinkPart::Plain(", nhanh nhé!"),
            ]
        );

        let wiki = split_urls("Xem (https://en.wikipedia.org/wiki/Rust_(programming_language)).");
        assert_eq!(
            wiki,
            vec![
                TextLinkPart::Plain("Xem ("),
                TextLinkPart::Url("https://en.wikipedia.org/wiki/Rust_(programming_language)"),
                TextLinkPart::Plain(")."),
            ]
        );
    }

    #[test]
    fn extract_first_url_and_meet_detection() {
        assert_eq!(
            extract_first_url("họp nhé https://meet.google.com/abc-defg-hij lúc 3h"),
            Some("https://meet.google.com/abc-defg-hij".into())
        );
        assert_eq!(
            extract_first_url("xem https://example.com/a."),
            Some("https://example.com/a".into())
        );
        assert_eq!(extract_first_url("không có link"), None);
        assert_eq!(extract_first_url("http://"), None);
        assert!(is_meet_url("https://meet.google.com/abc-defg-hij"));
        assert!(!is_meet_url("https://example.com/hop-ngay-mai"));
        assert_eq!(host_of("https://meet.google.com/abc"), "meet.google.com");
    }

    #[test]
    fn is_meet_url_rejects_spoofed_hosts_schemes_and_userinfo() {
        assert!(is_meet_url("https://meet.google.com/abc-defg-hij"));
        assert!(is_meet_url("https://zavi.me/room"));
        assert!(is_meet_url("https://app.zavi.me/room"));
        assert!(is_meet_url("https://zalo.me/zv/room"));

        assert!(!is_meet_url("https://evil.com/?q=meet.google.com"));
        assert!(!is_meet_url("https://meet.google.com.evil.com/abc"));
        assert!(!is_meet_url("https://evil.com/zv/123"));
        assert!(!is_meet_url("https://user@meet.google.com/abc"));
        assert!(!is_meet_url("javascript://meet.google.com/%0aalert(1)"));
        assert!(!is_meet_url("https://notzavi.example.com/"));
    }

    #[test]
    fn host_of_strips_userinfo_port_query_fragment_and_backslash() {
        assert_eq!(host_of("HTTPS://user:pass@Evil.COM:8443/path"), "evil.com");
        assert_eq!(host_of("https://meet.google.com@evil.com?x=1"), "evil.com");
        assert_eq!(host_of("https://evil.com#meet.google.com"), "evil.com");
        assert_eq!(host_of("https://evil.com\\@good.com"), "evil.com");
        assert_eq!(host_of("https://EVIL.COM:99999/x"), "evil.com");
        assert_eq!(host_of("mailto:user@zalo.me"), "");
        assert_eq!(host_of("javascript:x@zalo.me"), "");
        assert_eq!(host_of("javascript:alert(1) @zalo.me"), "");
        assert_eq!(host_of("ftp://files@zalo.me/a"), "");
        // Multi-byte Vietnamese text where byte 7 or 8 lies inside a UTF-8 char must never panic.
        assert_eq!(host_of("ảnh đẹp quá trời"), "ảnh đẹp quá trời");
        assert_eq!(host_of("đây là nội dung"), "đây là nội dung");
    }

    #[test]
    fn extract_zalo_group_invite_link_validates_strictly() {
        assert_eq!(
            extract_zalo_group_invite_link("https://zalo.me/g/abcXYZ123"),
            Some("https://zalo.me/g/abcXYZ123".into())
        );
        assert_eq!(
            extract_zalo_group_invite_link("http://www.zalo.me/g/team_01-a/?utm=1"),
            Some("https://zalo.me/g/team_01-a".into())
        );
        assert_eq!(extract_zalo_group_invite_link("https://zalo.me/g/"), None);
        assert_eq!(
            extract_zalo_group_invite_link("https://zalo.me/g/abc/extra"),
            None
        );
        assert_eq!(
            extract_zalo_group_invite_link("https://zalo.me.evil.com/g/abc123"),
            None
        );
        assert_eq!(
            extract_zalo_group_invite_link("https://user@zalo.me/g/abc123"),
            None
        );
        assert_eq!(
            extract_zalo_group_invite_link("javascript://zalo.me/g/abc123"),
            None
        );
        assert_eq!(
            extract_zalo_group_invite_link("https://zalo.me/g/abc%20def"),
            None
        );
    }

    #[test]
    fn split_urls_handles_many_trailing_delimiters_in_linear_time() {
        let evil = format!("https://example.com/{}", ")".repeat(20_000));
        let parts = split_urls(&evil);
        assert_eq!(
            parts,
            vec![
                TextLinkPart::Url("https://example.com/"),
                TextLinkPart::Plain(&")".repeat(20_000)),
            ]
        );
    }
}
