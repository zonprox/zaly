//! Pure zero-I/O Signal Protocol v3 (Zalo E2EE) ciphertext detection and sticker bracket-code parsing.

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use serde_json::Value;
use zalo_domain::i18n::{Lang, t};

/// Canonical Vietnamese placeholder used in storage & previews for undecryptable E2EE messages.
pub const E2EE_PLACEHOLDER_VI: &str = "[Tin nhắn mã hoá đầu cuối]";

/// Localized short preview label for an undecryptable end-to-end encrypted message.
#[inline]
pub fn e2ee_preview_label(lang: Lang) -> &'static str {
    t(lang, E2EE_PLACEHOLDER_VI, "[End-to-end encrypted message]")
}

/// Decode a standard or URL-safe Base64 string (with or without `=` padding) strictly without whitespace.
fn decode_strict_b64(s: &str) -> Option<Vec<u8>> {
    let t = s.trim();
    if t.len() < 48 || t.bytes().any(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let has_url = t.bytes().any(|b| b == b'-' || b == b'_');
    let has_std = t.bytes().any(|b| b == b'+' || b == b'/');
    if has_url && has_std {
        return None;
    }
    let has_pad = t.ends_with('=');
    if has_url {
        if has_pad {
            URL_SAFE.decode(t).ok()
        } else {
            URL_SAFE_NO_PAD.decode(t).ok()
        }
    } else if has_pad {
        STANDARD.decode(t).ok()
    } else {
        STANDARD_NO_PAD.decode(t).ok()
    }
}

fn read_varint(buf: &[u8], idx: &mut usize) -> Option<u64> {
    let mut out = 0u64;
    let mut shift = 0u32;
    while *idx < buf.len() && shift < 64 {
        let b = buf[*idx];
        *idx += 1;
        out |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(out);
        }
        shift += 7;
    }
    None
}

fn read_len_bytes<'a>(buf: &'a [u8], idx: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(read_varint(buf, idx)?).ok()?;
    let end = idx.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    let slice = &buf[*idx..end];
    *idx = end;
    Some(slice)
}

fn is_djb_pubkey(bytes: &[u8]) -> bool {
    bytes.len() == 33 && bytes[0] == 0x05
}

