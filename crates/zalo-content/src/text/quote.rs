//! Reply / quote payload parser for chat messages.

use serde_json::Value;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::message::Message;

use super::{e2ee_preview_label, is_e2ee_ciphertext, looks_like_raw_json};

/// Normalized quote metadata rendered inside a message bubble.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct QuoteInfo {
    pub owner: String,
    pub owner_id: String,
    pub msg: String,
    pub msg_id: String,
    pub cli_id: String,
    pub cli_msg_type: i64,
    pub ts: i64,
}

/// Localized fallback label for quoted non-text messages by Zalo `cliMsgType`.
pub fn quote_fallback_label(cli_msg_type: i64, lang: Lang) -> &'static str {
    match cli_msg_type {
        31 => t(lang, "[Tin nhắn thoại]", "[Voice message]"),
        32 | 37 => t(lang, "[Hình ảnh]", "[Photo]"),
        36 => "[Sticker]",
        38 => t(lang, "[Danh thiếp]", "[Contact]"),
        40 => t(lang, "[Liên kết]", "[Link]"),
        43 => t(lang, "[Vị trí]", "[Location]"),
        44 => "[Video]",
        46 => t(lang, "[Tệp]", "[File]"),
        49 => "[GIF]",
        52 | 61 => t(lang, "[Nội dung chia sẻ]", "[Shared content]"),
        _ => "",
    }
}

