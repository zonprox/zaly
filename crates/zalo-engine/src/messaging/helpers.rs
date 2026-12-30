//! Shared pure helpers for normalizing Zalo message content, mentions, OA hints, and group IDs.

use serde_json::Value;
use zalo_content::text::{
    decode_action_text as content_decode_action_text,
    deleted_ids_from_content as content_deleted_ids, looks_like_raw_json,
    recalled_ids_from_content as content_recalled_ids,
    should_decode_text as content_should_decode_text,
};

pub(crate) fn normalize_group_id(thread_id: &str) -> String {
    thread_id
        .trim()
        .strip_prefix("group/")
        .unwrap_or(thread_id.trim())
        .to_string()
}

pub(crate) fn media_label(msg_type: &str) -> &'static str {
    match msg_type {
        "chat.photo" => "[Ảnh]",
        "chat.sticker" => "[Sticker]",
        "chat.gif" => "[GIF]",
        "chat.location.new" | "chat.location" => "[Vị trí]",
        "chat.voice" | "chat.voice.msg" => "[Tin nhắn thoại]",
        "chat.video" | "chat.video.msg" => "[Video]",
        "chat.file" | "share.file" => "[Tệp]",
        "chat.doodle" => "[Hình vẽ]",
        "chat.recommended" => "[Cuộc gọi]",
        _ => "[Tin nhắn]",
    }
}

pub(crate) fn should_decode_text(msg_type: &str, content: &str, text: &str) -> bool {
    content_should_decode_text(msg_type, content, text)
}

pub(crate) fn decode_action_text(msg_type: &str, content: &str, fallback: &str) -> Option<String> {
    content_decode_action_text(msg_type, content, fallback)
}

