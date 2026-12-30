//! Pure zero-I/O Vietnamese mobile phone number detector and normalizer.

use super::links::{TextLinkPart, split_urls};

/// Extracted Vietnamese mobile phone number span from message text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhoneMatch {
    /// Exact matched substring from the input text.
    pub raw: String,
    /// Canonical 10-digit Vietnamese mobile number (`0XXXXXXXXX`).
    pub normalized: String,
    /// Inclusive UTF-8 byte offset in the source text.
    pub byte_start: usize,
    /// Exclusive UTF-8 byte offset in the source text.
    pub byte_end: usize,
}

fn is_valid_vn_mobile_second_digit(b: u8) -> bool {
    matches!(b, b'3' | b'5' | b'7' | b'8' | b'9')
}

fn is_separator(b: u8) -> bool {
    matches!(b, b'.' | b'-' | b' ')
}

fn has_valid_prev_boundary(slice: &str, start: usize) -> bool {
    let Some(prev) = slice[..start].chars().next_back() else {
        return true;
    };
    if prev.is_ascii_alphanumeric() {
        return false;
    }
    !matches!(prev, '_' | '.' | '/' | ':' | '-' | '+')
}

fn has_valid_next_boundary(slice: &str, end: usize) -> bool {
    let rest = &slice[end..];
    let Some(next) = rest.chars().next() else {
        return true;
    };
    if next.is_ascii_alphanumeric() {
        return false;
    }
    if matches!(next, '_' | '/' | ':' | '+' | 'đ' | '₫') {
        return false;
    }
    if next == '-' {
        let after = rest[next.len_utf8()..].chars().next();
        if after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
            return false;
        }
    }
    if next == '.' {
        let after = rest[next.len_utf8()..].chars().next();
        if after.is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | ':')) {
            return false;
        }
    }
    true
}

fn try_match_at(slice: &str, start: usize) -> Option<(usize, String)> {
    if !has_valid_prev_boundary(slice, start) {
        return None;
    }
    let bytes = slice.as_bytes();
    let mut norm = String::with_capacity(10);
    let mut cursor;

    if bytes[start] == b'0' {
        if start + 1 >= bytes.len() || !is_valid_vn_mobile_second_digit(bytes[start + 1]) {
            return None;
        }
        norm.push('0');
        norm.push(bytes[start + 1] as char);
        cursor = start + 2;
    } else if bytes[start..].starts_with(b"+84") || bytes[start..].starts_with(b"84") {
        let cc_len = if bytes[start] == b'+' { 3 } else { 2 };
        let mut next = start + cc_len;
        if next < bytes.len() && is_separator(bytes[next]) {
            next += 1;
        }
        if next >= bytes.len() || !is_valid_vn_mobile_second_digit(bytes[next]) {
            return None;
        }
        norm.push('0');
        norm.push(bytes[next] as char);
        cursor = next + 1;
    } else {
        return None;
    }

    for _ in 0..8 {
        if cursor < bytes.len() && is_separator(bytes[cursor]) {
            if cursor + 1 >= bytes.len() || !bytes[cursor + 1].is_ascii_digit() {
                return None;
            }
            cursor += 1;
        }
        if cursor < bytes.len() && bytes[cursor].is_ascii_digit() {
            norm.push(bytes[cursor] as char);
            cursor += 1;
        } else {
            return None;
        }
    }

    if norm.len() != 10 || !has_valid_next_boundary(slice, cursor) {
        return None;
    }
    Some((cursor, norm))
}

fn scan_plain_segment(slice: &str, base_offset: usize, out: &mut Vec<PhoneMatch>) {
    let bytes = slice.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if matches!(bytes[i], b'0' | b'8' | b'+')
            && let Some((end, normalized)) = try_match_at(slice, i)
        {
            out.push(PhoneMatch {
                raw: slice[i..end].to_string(),
                normalized,
                byte_start: base_offset + i,
                byte_end: base_offset + end,
            });
            i = end;
            continue;
        }
        let step = slice[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }
}

/// Extract Vietnamese mobile phone numbers (`0[35789]\d{8}` or `(?:\+?84)[35789]\d{8}`)
/// with optional `.`, `-`, or single-space separators, normalized to `0XXXXXXXXX`.
///
/// Rejects URLs and adjacent ASCII alphanumeric or `.` / `/` / `:` boundaries to prevent
/// false positives on bank accounts, prices, timestamps, IPs, and order IDs.
pub fn extract_vn_phones(text: &str) -> Vec<PhoneMatch> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut offset = 0usize;
    for part in split_urls(text) {
        match part {
            TextLinkPart::Plain(plain) => {
                scan_plain_segment(plain, offset, &mut out);
                offset += plain.len();
            }
            TextLinkPart::Url(url) => {
                offset += url.len();
            }
        }
    }
    out
}

