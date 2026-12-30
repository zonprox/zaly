//! Parsers for fenced code blocks, inline code spans, and voucher/promo codes in message text.

use super::fold_vi_ascii;

/// Segment produced when scanning message text for code blocks, inline code, and voucher codes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextCodeSegment {
    Plain(String),
    InlineCode(String),
    CodeBlock {
        language: Option<String>,
        code: String,
    },
    VoucherCode(String),
}

/// Extract deduplicated voucher/promo codes from `text` in order of first appearance.
pub fn extract_voucher_codes(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for seg in parse_text_code_and_vouchers(text) {
        if let TextCodeSegment::VoucherCode(code) = seg
            && !out.contains(&code)
        {
            out.push(code);
        }
    }
    out
}

/// Split `text` into plain text, fenced code blocks (```` ```...``` ````), inline code
/// (`` `...` ``), and detected voucher/promo codes.
pub fn parse_text_code_and_vouchers(text: &str) -> Vec<TextCodeSegment> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = 0usize;

    while cursor < text.len() {
        let rest = &text[cursor..];
        if let Some(rel_open) = rest.find("```") {
            let open_abs = cursor + rel_open;
            let after_fence = open_abs + 3;
            if let Some(rel_close) = text[after_fence..].find("```") {
                if open_abs > cursor {
                    push_inline_and_vouchers(&text[cursor..open_abs], &mut out);
                }
                let inner = &text[after_fence..after_fence + rel_close];
                let (language, code) = parse_fenced_body(inner);
                if !code.is_empty() {
                    out.push(TextCodeSegment::CodeBlock { language, code });
                } else {
                    push_plain(&mut out, &text[open_abs..after_fence + rel_close + 3]);
                }
                cursor = after_fence + rel_close + 3;
                continue;
            }
        }
        push_inline_and_vouchers(rest, &mut out);
        break;
    }

    out
}

fn parse_fenced_body(inner: &str) -> (Option<String>, String) {
    if let Some(nl_pos) = inner.find('\n') {
        let first_line = inner[..nl_pos].trim();
        let lang = if !first_line.is_empty()
            && first_line.len() <= 24
            && first_line
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#' | '.'))
        {
            Some(first_line.to_string())
        } else {
            None
        };
        let body_start = if lang.is_some() { nl_pos + 1 } else { 0 };
        let body = inner[body_start..]
            .trim_matches('\r')
            .trim_end_matches('\n');
        return (lang, body.to_string());
    }
    (None, inner.trim().to_string())
}

fn push_plain(out: &mut Vec<TextCodeSegment>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(TextCodeSegment::Plain(prev)) = out.last_mut() {
        prev.push_str(text);
    } else {
        out.push(TextCodeSegment::Plain(text.to_string()));
    }
}

fn push_inline_and_vouchers(slice: &str, out: &mut Vec<TextCodeSegment>) {
    let mut cursor = 0usize;
    while cursor < slice.len() {
        let rest = &slice[cursor..];
        let Some(rel_open) = rest.find('`') else {
            push_vouchers_in_plain(rest, out);
            break;
        };
        let open_abs = cursor + rel_open;
        let after_open = open_abs + 1;
        let Some(rel_close) = slice[after_open..].find('`') else {
            push_vouchers_in_plain(rest, out);
            break;
        };
        let close_abs = after_open + rel_close;
        let code_body = &slice[after_open..close_abs];
        if code_body.contains('\n') || code_body.trim().is_empty() {
            push_vouchers_in_plain(&slice[cursor..after_open], out);
            cursor = after_open;
            continue;
        }
        if open_abs > cursor {
            push_vouchers_in_plain(&slice[cursor..open_abs], out);
        }
        out.push(TextCodeSegment::InlineCode(code_body.to_string()));
        cursor = close_abs + 1;
    }
}

fn push_vouchers_in_plain(plain: &str, out: &mut Vec<TextCodeSegment>) {
    if plain.is_empty() {
        return;
    }
    let spans = find_voucher_byte_spans(plain);
    if spans.is_empty() {
        push_plain(out, plain);
        return;
    }
    let mut cursor = 0usize;
    for (start, end) in spans {
        if start > cursor {
            push_plain(out, &plain[cursor..start]);
        }
        out.push(TextCodeSegment::VoucherCode(plain[start..end].to_string()));
        cursor = end;
    }
    if cursor < plain.len() {
        push_plain(out, &plain[cursor..]);
    }
}