pub(crate) fn parse_jsonish(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut value: Value = serde_json::from_str(trimmed).ok()?;
    for _ in 0..2 {
        let next = match &value {
            Value::String(s) => {
                let t = s.trim();
                if (t.starts_with('{') && t.ends_with('}'))
                    || (t.starts_with('[') && t.ends_with(']'))
                {
                    serde_json::from_str::<Value>(t).ok()
                } else {
                    None
                }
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

pub(crate) fn deleted_ids_from_content(content: &str) -> Vec<String> {
    content_deleted_ids(content)
}

pub(crate) fn recalled_ids_from_content(content: &str) -> Vec<String> {
    content_recalled_ids(content)
}

pub(crate) fn extract_mentions_from_msg(m: &Value) -> Option<Value> {
    fn pick_arr(v: &Value) -> Option<Value> {
        match v {
            Value::Array(arr) if !arr.is_empty() => Some(Value::Array(arr.clone())),
            Value::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    return None;
                }
                let parsed = serde_json::from_str::<Value>(t).ok()?;
                match parsed {
                    Value::Array(arr) if !arr.is_empty() => Some(Value::Array(arr)),
                    Value::Object(map) => {
                        for k in ["mentions", "mentionInfo", "ext"] {
                            if let Some(sub) = map.get(k)
                                && let Some(found) = pick_arr(sub)
                            {
                                return Some(found);
                            }
                        }
                        None
                    }
                    _ => None,
                }
            }
            Value::Object(map) => {
                for k in ["mentions", "mentionInfo", "ext"] {
                    if let Some(sub) = map.get(k)
                        && let Some(found) = pick_arr(sub)
                    {
                        return Some(found);
                    }
                }
                None
            }
            _ => None,
        }
    }

    for key in ["mentions", "mentionInfo", "propertyExt", "params"] {
        if let Some(v) = m.get(key)
            && let Some(found) = pick_arr(v)
        {
            return Some(found);
        }
    }
    None
}

pub(crate) fn is_plain_text_msg_type(msg_type: &str) -> bool {
    matches!(msg_type.trim(), "" | "webchat" | "text" | "chat.text")
}

#[cfg(test)]
pub(crate) fn embed_meta_in_content(
    content: Option<&Value>,
    quote: Option<&Value>,
    property_ext: Option<&Value>,
    mentions: Option<&Value>,
) -> String {
    embed_meta_in_content_inner(false, content, quote, property_ext, mentions)
}

pub(crate) fn embed_meta_in_content_typed(
    msg_type: &str,
    content: Option<&Value>,
    quote: Option<&Value>,
    property_ext: Option<&Value>,
    mentions: Option<&Value>,
) -> String {
    embed_meta_in_content_inner(
        is_plain_text_msg_type(msg_type),
        content,
        quote,
        property_ext,
        mentions,
    )
}

fn embed_meta_in_content_inner(
    plain_text: bool,
    content: Option<&Value>,
    quote: Option<&Value>,
    property_ext: Option<&Value>,
    mentions: Option<&Value>,
) -> String {
    let valid_quote = quote.filter(|q| match q {
        Value::Object(m) => !m.is_empty(),
        Value::String(s) => s.trim().starts_with('{'),
        _ => false,
    });
    let valid_prop = property_ext.filter(|p| !p.is_null());
    let valid_mentions: Option<Value> = mentions.and_then(|m| match m {
        Value::Array(a) if !a.is_empty() => Some(Value::Array(a.clone())),
        Value::String(s) => serde_json::from_str::<Value>(s.trim())
            .ok()
            .filter(|v| v.as_array().is_some_and(|a| !a.is_empty())),
        _ => None,
    });

    if valid_quote.is_none() && valid_prop.is_none() && valid_mentions.is_none() {
        return match content {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Null) | None => String::new(),
            Some(other) => other.to_string(),
        };
    }

    let array_to_map = |items: Vec<Value>| -> serde_json::Map<String, Value> {
        let mut m = items
            .first()
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if !items.is_empty() {
            m.insert("attaches".to_string(), Value::Array(items));
        }
        m
    };

    let mut map = match content {
        Some(Value::Object(o)) => o.clone(),
        Some(Value::Array(items)) => array_to_map(items.clone()),
        Some(Value::String(s)) if plain_text => {
            let mut m = serde_json::Map::new();
            if !s.is_empty() {
                m.insert("text".into(), Value::String(s.clone()));
            }
            m
        }
        Some(Value::String(s)) => match serde_json::from_str::<Value>(s.trim()) {
            Ok(Value::Object(o)) => o,
            Ok(Value::Array(items)) => array_to_map(items),
            _ => {
                let mut m = serde_json::Map::new();
                if !s.is_empty() {
                    m.insert("text".into(), Value::String(s.clone()));
                }
                m
            }
        },
        _ => serde_json::Map::new(),
    };
    if let Some(q) = valid_quote {
        let qv = match q {
            Value::String(s) => {
                serde_json::from_str::<Value>(s.trim()).unwrap_or_else(|_| q.clone())
            }
            _ => q.clone(),
        };
        map.insert("quote".to_string(), qv);
    }
    if let Some(p) = valid_prop {
        map.insert("propertyExt".to_string(), p.clone());
    }
    if let Some(ms) = valid_mentions {
        map.insert("mentions".to_string(), ms);
    }
    Value::Object(map).to_string()
}

pub(crate) fn embed_oa_extras_in_content(base: String, m: &Value) -> String {
    const OA_KEYS: [&str; 8] = [
        "attaches",
        "params",
        "extraData",
        "zinstantData",
        "zinstantMsg",
        "extInfo",
        "remains",
        "extra",
    ];
    let has_extra = OA_KEYS.iter().any(|k| {
        m.get(*k).is_some_and(|v| match v {
            Value::Null => false,
            Value::String(s) => !s.trim().is_empty(),
            Value::Array(a) => !a.is_empty(),
            Value::Object(o) => !o.is_empty(),
            _ => true,
        })
    });
    if !has_extra {
        return base;
    }
    let mut map = match serde_json::from_str::<Value>(base.trim()) {
        Ok(Value::Object(o)) => o,
        Ok(Value::Array(items)) => {
            let mut m0 = items
                .first()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if !items.is_empty() {
                m0.insert("attaches".to_string(), Value::Array(items));
            }
            m0
        }
        _ => {
            let mut m0 = serde_json::Map::new();
            if !base.trim().is_empty() {
                m0.insert("text".to_string(), Value::String(base.clone()));
            }
            m0
        }
    };
    for k in OA_KEYS {
        if let Some(v) = m.get(k) {
            let usable = match v {
                Value::Null => false,
                Value::String(s) => !s.trim().is_empty(),
                Value::Array(a) => !a.is_empty(),
                Value::Object(o) => !o.is_empty(),
                _ => true,
            };
            if usable {
                map.entry(k.to_string()).or_insert_with(|| v.clone());
            }
        }
    }
    if let Some(first) = map
        .get("attaches")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
        .cloned()
    {
        for k in ["title", "description", "thumb", "href", "action", "params"] {
            if let Some(v) = first.get(k)
                && !v.is_null()
                && v.as_str().map(|s| !s.trim().is_empty()).unwrap_or(true)
            {
                map.entry(k.to_string()).or_insert_with(|| v.clone());
            }
        }
    }
    Value::Object(map).to_string()
}

pub(crate) fn object_content_text(o: &serde_json::Map<String, Value>, msg_type: &str) -> String {
    let action = o.get("action").and_then(Value::as_str).unwrap_or("").trim();
    let is_rtf = action.eq_ignore_ascii_case("rtf");
    let is_contact = action.eq_ignore_ascii_case("recommened.user")
        || action.eq_ignore_ascii_case("recommend.user")
        || matches!(msg_type, "chat.contact" | "chat.vcard");
    let non_empty = |k: &str| {
        o.get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !looks_like_raw_json(s))
            .map(str::to_string)
    };
    if is_contact {
        let cap_from_desc = o
            .get("description")
            .and_then(Value::as_str)
            .filter(|s| looks_like_raw_json(s))
            .and_then(|s| serde_json::from_str::<Value>(s.trim()).ok())
            .and_then(|v| {
                v.get("caption")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|c| !c.is_empty() && !looks_like_raw_json(c))
                    .map(str::to_string)
            });
        return cap_from_desc
            .or_else(|| non_empty("title").map(|nm| format!("[Danh thiếp] {nm}")))
            .unwrap_or_else(|| "[Danh thiếp]".to_string());
    }
    if action.eq_ignore_ascii_case("zinstant.bankcard") {
        return "[Tài khoản ngân hàng]".to_string();
    }
    let action_low = action.to_ascii_lowercase();
    let raw_title = o
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let is_call = action_low.contains("call")
        || raw_title.eq_ignore_ascii_case("sendBubbleMessage")
        || raw_title.eq_ignore_ascii_case("sendGroupCallMessage");
    if is_call {
        return non_empty("description")
            .filter(|d| {
                !d.eq_ignore_ascii_case("sendBubbleMessage")
                    && !d.eq_ignore_ascii_case("sendGroupCallMessage")
            })
            .unwrap_or_else(|| "[Cuộc gọi]".to_string());
    }
    let found = if is_rtf {
        non_empty("title").or_else(|| non_empty("description"))
    } else {
        non_empty("description").or_else(|| non_empty("title"))
    };
    found.unwrap_or_else(|| media_label(msg_type).to_string())
}

