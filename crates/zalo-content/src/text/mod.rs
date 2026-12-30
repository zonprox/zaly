//! Pure text extractors and action/tombstone decoders for Zaly messages.

pub mod bank_card;
pub mod code_voucher;
pub mod e2ee;
pub mod links;
pub mod location;
pub mod mentions;
pub mod phone;
pub mod quote;

use serde_json::Value;

pub use bank_card::{BankCardInfo, parse_bank_syntax, parse_bankcard_html};
pub use code_voucher::{TextCodeSegment, extract_voucher_codes, parse_text_code_and_vouchers};
pub use e2ee::{
    E2EE_PLACEHOLDER_VI, e2ee_preview_label, is_e2ee_ciphertext, is_e2ee_message,
    parse_sticker_bracket_code, sticker_id_from_url,
};
pub use links::{
    TextLinkPart, extract_first_url, extract_zalo_group_invite_link, host_of, is_meet_url,
    split_url_wrap_chunks, split_urls,
};
pub use location::{lat_lon_to_tile, parse_lat_lon};
pub use mentions::{MentionSegment, extract_outbound_mentions, split_mentions};
pub use phone::{PhoneMatch, extract_vn_phones, normalize_vn_phone};
pub use quote::{QuoteInfo, quote_fallback_label, quote_of};

/// Fold Vietnamese diacritics (precomposed NFC and combining NFD) to lowercase ASCII
/// for accent-insensitive search matching.
pub fn fold_vi_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        if matches!(
            ch,
            '\u{0300}'..='\u{036f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}'
        ) {
            continue;
        }
        let mapped = match ch {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
            | 'ặ' | 'ẳ' | 'ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => {
                'e'
            }
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
            | 'ợ' | 'ở' | 'ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => {
                'u'
            }
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
            'đ' => 'd',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Returns `true` when `s` looks like a serialized JSON object or array and parses cleanly.
pub fn looks_like_raw_json(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 2 {
        return false;
    }
    let is_obj = t.starts_with('{') && t.ends_with('}');
    let is_arr = t.starts_with('[') && t.ends_with(']') && t.contains("\":");
    if !is_obj && !is_arr {
        return false;
    }
    serde_json::from_str::<Value>(t)
        .map(|v| v.is_object() || v.is_array())
        .unwrap_or(false)
}

/// Parse `content` (JSON string, object, or up to 2x double-escaped JSON string) into [`Value`].
pub(crate) fn parse_jsonish(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut value: Value = serde_json::from_str(trimmed).ok()?;
    for _ in 0..2 {
        let next = match &value {
            Value::String(s) if looks_like_json_brackets(s) => {
                serde_json::from_str::<Value>(s.trim()).ok()
            }
            _ => None,
        };
        match next {
            Some(v) => value = v,
            None => break,
        }
    }
    Some(value)
}

fn looks_like_json_brackets(s: &str) -> bool {
    let t = s.trim();
    (t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']'))
}

fn parse_json_field(value: Option<&Value>) -> Option<Value> {
    match value? {
        Value::String(s) => parse_jsonish(s),
        other => Some(other.clone()),
    }
}

/// Returns `true` when text is a placeholder label requiring decoding from `content`.
pub fn should_decode_text(msg_type: &str, content: &str, text: &str) -> bool {
    let t = text.trim();
    t.is_empty()
        || t == "[Tin nhắn]"
        || matches!(
            msg_type.trim(),
            "chat.webcontent" | "chat.webcontent.v2" | "chat.list.action" | "group.poll"
        )
        || content_has_action(content)
}

fn content_has_action(content: &str) -> bool {
    parse_jsonish(content)
        .and_then(|v| {
            v.as_object()
                .and_then(|o| o.get("action"))
                .and_then(Value::as_str)
                .map(|a| !a.trim().is_empty())
        })
        .unwrap_or(false)
}

/// Decode system/action message text from JSON `content`.
///
/// - `msginfo.actionlist`: `%n$s` template in `params.msg.vi` (fallback `en`),
///   arguments from `params.highLightsV2[*].dpn` (fallback `params.args/values`).
/// - `chat.webcontent(.v2)`: `params.customMsg.msg.vi/en`.
/// - Other actions: `description`, then `title`.
///
/// Returns `None` when action-list has no template (caller uses fallback); other
/// undecodable cases return `fallback` as-is.
pub fn decode_action_text(msg_type: &str, content: &str, fallback: &str) -> Option<String> {
    match decode_action_text_inner(msg_type, content) {
        Some(text) => Some(text),
        None if is_action_list(content) => None,
        None if fallback.is_empty() => None,
        None => Some(fallback.to_string()),
    }
}