fn is_url_byte_range(text: &str, pos: usize) -> bool {
    let prefix = &text[..pos];
    let last_ws = prefix
        .char_indices()
        .rev()
        .find(|&(_, ch)| ch.is_whitespace())
        .map(|(i, ch)| i + ch.len_utf8())
        .unwrap_or(0);
    let word = &text[last_ws..];
    word.starts_with("http://") || word.starts_with("https://")
}

fn is_voucher_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn is_common_technical_token(tok: &str) -> bool {
    matches!(
        tok,
        "UTF-8"
            | "UTF-16"
            | "UTF-32"
            | "UTF8"
            | "UTF16"
            | "UTF32"
            | "SHA1"
            | "SHA224"
            | "SHA256"
            | "SHA384"
            | "SHA512"
            | "SHA-1"
            | "SHA-256"
            | "SHA-384"
            | "SHA-512"
            | "SHA3-256"
            | "SHA3-512"
            | "CRC32"
            | "CRC64"
            | "BASE32"
            | "BASE58"
            | "BASE64"
            | "BASE85"
            | "HTTP1"
            | "HTTP2"
            | "HTTP3"
            | "HTTP-2"
            | "HTTP-3"
            | "HTTP1_1"
            | "HTTPS2"
            | "HTTPS3"
            | "AES128"
            | "AES192"
            | "AES256"
            | "AES-128"
            | "AES-192"
            | "AES-256"
            | "RSA1024"
            | "RSA2048"
            | "RSA4096"
            | "ECDSA256"
            | "ECDSA384"
            | "ED25519"
            | "AMD64"
            | "ARM64"
            | "ARM32"
            | "ARMV7"
            | "ARMV8"
            | "AARCH64"
            | "X86_64"
            | "X86-64"
            | "I386"
            | "I686"
            | "RISCV64"
            | "SQLITE3"
            | "MYSQL8"
            | "HTML5"
            | "CSS3"
            | "JSON5"
            | "YAML1"
            | "ASN1"
            | "WIN7"
            | "WIN8"
            | "WIN10"
            | "WIN11"
            | "WIN32"
            | "WIN64"
            | "IOS16"
            | "IOS17"
            | "IOS18"
            | "MACOS14"
            | "MACOS15"
            | "UBUNTU22"
            | "UBUNTU24"
            | "COVID19"
            | "COVID-19"
            | "SARS2"
            | "H1N1"
            | "H5N1"
            | "TLS10"
            | "TLS11"
            | "TLS12"
            | "TLS13"
            | "TLS1_2"
            | "TLS1_3"
            | "TLS-1-2"
            | "TLS-1-3"
            | "SSL3"
            | "H264"
            | "H265"
            | "H-264"
            | "H-265"
            | "JPEG2000"
            | "MPEG4"
            | "YUV420"
            | "RGBA32"
            | "RGB24"
            | "NV12"
            | "IPV4"
            | "IPV6"
            | "WIFI6"
            | "WIFI6E"
            | "WIFI7"
            | "USB2"
            | "USB3"
            | "USB4"
            | "PCIE4"
            | "PCIE5"
            | "DDR4"
            | "DDR5"
            | "ISO8601"
            | "ISO-8601"
            | "ISO9001"
            | "RFC8259"
            | "IEEE754"
            | "ES2015"
            | "ES2020"
            | "ES2022"
            | "ES2024"
    )
}

fn looks_like_voucher_token(tok: &str, has_explicit_prefix: bool) -> bool {
    let len = tok.len();
    if !(4..=24).contains(&len) {
        return false;
    }
    if !tok.bytes().all(is_voucher_token_char) {
        return false;
    }
    let first = tok.as_bytes()[0];
    let last = tok.as_bytes()[len - 1];
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return false;
    }
    let upper_count = tok.bytes().filter(u8::is_ascii_uppercase).count();
    let lower_count = tok.bytes().filter(u8::is_ascii_lowercase).count();
    let digit_count = tok.bytes().filter(u8::is_ascii_digit).count();

    if upper_count == 0 && (!has_explicit_prefix || lower_count == 0) {
        return false;
    }
    if digit_count > 0 && upper_count == 0 && lower_count == 0 {
        return false;
    }
    if tok.starts_with('v') && digit_count > 0 && upper_count == 0 {
        return false;
    }
    if has_explicit_prefix {
        (upper_count > 0 && digit_count > 0)
            || upper_count >= 5
            || (lower_count > 0 && digit_count > 0)
    } else {
        !is_common_technical_token(tok) && upper_count >= 2 && digit_count >= 1 && lower_count == 0
    }
}