pub(crate) fn content_value_text(content: Option<&Value>, msg_type: &str) -> String {
    match content {
        Some(Value::Object(o)) => object_content_text(o, msg_type),
        Some(Value::Array(items)) => items
            .first()
            .and_then(Value::as_object)
            .map(|o| object_content_text(o, msg_type))
            .unwrap_or_else(|| media_label(msg_type).to_string()),
        Some(Value::String(t)) => {
            if !is_plain_text_msg_type(msg_type) {
                let trimmed = t.trim();
                if (trimmed.starts_with('[') || trimmed.starts_with('{'))
                    && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
                {
                    match parsed {
                        Value::Object(o) => return object_content_text(&o, msg_type),
                        Value::Array(items) => {
                            if let Some(o) = items.first().and_then(Value::as_object) {
                                return object_content_text(o, msg_type);
                            }
                        }
                        _ => {}
                    }
                }
            }
            t.clone()
        }
        _ => String::new(),
    }
}

pub(crate) fn friend_is_oa(f: &Value, _name: &str, ftype: i64) -> bool {
    if ftype != 0 {
        return true;
    }
    let truthy = |k: &str| match f.get(k) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        Some(Value::String(s)) => !s.is_empty() && s != "0",
        _ => false,
    };
    let has_oa_info = f
        .get("oaInfo")
        .map(|v| v.is_object() && !v.as_object().map(|o| o.is_empty()).unwrap_or(true))
        .unwrap_or(false);
    truthy("isOfficial")
        || truthy("isOA")
        || truthy("oa")
        || truthy("officialAccount")
        || has_oa_info
}

pub(crate) fn content_hints_oa(msg_type: &str, content: &str) -> bool {
    if is_plain_text_msg_type(msg_type)
        || content.contains("zinstant.bankcard")
        || content.contains("\"bankcard\"")
    {
        return false;
    }
    let is_card = msg_type == "chat.webcontent"
        || msg_type == "chat.webcontent.v2"
        || msg_type == "chat.list.action"
        || content.contains("zinstantData")
        || content.contains("zinstantMsg")
        || content.contains("l.a.header.only");
    if !is_card {
        return false;
    }
    content.contains("oaId")
        || content.contains("\"bizId\"")
        || content.contains("oa.zalo.me")
        || content.contains("official-account")
        || content.contains("broadcastId")
        || content.contains("zinst-stc.zadn.vn")
        || content.contains("zinstantdata_id")
        || content.contains("l.a.header.only")
}

pub(crate) fn group_history_text(msg_type: &str, content: &Value) -> Option<String> {
    if msg_type.trim().eq_ignore_ascii_case("chat.delete") {
        return None;
    }
    let raw = match content {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let mut text = match content {
        Value::String(t) => t.clone(),
        Value::Object(o) => object_content_text(o, msg_type),
        _ => String::new(),
    };
    let plain_string = is_plain_text_msg_type(msg_type) && matches!(content, Value::String(_));
    if !plain_string
        && should_decode_text(msg_type, &raw, &text)
        && let Some(decoded) = decode_action_text(msg_type, &raw, &text)
        && !decoded.trim().is_empty()
    {
        text = decoded;
    }
    if text.trim().is_empty() {
        text = media_label(msg_type).to_string();
    }
    Some(text)
}