/// Normalize a standalone phone string into canonical `0XXXXXXXXX` format if valid.
pub fn normalize_vn_phone(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut matches = extract_vn_phones(trimmed);
    if matches.len() == 1 {
        let m = matches.pop()?;
        if m.byte_start == 0 && m.byte_end == trimmed.len() {
            return Some(m.normalized);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_all_valid_vn_mobile_prefixes() {
        for (raw, expected) in [
            ("0321234567", "0321234567"),
            ("0561234567", "0561234567"),
            ("0791234567", "0791234567"),
            ("0881234567", "0881234567"),
            ("0912345678", "0912345678"),
            ("0398765432", "0398765432"),
            ("0587654321", "0587654321"),
            ("0701122334", "0701122334"),
            ("0869998877", "0869998877"),
            ("0987654321", "0987654321"),
        ] {
            let matches = extract_vn_phones(raw);
            assert_eq!(matches.len(), 1, "expected match for {raw}");
            assert_eq!(matches[0].raw, raw);
            assert_eq!(matches[0].normalized, expected);
            assert_eq!(matches[0].byte_start, 0);
            assert_eq!(matches[0].byte_end, raw.len());
        }
    }

    #[test]
    fn supports_country_code_and_separators() {
        let cases = [
            ("+84912345678", "0912345678"),
            ("+84 912 345 678", "0912345678"),
            ("+84-912-345-678", "0912345678"),
            ("+84.912.345.678", "0912345678"),
            ("84912345678", "0912345678"),
            ("84 912 345 678", "0912345678"),
            ("84-38-123-4567", "0381234567"),
            ("84.77.234.5678", "0772345678"),
            ("0912 345 678", "0912345678"),
            ("0912.345.678", "0912345678"),
            ("0912-345-678", "0912345678"),
            ("091.234.5678", "0912345678"),
        ];
        for (input, expected) in cases {
            let matches = extract_vn_phones(input);
            assert_eq!(matches.len(), 1, "expected single match for {input:?}");
            assert_eq!(matches[0].raw, input);
            assert_eq!(matches[0].normalized, expected);
            assert_eq!(normalize_vn_phone(input).as_deref(), Some(expected));
        }
    }

    #[test]
    fn extracts_utf8_byte_offsets_and_multiple_numbers() {
        let text = "Gọi An số 0912.345.678 hoặc +84 38 999 8888 nhé.";
        let matches = extract_vn_phones(text);
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0].raw, "0912.345.678");
        assert_eq!(matches[0].normalized, "0912345678");
        assert_eq!(
            &text[matches[0].byte_start..matches[0].byte_end],
            "0912.345.678"
        );
        assert_eq!(matches[1].raw, "+84 38 999 8888");
        assert_eq!(matches[1].normalized, "0389998888");
        assert_eq!(
            &text[matches[1].byte_start..matches[1].byte_end],
            "+84 38 999 8888"
        );
    }

    #[test]
    fn rejects_false_positives_and_invalid_boundaries() {
        let false_positives = [
            "",
            "123456789012",                  // 12-digit bank account
            "091234567890",                  // >10 digits
            "10912345678",                   // leading digit
            "150.000.000",                   // formatted currency
            "84.000.000",                    // 8-digit currency
            "84.100.000.000",                // invalid second digit after 84
            "0123456789",                    // obsolete 01x prefix
            "02838234567",                   // 02x landline
            "0412345678",                    // invalid 04x prefix
            "0612345678",                    // invalid 06x prefix
            "192.168.0.1",                   // IPv4
            "10.0912345678",                 // leading dot boundary
            "0912.345.678.90",               // trailing dot + digit (IP/version)
            "0912345678.5",                  // decimal
            "12:30:45",                      // timestamp
            "12:0912345678",                 // colon prefix
            "0912345678:8080",               // colon suffix (host:port)
            "/0912345678",                   // slash prefix
            "0912345678/2026",               // slash suffix
            "https://zalo.me/0912345678",    // URL path
            "https://shop.vn/?p=0912345678", // URL query param
            "https://shop.vn:84912345678/x", // URL port/path
            "DH0912345678",                  // order ID prefix
            "0912345678VN",                  // order ID suffix
            "123-0912345678",                // hyphenated ID prefix
            "0912345678-001",                // hyphenated ID suffix
            "0912  345 678",                 // double space separator
            "0912..345.678",                 // double dot separator
            "0912--345-678",                 // double hyphen separator
            "tel:0912345678",                // tel scheme boundary
            "84350000000đ",                  // VND currency
        ];
        for sample in false_positives {
            let matches = extract_vn_phones(sample);
            assert!(
                matches.is_empty(),
                "expected no phone match for {sample:?}, got {matches:?}"
            );
        }
    }

    #[test]
    fn allows_surrounding_punctuation_and_sentence_period() {
        let m1 = extract_vn_phones("Liên hệ (0912 345 678), gấp!");
        assert_eq!(m1.len(), 1);
        assert_eq!(m1[0].normalized, "0912345678");

        let m2 = extract_vn_phones("Số của mình là 0912.345.678.");
        assert_eq!(m2.len(), 1);
        assert_eq!(m2[0].raw, "0912.345.678");
        assert_eq!(m2[0].normalized, "0912345678");

        let m3 = extract_vn_phones("SĐT: 038-123-4567");
        assert_eq!(m3.len(), 1);
        assert_eq!(m3[0].normalized, "0381234567");
    }

    #[test]
    fn normalize_vn_phone_rejects_extra_text() {
        assert_eq!(
            normalize_vn_phone("  +84 912.345.678 "),
            Some("0912345678".to_string())
        );
        assert_eq!(normalize_vn_phone("Số 0912345678"), None);
        assert_eq!(normalize_vn_phone(""), None);
    }
}