fn decode_action_text_inner(msg_type: &str, content: &str) -> Option<String> {
    let root = parse_jsonish(content)?;
    let obj = root.as_object()?;
    let msg_type = msg_type.trim().to_lowercase();
    let action = obj
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_lowercase();

    if action == "msginfo.actionlist" || msg_type == "group.poll" {
        if let Some(params) = parse_json_field(obj.get("params")) {
            if let Some(msg) = parse_json_field(params.get("msg"))
                && let Some(template) = localized_text(&msg)
            {
                let args = action_args(&params);
                let filled = normalize_action_text(&fill_template(&template, &args));
                if !filled.is_empty() {
                    return Some(filled);
                }
            }
            if msg_type == "group.poll"
                && let Some(q) = params
                    .pointer("/pollDetail/question")
                    .or_else(|| params.get("question"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return Some(format!("Bình chọn: {q}"));
            }
        }
        if action == "msginfo.actionlist" {
            return None;
        }
    }

    let is_webcontent = matches!(msg_type.as_str(), "chat.webcontent" | "chat.webcontent.v2");
    if is_webcontent {
        let params = parse_json_field(obj.get("params"));
        let custom = params
            .as_ref()
            .and_then(|p| parse_json_field(p.get("customMsg")))
            .or_else(|| parse_json_field(obj.get("customMsg")));
        if let Some(custom) = custom
            && let Some(msg) = parse_json_field(custom.get("msg"))
            && let Some(text) = localized_text(&msg)
        {
            return Some(normalize_action_text(&fill_template(&text, &[])));
        }
        let item = params
            .as_ref()
            .and_then(|p| p.get("item"))
            .or_else(|| obj.get("item"))
            .and_then(|v| parse_json_field(Some(v)))
            .filter(|v| !v.is_null());
        if let Some(item) = item {
            let text = ["description", "title"].iter().find_map(|key| {
                obj.get(*key)
                    .or_else(|| item.get(*key))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !looks_like_raw_json(s))
                    .map(str::to_string)
            });
            return Some(match text {
                Some(text) => normalize_action_text(&text),
                None => "Thẻ Zalo".to_string(),
            });
        }
        return None;
    }

    for key in ["description", "title"] {
        if let Some(text) = obj.get(key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() && !looks_like_raw_json(text) {
                return Some(normalize_action_text(text));
            }
        }
    }
    None
}

fn is_action_list(content: &str) -> bool {
    parse_jsonish(content)
        .and_then(|v| {
            v.as_object()
                .and_then(|o| o.get("action"))
                .and_then(Value::as_str)
                .map(|a| a.trim().eq_ignore_ascii_case("msginfo.actionlist"))
        })
        .unwrap_or(false)
}

fn localized_text(value: &Value) -> Option<String> {
    if let Value::String(s) = value {
        let t = s.trim();
        if !t.is_empty() && !looks_like_json_brackets(t) {
            return Some(t.to_string());
        }
    }
    let obj = parse_json_field(Some(value))?;
    let obj = obj.as_object()?;
    for key in ["vi", "en"] {
        if let Some(text) = obj.get(key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return Some(text.to_string());
            }
        }
    }
    None
}

fn push_arg(out: &mut Vec<String>, value: &Value) {
    match value {
        Value::String(s) => out.push(s.trim().to_string()),
        Value::Number(n) => out.push(n.to_string()),
        Value::Object(_) => {
            let arg = ["dpn", "value", "text", "name"]
                .iter()
                .find_map(|key| value.get(*key).and_then(Value::as_str))
                .map(str::trim)
                .unwrap_or("");
            out.push(arg.to_string());
        }
        _ => out.push(String::new()),
    }
}

fn action_args(params: &Value) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(hl) = parse_json_field(params.get("highLightsV2"))
        && let Some(arr) = hl.as_array()
    {
        for item in arr {
            push_arg(&mut args, item);
        }
    }
    if args.iter().all(|a| a.trim().is_empty()) {
        args.clear();
        for key in ["args", "values"] {
            if let Some(v) = parse_json_field(params.get(key))
                && let Some(arr) = v.as_array()
            {
                for item in arr {
                    push_arg(&mut args, item);
                }
            }
            if !args.is_empty() {
                break;
            }
        }
    }
    args
}

const MAX_TEMPLATE_OUTPUT_BYTES: usize = 64 * 1024;
const MAX_TEMPLATE_SUBSTITUTIONS: usize = 256;

fn push_bounded(out: &mut String, s: &str, max_bytes: usize) {
    let remaining = max_bytes.saturating_sub(out.len());
    if remaining == 0 {
        return;
    }
    if s.len() <= remaining {
        out.push_str(s);
        return;
    }
    let mut end = remaining;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    out.push_str(&s[..end]);
}