/// Validate a Signal v3 `WhisperMessage` protobuf body (`bytes[..len-8]` + 8-byte MAC).
fn is_valid_whisper_message(body_and_mac: &[u8]) -> bool {
    if body_and_mac.len() < 48 {
        return false;
    }
    let body = &body_and_mac[..body_and_mac.len() - 8];
    let mut i = 0usize;
    let mut has_ratchet_key = false;
    let mut has_ciphertext = false;
    while i < body.len() {
        let Some(tag) = read_varint(body, &mut i) else {
            return false;
        };
        let field = tag >> 3;
        let wire = tag & 7;
        match (field, wire) {
            (1, 2) => {
                let Some(val) = read_len_bytes(body, &mut i) else {
                    return false;
                };
                if !is_djb_pubkey(val) {
                    return false;
                }
                has_ratchet_key = true;
            }
            (2 | 3, 0) => {
                if read_varint(body, &mut i).is_none() {
                    return false;
                }
            }
            (4, 2) => {
                let Some(val) = read_len_bytes(body, &mut i) else {
                    return false;
                };
                if val.len() < 16 {
                    return false;
                }
                has_ciphertext = true;
            }
            (_, 0) => {
                if read_varint(body, &mut i).is_none() {
                    return false;
                }
            }
            (_, 2) => {
                if read_len_bytes(body, &mut i).is_none() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    i == body.len() && has_ratchet_key && has_ciphertext
}

/// Validate a Signal v3 `PreKeyWhisperMessage` protobuf body.
fn is_valid_prekey_message(body: &[u8]) -> bool {
    if body.len() < 80 {
        return false;
    }
    let mut i = 0usize;
    let mut pubkey_count = 0usize;
    let mut has_embedded_msg = false;
    while i < body.len() {
        let Some(tag) = read_varint(body, &mut i) else {
            return false;
        };
        let field = tag >> 3;
        let wire = tag & 7;
        match (field, wire) {
            (1 | 5 | 6, 0) => {
                if read_varint(body, &mut i).is_none() {
                    return false;
                }
            }
            (2 | 3, 2) => {
                let Some(val) = read_len_bytes(body, &mut i) else {
                    return false;
                };
                if is_djb_pubkey(val) {
                    pubkey_count += 1;
                }
            }
            (4, 2) => {
                let Some(val) = read_len_bytes(body, &mut i) else {
                    return false;
                };
                if val.len() >= 48 && val[0] == 0x33 && is_valid_whisper_message(&val[1..]) {
                    has_embedded_msg = true;
                }
            }
            (_, 0) => {
                if read_varint(body, &mut i).is_none() {
                    return false;
                }
            }
            (_, 2) => {
                if read_len_bytes(body, &mut i).is_none() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    i == body.len() && pubkey_count >= 1 && has_embedded_msg
}

/// Validate a Signal v3 `SenderKeyMessage` (group E2EE: protobuf body + 64-byte signature).
fn is_valid_sender_key_message(body_and_sig: &[u8]) -> bool {
    if body_and_sig.len() < 84 {
        return false;
    }
    let body = &body_and_sig[..body_and_sig.len() - 64];
    let mut i = 0usize;
    let mut has_id = false;
    let mut has_iter = false;
    let mut has_ct = false;
    while i < body.len() {
        let Some(tag) = read_varint(body, &mut i) else {
            return false;
        };
        let field = tag >> 3;
        let wire = tag & 7;
        match (field, wire) {
            (1, 0) => {
                if read_varint(body, &mut i).is_none() {
                    return false;
                }
                has_id = true;
            }
            (2, 0) => {
                if read_varint(body, &mut i).is_none() {
                    return false;
                }
                has_iter = true;
            }
            (3, 2) => {
                let Some(val) = read_len_bytes(body, &mut i) else {
                    return false;
                };
                if val.len() < 16 {
                    return false;
                }
                has_ct = true;
            }
            (_, 0) => {
                if read_varint(body, &mut i).is_none() {
                    return false;
                }
            }
            (_, 2) => {
                if read_len_bytes(body, &mut i).is_none() {
                    return false;
                }
            }
            _ => return false,
        }
    }
    i == body.len() && has_id && has_iter && has_ct
}

fn is_signal_v3_payload(after_version: &[u8]) -> bool {
    is_valid_whisper_message(after_version)
        || is_valid_prekey_message(after_version)
        || (after_version.len() > 8
            && is_valid_prekey_message(&after_version[..after_version.len() - 8]))
        || is_valid_sender_key_message(after_version)
}

/// Detect whether `s` is a raw Base64-encoded Signal Protocol v3 (Zalo E2EE) ciphertext envelope,
/// such as Zalo's `AjMKIQ...` (`0x02 0x33 0x0a 0x21 0x05 ...`) WhisperMessage payloads.
pub fn is_e2ee_ciphertext(s: &str) -> bool {
    let Some(raw) = decode_strict_b64(s) else {
        return false;
    };
    if raw.len() < 48 {
        return false;
    }
    // Zalo E2EE wraps Signal v3 (`0x33`) with a 1-byte envelope type (`1..=4`).
    if matches!(raw[0], 1..=4) && raw[1] == 0x33 && is_signal_v3_payload(&raw[2..]) {
        return true;
    }
    // Bare Signal v3 message starting directly with version byte `0x33`.
    raw[0] == 0x33 && is_signal_v3_payload(&raw[1..])
}

/// Detect whether a message's kind, text, or raw JSON payload represents an undecryptable E2EE message.
pub fn is_e2ee_message(kind: &str, text: &str, raw: &str) -> bool {
    let k_low = kind.trim().to_ascii_lowercase();
    if k_low.contains("e2ee") || text.trim() == E2EE_PLACEHOLDER_VI {
        return true;
    }
    if is_e2ee_ciphertext(text) || is_e2ee_ciphertext(raw) {
        return true;
    }
    let raw_t = raw.trim();
    if raw_t.starts_with('{')
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw_t)
    {
        for key in ["msg", "text", "content", "cipher", "ciphertext", "data"] {
            if let Some(Value::String(s)) = map.get(key)
                && is_e2ee_ciphertext(s)
            {
                return true;
            }
        }
    }
    false
}

/// Parse Zalo's bracketed sticker token `[^catId,stickerId^]` (or `[^catId,stickerId,type^]`),
/// returning `(sticker_id, cat_id)`.
pub fn parse_sticker_bracket_code(raw: &str) -> Option<(i64, i64)> {
    let inner = raw
        .trim()
        .strip_prefix("[^")
        .and_then(|s| s.strip_suffix("^]"))?;
    let mut parts = inner.split(',');
    let cat = parts.next()?.trim().parse::<i64>().ok()?;
    let sid = parts.next()?.trim().parse::<i64>().ok()?;
    if sid > 0 && cat >= 0 {
        Some((sid, cat))
    } else {
        None
    }
}

/// Extract numeric sticker ID (`eid=...`) from a Zalo emoticon/sticker CDN URL.
pub fn sticker_id_from_url(url: &str) -> Option<i64> {
    let trimmed = url.trim();
    let low = trimmed.to_ascii_lowercase();
    if !(low.contains("zadn.vn") || low.contains("zaloapp.com"))
        || !(low.contains("sticker") || low.contains("emoticon"))
    {
        return None;
    }
    let query = trimmed.split('?').nth(1)?;
    for pair in query.split('&') {
        let mut kv = pair.splitn(2, '=');
        let k = kv.next()?.trim();
        let v = kv.next()?.trim();
        if (k.eq_ignore_ascii_case("eid") || k.eq_ignore_ascii_case("id"))
            && let Ok(id) = v.parse::<i64>()
            && id > 0
        {
            return Some(id);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_real_zalo_e2ee_whisper_payloads_with_and_without_padding() {
        let with_pad = "AjMKIQXRwGOJ7KZ5omsfg/jL2Ly2cd3iLHkIVPSA3ZvzzlV6IBAOGAMiIAVJYSCRjLYLVLuteV0jUQsi71FHVo1aCMz71sf4i96/7Kb/OYpXVjQ=";
        let no_pad = "AjMKIQWxbFqQc8Gx5uCzMDK9Yc3z4FGlcWO4IOP1yTIp29Y2FBAbGIsBIiDgl/E2kOgLrhbgLhIHxigV0DkclvHrihEbvKReaaPpajzVwBmHz5UT";
        assert!(is_e2ee_ciphertext(with_pad));
        assert!(is_e2ee_ciphertext(no_pad));
        assert!(is_e2ee_message("webchat", with_pad, with_pad));
        assert!(is_e2ee_message("chat.sticker", "[Sticker]", no_pad));
    }

    #[test]
    fn does_not_false_positive_on_normal_text_urls_or_random_base64() {
        assert!(!is_e2ee_ciphertext("Xin chào, hôm nay bạn khoẻ không?"));
        assert!(!is_e2ee_ciphertext(
            "https://muoi.net/projects/zaly?ref=desktop_client_v1_release_notes"
        ));
        // Valid base64 of random text (not Signal v3 protobuf).
        assert!(!is_e2ee_ciphertext(
            "VGhpcyBpcyBhIHJlZ3VsYXIgcGxhaW4gdGV4dCBzdHJpbmcgZW5jb2RlZCBpbiBiYXNlNjQhISEh"
        ));
        assert!(!is_e2ee_message("webchat", "Hello world", ""));
    }

    #[test]
    fn parses_sticker_bracket_codes_and_cdn_urls() {
        assert_eq!(
            parse_sticker_bracket_code("[^10001,25432^]"),
            Some((25432, 10001))
        );
        assert_eq!(
            parse_sticker_bracket_code(" [^10001, 25432, 7^] "),
            Some((25432, 10001))
        );
        assert_eq!(parse_sticker_bracket_code("[Sticker]"), None);
        assert_eq!(
            sticker_id_from_url(
                "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=45678&size=130"
            ),
            Some(45678)
        );
        assert_eq!(sticker_id_from_url("https://example.com/?eid=45678"), None);
    }
}
