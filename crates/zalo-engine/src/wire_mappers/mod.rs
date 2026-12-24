//! Internal (`pub(crate)`) translators between raw Zalo JSON wire payloads and typed `zalo-domain` DTOs.
//!
//! No module outside `zalo-engine` may depend on these raw JSON mappers.

pub(crate) mod group;
pub(crate) mod message;
pub(crate) mod message_content;
#[cfg(test)]
pub(crate) mod message_test_helpers;
pub(crate) mod poll;
pub(crate) mod social;
pub(crate) mod sticker;
pub(crate) mod thread;

use serde_json::Value;

/// Parse `s` as an `i64` JSON number when purely decimal, otherwise preserve as a JSON string.
pub(crate) fn num_or_str(s: &str) -> Value {
    let trimmed = s.trim();
    if !trimmed.is_empty()
        && let Ok(n) = trimmed.parse::<i64>()
    {
        Value::Number(n.into())
    } else {
        Value::String(trimmed.to_string())
    }
}

/// Format an optional JSON scalar (`String` or `Number`) into a string.
pub(crate) fn num_or_str_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Extract a scalar string from `v[k]`, formatting integer IDs cleanly as decimal strings.
pub(crate) fn str_of(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// Sanitize a wire-supplied media or attachment URL, keeping only valid `https://` or `http://`
/// URLs (dropping `file://`, `zasset://`, `/zasset/`, `vietqr://`, `data:`, and bare/UNC paths).
pub(crate) fn sanitize_wire_http_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match url::Url::parse(trimmed) {
        Ok(u) if matches!(u.scheme(), "https" | "http") && u.host_str().is_some() => {
            trimmed.to_string()
        }
        _ => String::new(),
    }
}

/// Sanitize a wire-supplied HTTPS-only URL whose host must belong to a trusted Zalo/CDN domain.
pub(crate) fn sanitize_wire_zalo_https_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match url::Url::parse(trimmed) {
        Ok(u)
            if u.scheme() == "https"
                && u.host_str().is_some_and(crate::media::photo_host_allowed) =>
        {
            trimmed.to_string()
        }
        _ => String::new(),
    }
}

/// Extract a signed integer from `v[k]`, accepting numeric or string-encoded integers.
pub(crate) fn num_of(v: &Value, k: &str) -> i64 {
    match v.get(k) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

/// Extract a boolean flag from `v[k]`, accepting booleans, `0`/`1`, or `"1"`/`"true"`.
pub(crate) fn bool_of(v: &Value, k: &str) -> bool {
    match v.get(k) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => matches!(s.trim(), "1" | "true" | "TRUE"),
        _ => false,
    }
}

/// Borrow slice of `v[k]` when it is a JSON array.
pub(crate) fn arr_of<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v.get(k)
        .and_then(|x| x.as_array())
        .map_or(&[], Vec::as_slice)
}

/// Parse a string slice that may hold a JSON object/array (including up to 2x double-encoded JSON strings).
pub(crate) fn parse_json_str(raw: &str) -> Value {
    let trimmed = raw.trim();
    if !(trimmed.starts_with('{') || trimmed.starts_with('[') || trimmed.starts_with('"')) {
        return Value::Null;
    }
    let Ok(mut val) = serde_json::from_str::<Value>(trimmed) else {
        return Value::Null;
    };
    for _ in 0..2 {
        let next = match &val {
            Value::String(s) => {
                let inner = s.trim();
                if inner.starts_with('{') || inner.starts_with('[') {
                    serde_json::from_str::<Value>(inner).ok()
                } else {
                    None
                }
            }
            _ => None,
        };
        match next {
            Some(v) => val = v,
            None => break,
        }
    }
    if val.is_object() || val.is_array() {
        val
    } else {
        Value::Null
    }
}

/// Helper trait for clean `.non_empty()` chains on `String`.
pub(crate) trait StrNonEmpty {
    fn non_empty(self) -> Option<String>;
}

impl StrNonEmpty for String {
    fn non_empty(self) -> Option<String> {
        if self.trim().is_empty() {
            None
        } else {
            Some(self)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use zalo_domain::ports::storage::StoredHistoryRow;

    use super::message::message_from_history_row;

    #[test]
    fn wire_attachment_decoders_strip_unsafe_url_schemes() {
        let file_row = StoredHistoryRow {
            from: "them".into(),
            sender: "Peer".into(),
            sender_uid: "u2".into(),
            text: "doc.pdf".into(),
            ts: 1000,
            msg_id: "m1".into(),
            cli_msg_id: "c1".into(),
            msg_type: "share.file".into(),
            content:
                r#"{"title":"doc.pdf","href":"file:///etc/passwd","thumb":"javascript:alert(1)"}"#
                    .into(),
            starred: false,
            reactions: BTreeMap::new(),
            reaction_users: BTreeMap::new(),
            hidden: false,
            seen: None,
            delivered: None,
        };
        let msg = message_from_history_row(&file_row);
        let att = msg.attachment.expect("file attachment");
        assert!(att.href.is_empty());
        assert!(att.url.is_empty());
        assert!(att.thumb.is_empty());

        let voice_row = StoredHistoryRow {
            msg_type: "chat.voice".into(),
            content: r#"{"href":"zasset://localhost/thumb/evil.aac","duration":5}"#.into(),
            ..file_row
        };
        let v_msg = message_from_history_row(&voice_row);
        let v_att = v_msg.attachment.expect("voice attachment");
        assert!(v_att.href.is_empty());
        assert!(v_att.url.is_empty());
    }

    #[test]
    fn decode_file_attachment_preserves_bracket_and_multidot_filenames() {
        let base_row = StoredHistoryRow {
            from: "them".into(),
            sender: "Peer".into(),
            sender_uid: "u2".into(),
            text: "[Tệp]".into(),
            ts: 2000,
            msg_id: "m2".into(),
            cli_msg_id: "c2".into(),
            msg_type: "share.file".into(),
            content:
                r#"{"title":"[Invoice] report.v2.final.pdf","href":"https://f1.zdn.vn/abc.bin"}"#
                    .into(),
            starred: false,
            reactions: BTreeMap::new(),
            reaction_users: BTreeMap::new(),
            hidden: false,
            seen: None,
            delivered: None,
        };
        let msg = message_from_history_row(&base_row);
        let att = msg.attachment.expect("attachment");
        assert_eq!(att.title, "[Invoice] report.v2.final.pdf");

        // When title is a generic placeholder like [Tệp] but text has the bracketed filename, preserve text.
        let from_text_row = StoredHistoryRow {
            text: "[Invoice] report.v2.final.pdf".into(),
            content: r#"{"title":"[Tệp]","href":"https://f1.zdn.vn/abc.bin"}"#.into(),
            ..base_row.clone()
        };
        let msg2 = message_from_history_row(&from_text_row);
        assert_eq!(
            msg2.attachment.expect("att2").title,
            "[Invoice] report.v2.final.pdf"
        );

        // When both title and text are generic placeholders, fall back to URL filename.
        let fallback_row = StoredHistoryRow {
            text: "[File]".into(),
            content:
                r#"{"title":"[Tập tin]","href":"https://f1.zdn.vn/files/q1_summary.pdf?dl=1"}"#
                    .into(),
            ..base_row
        };
        let msg3 = message_from_history_row(&fallback_row);
        assert_eq!(msg3.attachment.expect("att3").title, "q1_summary.pdf");
    }
}