fn has_voucher_context_before(text: &str, token_start: usize) -> bool {
    let lookback_start = text[..token_start]
        .char_indices()
        .rev()
        .nth(48)
        .map(|(idx, _)| idx)
        .unwrap_or(0);
    let raw_ctx = &text[lookback_start..token_start];
    let folded = fold_vi_ascii(raw_ctx);
    const KEYWORDS: &[&str] = &[
        "voucher",
        "promo",
        "coupon",
        "giftcode",
        "gift code",
        "ma giam gia",
        "ma khuyen mai",
        "ma uu dai",
        "ma voucher",
        "nhap ma",
        "ma code",
        "code:",
        "ma:",
    ];
    KEYWORDS.iter().any(|kw| {
        if let Some(pos) = folded.rfind(kw) {
            let tail = folded[pos + kw.len()..].trim();
            tail.is_empty()
                || tail
                    .chars()
                    .all(|c| matches!(c, ':' | '-' | '=' | '"' | '\'' | '[' | '(' | ' '))
        } else {
            false
        }
    })
}

fn find_voucher_byte_spans(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        if !is_voucher_token_char(bytes[i]) {
            let step = text[i..].chars().next().map_or(1, char::len_utf8);
            i += step;
            continue;
        }
        let start = i;
        while i < bytes.len() && is_voucher_token_char(bytes[i]) {
            i += 1;
        }
        let end = i;
        let prev_ok = start == 0
            || text[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric() && c != '#' && c != '/' && c != '.');
        let next_ok = end == bytes.len()
            || text[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '/');
        if !prev_ok || !next_ok || is_url_byte_range(text, start) {
            continue;
        }
        let tok = &text[start..end];
        let explicit = has_voucher_context_before(text, start);
        if looks_like_voucher_token(tok, explicit) {
            spans.push((start, end));
        }
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_code_blocks_and_inline_code() {
        let input =
            "Run `cargo test` then:\n```rust\nfn main() {\n    println!(\"hi\");\n}\n```\nDone.";
        let segs = parse_text_code_and_vouchers(input);
        assert_eq!(
            segs,
            vec![
                TextCodeSegment::Plain("Run ".into()),
                TextCodeSegment::InlineCode("cargo test".into()),
                TextCodeSegment::Plain(" then:\n".into()),
                TextCodeSegment::CodeBlock {
                    language: Some("rust".into()),
                    code: "fn main() {\n    println!(\"hi\");\n}".into(),
                },
                TextCodeSegment::Plain("\nDone.".into()),
            ]
        );
    }

    #[test]
    fn parses_voucher_codes_in_vi_and_en_without_false_positives_on_urls() {
        let msg = "Nhập mã giảm giá: ZALO50K hoặc voucher FREESHIP tại https://zalo.me/ZALO999";
        let codes = extract_voucher_codes(msg);
        assert_eq!(codes, vec!["ZALO50K".to_string(), "FREESHIP".to_string()]);

        let standalone = "Use VIP-100K at checkout (ref #AABB11 ignored, date 2025-01-01 ignored).";
        assert_eq!(
            extract_voucher_codes(standalone),
            vec!["VIP-100K".to_string()]
        );
    }

    #[test]
    fn handles_multibyte_utf8_whitespace_without_panic() {
        for ws in ["\u{00A0}", "\u{2003}", "\u{3000}"] {
            let msg = format!("Mã ưu đãi:{ws}ZALO50K{ws}https://zalo.me/ZALO999{ws}VIP-100K");
            let codes = extract_voucher_codes(&msg);
            assert_eq!(
                codes,
                vec!["ZALO50K".to_string(), "VIP-100K".to_string()],
                "unexpected codes for whitespace {ws:?}"
            );
        }
    }

    #[test]
    fn does_not_flag_common_technical_tokens_as_vouchers() {
        let tech_msg = "Encode UTF-8 and UTF-16, hash SHA256 or BASE64 over HTTP2/TLS12/TLS13 \
                        with AES256 on AMD64/ARM64 using SQLITE3 on WIN11 since COVID19.";
        assert!(
            extract_voucher_codes(tech_msg).is_empty(),
            "technical terms must not be flagged without voucher context"
        );

        // Real standalone vouchers still work, and explicit voucher context still extracts codes.
        assert_eq!(
            extract_voucher_codes("Claim ZALO50K or VIP-100K today"),
            vec!["ZALO50K".to_string(), "VIP-100K".to_string()]
        );
    }
}