/// Parse raw JSON content (`quote` / `quoted` / `reply`) into [`QuoteInfo`].
pub(crate) fn parse_quote(content: &Value, lang: Lang) -> Option<QuoteInfo> {
    let raw = content
        .get("quote")
        .or_else(|| content.get("quoted"))
        .or_else(|| content.get("reply"))?;
    let obj = match raw {
        Value::Object(_) => raw.clone(),
        Value::String(s) => {
            let t = s.trim();
            if !t.starts_with('{') {
                return None;
            }
            serde_json::from_str::<Value>(t).ok()?
        }
        _ => return None,
    };
    let text = |keys: &[&str]| -> String {
        for k in keys {
            if let Some(v) = obj.get(*k) {
                match v {
                    Value::String(s) if !s.trim().is_empty() => return s.trim().to_string(),
                    Value::Number(n) => return n.to_string(),
                    _ => {}
                }
            }
        }
        String::new()
    };
    let owner = text(&["owner", "ownerName", "fromD", "name", "username"]);
    let owner_id = text(&["ownerId", "fromUid", "qmsgOwner"]);
    let msg_id = text(&["globalMsgId", "msgId", "qmsgId"]);
    let cli_id = text(&["cliMsgId", "qmsgCliId", "clientId"]);
    let cli_msg_type = obj
        .get("cliMsgType")
        .or_else(|| obj.get("qmsgType"))
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))
        .unwrap_or(0);
    let mut msg = text(&["msg", "text", "message", "content", "partialQuote"]);
    if msg.is_empty() {
        msg = text(&["title", "description"]);
    }
    if msg.is_empty()
        && let Some(att_str) = obj
            .get("attach")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
        && let Ok(att_v) = serde_json::from_str::<Value>(att_str.trim())
    {
        msg = att_v
            .get("title")
            .or_else(|| att_v.get("description"))
            .or_else(|| att_v.get("href"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
    }
    if is_e2ee_ciphertext(&msg) {
        msg = e2ee_preview_label(lang).to_string();
    }
    if msg.is_empty() {
        let fb = quote_fallback_label(cli_msg_type, lang);
        if !fb.is_empty() {
            msg = fb.to_string();
        }
    }
    let ts = match obj
        .get("ts")
        .or_else(|| obj.get("time"))
        .or_else(|| obj.get("msgTime"))
    {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    };
    if owner.is_empty() && msg.is_empty() && ts == 0 && msg_id.is_empty() && cli_id.is_empty() {
        return None;
    }
    Some(QuoteInfo {
        owner,
        owner_id,
        msg,
        msg_id,
        cli_id,
        cli_msg_type,
        ts,
    })
}

/// Resolve [`QuoteInfo`] from pre-parsed `m.quote`, falling back to `m.raw` only when `m.quote` is `None`.
pub fn quote_of(m: &Message, lang: Lang) -> Option<QuoteInfo> {
    if let Some(ref qm) = m.quote {
        let mut msg = qm.msg.trim().to_string();
        if is_e2ee_ciphertext(&msg) {
            msg = e2ee_preview_label(lang).to_string();
        }
        if (!qm.media_type.trim().is_empty() || msg.contains("qrCodeUrl"))
            && looks_like_raw_json(&msg)
        {
            msg.clear();
        }
        let cli_msg_type = qm.media_type.trim().parse::<i64>().unwrap_or(0);
        if msg.is_empty() {
            let fb = match qm.media_type.trim() {
                "photo" | "image" | "chat.photo" => t(lang, "[Hình ảnh]", "[Photo]"),
                "video" | "chat.video.msg" => "[Video]",
                "gif" | "chat.gif" => "[GIF]",
                "sticker" | "chat.sticker" => "[Sticker]",
                "voice" | "chat.voice" => t(lang, "[Tin nhắn thoại]", "[Voice message]"),
                "file" | "share.file" | "chat.file" => t(lang, "[Tệp]", "[File]"),
                "location" | "chat.location.new" => t(lang, "[Vị trí]", "[Location]"),
                "contact" | "recommend.user" | "recommened.user" => {
                    t(lang, "[Danh thiếp]", "[Contact]")
                }
                "link" | "recommened.link" => t(lang, "[Liên kết]", "[Link]"),
                _ => quote_fallback_label(cli_msg_type, lang),
            };
            if !fb.is_empty() {
                msg = fb.to_string();
            }
        }
        if !qm.owner.is_empty()
            || !qm.owner_id.is_empty()
            || !msg.is_empty()
            || qm.ts != 0
            || !qm.msg_id.is_empty()
            || !qm.cli_id.is_empty()
            || !qm.thumb.is_empty()
        {
            return Some(QuoteInfo {
                owner: qm.owner.clone(),
                owner_id: qm.owner_id.clone(),
                msg,
                msg_id: qm.msg_id.clone(),
                cli_id: qm.cli_id.clone(),
                cli_msg_type,
                ts: qm.ts,
            });
        }
        return None;
    }
    let t = m.raw.trim_start();
    if !t.starts_with('{') {
        return None;
    }
    let v = serde_json::from_str::<Value>(&m.raw).ok()?;
    parse_quote(&v, lang)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zalo_domain::model::message::QuoteMeta;

    #[test]
    fn quote_of_prefers_preparsed_quote_meta_without_reparsing_raw_json() {
        let m = Message {
            raw: "not-even-valid-json{{{".into(),
            quote: Some(QuoteMeta {
                owner: "Minh".into(),
                owner_id: "100001".into(),
                msg: "".into(),
                msg_id: "m99".into(),
                cli_id: "c99".into(),
                ts: 1_700_000_000_000,
                thumb: "https://example.com/t.jpg".into(),
                media_type: "photo".into(),
            }),
            ..Default::default()
        };
        let q = quote_of(&m, Lang::Vi).expect("pre-parsed quote used");
        assert_eq!(q.owner, "Minh");
        assert_eq!(q.owner_id, "100001");
        assert_eq!(q.msg_id, "m99");
        assert_eq!(q.msg, "[Hình ảnh]");
    }

    #[test]
    fn quote_of_sanitizes_e2ee_ciphertext_to_localized_label() {
        let m = Message {
            quote: Some(QuoteMeta {
                owner: "An".into(),
                msg: "AjMKIQXRwGOJ7KZ5omsfg/jL2Ly2cd3iLHkIVPSA3ZvzzlV6IBAOGAMiIAVJYSCRjLYLVLuteV0jUQsi71FHVo1aCMz71sf4i96/7Kb/OYpXVjQ=".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            quote_of(&m, Lang::Vi).expect("vi quote").msg,
            "[Tin nhắn mã hoá đầu cuối]"
        );
        assert_eq!(
            quote_of(&m, Lang::En).expect("en quote").msg,
            "[End-to-end encrypted message]"
        );
    }
}