fn fill_template(template: &str, args: &[String]) -> String {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len().min(MAX_TEMPLATE_OUTPUT_BYTES));
    let mut subs = 0usize;
    let mut i = 0;
    while i < bytes.len() && out.len() < MAX_TEMPLATE_OUTPUT_BYTES {
        if bytes[i] == b'%' {
            let start = i + 1;
            let mut j = start;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > start
                && j + 1 < bytes.len()
                && bytes[j] == b'$'
                && matches!(bytes[j + 1], b's' | b'S')
            {
                if subs >= MAX_TEMPLATE_SUBSTITUTIONS {
                    break;
                }
                subs += 1;
                let n = template[start..j].parse::<usize>().unwrap_or(0);
                if n >= 1 && n <= args.len() {
                    push_bounded(&mut out, &args[n - 1], MAX_TEMPLATE_OUTPUT_BYTES);
                }
                i = j + 2;
                continue;
            }
        }
        let ch = template[i..].chars().next().expect("valid utf-8 boundary");
        if out.len() + ch.len_utf8() > MAX_TEMPLATE_OUTPUT_BYTES {
            break;
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn normalize_action_text(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut pending_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !collapsed.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if pending_space && !collapsed.is_empty() && !is_space_punct(ch) {
            collapsed.push(' ');
        }
        pending_space = false;
        collapsed.push(ch);
    }
    let mut chars: Vec<char> = collapsed.trim().chars().collect();
    while chars.len() > 1 {
        let last = chars[chars.len() - 1];
        let prev = chars[chars.len() - 2];
        if matches!((prev, last), ('?' | '!', '.') | ('.', '?' | '!')) {
            chars.remove(chars.len() - 2);
        } else {
            break;
        }
    }
    chars.into_iter().collect()
}

fn is_space_punct(ch: char) -> bool {
    matches!(ch, '.' | ',' | '!' | '?' | ':' | ';' | ')' | ']')
}

/// Deleted message IDs in `content` of a `chat.delete` record (supports array and single object).
pub fn deleted_ids_from_content(content: &str) -> Vec<String> {
    let Some(root) = parse_jsonish(content) else {
        return Vec::new();
    };
    let items: Vec<&Value> = if let Some(arr) = root.as_array() {
        arr.iter().collect()
    } else if root.is_object() {
        vec![&root]
    } else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        for key in [
            "globalDelMsgId",
            "clientDelMsgId",
            "globalMsgId",
            "msgId",
            "cliMsgId",
            "realMsgId",
        ] {
            let Some(value) = obj.get(key) else {
                continue;
            };
            let id = match value {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            if !id.is_empty() && id != "0" && !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// Recalled message IDs in `content` of a `chat.undo` record.
pub fn recalled_ids_from_content(content: &str) -> Vec<String> {
    fn collect(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(obj) => {
                for key in [
                    "globalMsgId",
                    "cliMsgId",
                    "msgId",
                    "clientMsgId",
                    "globalDelMsgId",
                    "clientDelMsgId",
                ] {
                    if let Some(value) = obj.get(key) {
                        let id = match value {
                            Value::String(s) => s.trim().to_string(),
                            Value::Number(n) => n.to_string(),
                            _ => String::new(),
                        };
                        if !id.is_empty() && id != "0" && !out.contains(&id) {
                            out.push(id);
                        }
                    }
                }
                for nested in ["params", "data", "content"] {
                    if let Some(child) = obj.get(nested) {
                        match child {
                            Value::String(s) => {
                                if let Some(parsed) = parse_jsonish(s) {
                                    collect(&parsed, out);
                                }
                            }
                            _ => collect(child, out),
                        }
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    collect(item, out);
                }
            }
            _ => {}
        }
    }
    let Some(root) = parse_jsonish(content) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    collect(&root, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decode_action_text_pin_unpin_and_reminder() {
        let pin = json!({
            "action": "msginfo.actionlist",
            "description": "",
            "href": "",
            "params": json!({
                "msg": {
                    "vi": "%1$s đã ghim tin nhắn %2$s.",
                    "en": "%1$s pinned %2$s."
                },
                "highLightsV2": [
                    {"uid": 636, "dpn": "Dô La"},
                    {"uid": 777, "dpn": "gì thế ku?"}
                ]
            }).to_string()
        })
        .to_string();
        assert_eq!(
            decode_action_text("webchat", &pin, "[Tin nhắn]").as_deref(),
            Some("Dô La đã ghim tin nhắn gì thế ku.")
        );

        let unpin = json!({
            "action": "msginfo.actionlist",
            "params": {
                "msg": {"vi": "%1$s đã bỏ ghim tin nhắn %2$s."},
                "highLightsV2": [{"dpn": "An"}, {"dpn": "nhé"}]
            }
        })
        .to_string();
        assert_eq!(
            decode_action_text("chat.list.action", &unpin, "[Tin nhắn]").as_deref(),
            Some("An đã bỏ ghim tin nhắn nhé.")
        );

        let reminder = json!({
            "action": "msginfo.actionlist",
            "params": {
                "msg": {"vi": "%1$s tạo nhắc hẹn mới %2$s - %3$s."},
                "highLightsV2": [{"dpn": "An"}, {"dpn": "Họp"}, {"dpn": "9:00"}]
            }
        })
        .to_string();
        assert_eq!(
            decode_action_text("webchat", &reminder, "[Tin nhắn]").as_deref(),
            Some("An tạo nhắc hẹn mới Họp - 9:00.")
        );
    }

    #[test]
    fn decode_action_text_missing_arg_leaves_no_placeholder() {
        let content = json!({
            "action": "msginfo.actionlist",
            "params": {
                "msg": {"vi": "%1$s đã ghim tin nhắn %2$s."},
                "highLightsV2": [{"dpn": "An"}]
            }
        })
        .to_string();
        let text =
            decode_action_text("webchat", &content, "[Tin nhắn]").expect("decoded remaining");
        assert_eq!(text, "An đã ghim tin nhắn.");
        assert!(!text.contains('%'));
    }

    #[test]
    fn decode_action_text_keeps_highlight_indexes_and_fallback_args() {
        let content = json!({
            "action": "msginfo.actionlist",
            "params": {
                "msg": {"vi": "%2$s"},
                "highLightsV2": [{}, {"dpn": "B"}]
            }
        })
        .to_string();
        assert_eq!(
            decode_action_text("webchat", &content, "[Tin nhắn]").as_deref(),
            Some("B")
        );

        let fallback = json!({
            "action": "msginfo.actionlist",
            "params": {
                "msg": {"vi": "%2$s"},
                "highLightsV2": [{}],
                "args": ["A", "B"]
            }
        })
        .to_string();
        assert_eq!(
            decode_action_text("webchat", &fallback, "[Tin nhắn]").as_deref(),
            Some("B")
        );
    }

    #[test]
    fn decode_action_text_webcontent_zinstant_and_fallback() {
        let zinstant = json!({
            "params": {
                "item": {"zinstantdata_id": "1", "data_url": "https://x", "type": 1}
            }
        })
        .to_string();
        assert_eq!(
            decode_action_text("chat.webcontent", &zinstant, "[Tin nhắn]").as_deref(),
            Some("Thẻ Zalo")
        );
        assert_eq!(
            decode_action_text("chat.webcontent.v2", &zinstant, "[Tin nhắn]").as_deref(),
            Some("Thẻ Zalo")
        );

        let web = json!({
            "params": json!({
                "customMsg": {"msg": {"vi": "Minh Anh đã đồng ý kết bạn"}}
            }).to_string()
        })
        .to_string();
        assert_eq!(
            decode_action_text("chat.webcontent", &web, "[Tin nhắn]").as_deref(),
            Some("Minh Anh đã đồng ý kết bạn")
        );

        assert_eq!(
            decode_action_text("webchat", "not json", "[Tin nhắn]").as_deref(),
            Some("[Tin nhắn]")
        );
        assert_eq!(
            decode_action_text("webchat", "", "raw").as_deref(),
            Some("raw")
        );
        let no_template = json!({"action": "msginfo.actionlist", "params": {}}).to_string();
        assert_eq!(
            decode_action_text("webchat", &no_template, "[Tin nhắn]"),
            None
        );
    }

    #[test]
    fn deleted_and_recalled_ids_extract_both_global_and_client_ids() {
        let content = r#"[{"actionType":0,"clientDelMsgId":987654321,"globalDelMsgId":8434473835257,"type":1,"uidFrom":1,"uidTo":2}]"#;
        let ids = deleted_ids_from_content(content);
        assert!(ids.contains(&"8434473835257".to_string()));
        assert!(ids.contains(&"987654321".to_string()));
        assert!(deleted_ids_from_content("garbage").is_empty());

        let recall = r#"{"params":"{\"globalMsgId\":111,\"cliMsgId\":\"222\",\"deleteMsg\":0}"}"#;
        let rec_ids = recalled_ids_from_content(recall);
        assert_eq!(rec_ids, vec!["111".to_string(), "222".to_string()]);
        assert!(should_decode_text("webchat", "", ""));
    }

    #[test]
    fn fill_template_bounds_output_amplification() {
        let tpl = "%1$s".repeat(500);
        let big_arg = "X".repeat(1024);
        let rendered = fill_template(&tpl, &[big_arg]);
        assert!(rendered.len() <= MAX_TEMPLATE_OUTPUT_BYTES);
    }
}
