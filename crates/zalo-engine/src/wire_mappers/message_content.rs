//! Internal helpers for quote metadata, mentions, RAM compaction, photo grouping, and recall capture extraction.

use serde_json::Value;
use zalo_content::text::looks_like_raw_json;
use zalo_content::text::quote::quote_of;
use zalo_domain::i18n::Lang;
use zalo_domain::model::PhotoGroupMeta;
use zalo_domain::model::message::{
    Attachment, FolderAttachmentMeta, MentionSpan, Message, QuoteMeta,
};

use super::{bool_of, num_of, parse_json_str, str_of};

pub(crate) fn parse_mentions_value(raw: &Value) -> Vec<MentionSpan> {
    let owned_arr;
    let arr: &[Value] = match raw {
        Value::Array(a) => a.as_slice(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Vec::new();
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(Value::Array(a)) => {
                    owned_arr = a;
                    owned_arr.as_slice()
                }
                _ => return Vec::new(),
            }
        }
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let uid = match obj.get("uid") {
            Some(Value::String(s)) => s.trim().to_string(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        let parse_usize = |val: Option<&Value>| -> Option<usize> {
            match val {
                Some(Value::Number(n)) => n.as_u64().map(|x| x as usize),
                Some(Value::String(s)) => s.trim().parse::<usize>().ok(),
                _ => None,
            }
        };
        let Some(pos) = parse_usize(obj.get("pos")) else {
            continue;
        };
        let Some(len) = parse_usize(obj.get("len")) else {
            continue;
        };
        if uid.is_empty() || len == 0 {
            continue;
        }
        out.push(MentionSpan { uid, pos, len });
    }
    out.sort_by(|a, b| a.pos.cmp(&b.pos).then_with(|| b.len.cmp(&a.len)));
    out.dedup();
    out
}

pub(crate) fn extract_mentions(v: &Value, c: &Value) -> Vec<MentionSpan> {
    if let Some(raw) = c.get("mentions") {
        let spans = parse_mentions_value(raw);
        if !spans.is_empty() {
            return spans;
        }
    }
    if let Some(raw) = c.pointer("/propertyExt/mentions") {
        let spans = parse_mentions_value(raw);
        if !spans.is_empty() {
            return spans;
        }
    }
    if let Some(Value::String(s)) = c.get("propertyExt") {
        let ext = parse_json_str(s);
        if let Some(raw) = ext.get("mentions") {
            let spans = parse_mentions_value(raw);
            if !spans.is_empty() {
                return spans;
            }
        }
    }
    if let Some(raw) = v.get("mentions") {
        let spans = parse_mentions_value(raw);
        if !spans.is_empty() {
            return spans;
        }
    }
    Vec::new()
}

fn raw_needed_by_ui(raw: &str) -> bool {
    const UI_KEYS: &[&str] = &[
        "quote",
        "href",
        "oriUrl",
        "thumb",
        "groupLayoutId",
        "decorInfo",
        "templateId=11397",
        "action.group.create.reminder",
        "msginfo.actionlist",
        "poll",
        "creator",
        "recommened.link",
        "duration",
        "voiceDuration",
        "width",
        "height",
        "params",
        "highlight",
    ];
    UI_KEYS.iter().any(|k| raw.contains(k))
}

fn normalize_folder_fdata(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "{}" || trimmed == "null" || trimmed == "[]" {
        return None;
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Null) => None,
        Ok(Value::Object(map)) => {
            if map.is_empty()
                || (map.len() == 1 && map.get("fileCount").and_then(|v| v.as_u64()) == Some(0))
            {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Ok(Value::Array(arr)) => (!arr.is_empty()).then(|| trimmed.to_string()),
        Ok(Value::String(s)) => {
            let inner = s.trim();
            if inner.is_empty() || inner == "{}" || inner == "null" || inner == "[]" {
                None
            } else {
                Some(inner.to_string())
            }
        }
        Ok(_) => None,
        Err(_) => (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            .then(|| trimmed.to_string()),
    }
}

pub(crate) fn extract_folder_meta(kind: &str, c: &Value) -> Option<FolderAttachmentMeta> {
    if !matches!(kind, "share.file" | "chat.file") {
        return None;
    }
    let params = match c.get("params") {
        Some(Value::String(s)) => parse_json_str(s),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    let f_type = params
        .get("fType")
        .or_else(|| c.get("fType"))
        .and_then(|x| x.as_i64().or_else(|| x.as_str()?.trim().parse().ok()))
        .unwrap_or(0);
    if f_type != 1 {
        return None;
    }
    let file_count = params
        .get("fileCount")
        .or_else(|| c.get("fileCount"))
        .and_then(|x| x.as_u64().or_else(|| x.as_str()?.trim().parse().ok()))
        .unwrap_or(0) as usize;
    let raw_fdata = match params.get("fdata").or_else(|| c.get("fdata")) {
        Some(Value::String(s)) => s.clone(),
        Some(v @ (Value::Object(_) | Value::Array(_))) => v.to_string(),
        _ => String::new(),
    };
    let fdata_json = normalize_folder_fdata(&raw_fdata).unwrap_or_default();
    if file_count == 0 && fdata_json.is_empty() {
        return None;
    }
    Some(FolderAttachmentMeta {
        file_count,
        fdata_json,
        local_source_dir: None,
    })
}

pub(crate) fn compact_raw_for_ram(content: String, has_rich: bool) -> String {
    if has_rich && content.len() > 2048 && !raw_needed_by_ui(&content) {
        String::new()
    } else {
        content
    }
}

fn quote_fallback_for_media_type(cli_msg_type: i64, media_type: &str) -> &'static str {
    match cli_msg_type {
        31 => "[Tin nhắn thoại]",
        32 | 37 => "[Hình ảnh]",
        36 => "[Sticker]",
        38 => "[Danh thiếp]",
        40 => "[Liên kết]",
        43 => "[Vị trí]",
        44 => "[Video]",
        46 => "[Tệp]",
        49 => "[GIF]",
        52 | 61 => "[Nội dung chia sẻ]",
        _ => match media_type {
            "chat.voice" | "chat.voice.msg" | "voice" => "[Tin nhắn thoại]",
            "chat.photo" | "chat.doodle" | "photo" | "image" => "[Hình ảnh]",
            "chat.sticker" | "sticker" => "[Sticker]",
            "chat.contact" | "chat.vcard" | "contact" => "[Danh thiếp]",
            "chat.recommended" | "chat.link" | "link" => "[Liên kết]",
            "chat.location" | "chat.location.new" | "location" => "[Vị trí]",
            "chat.video" | "chat.video.msg" | "video" => "[Video]",
            "share.file" | "chat.file" | "file" => "[Tệp]",
            "chat.gif" | "gif" => "[GIF]",
            "chat.webcontent" | "chat.webcontent.v2" => "[Nội dung chia sẻ]",
            _ => "",
        },
    }
}

pub(crate) fn parse_quote_meta(content: &Value) -> Option<QuoteMeta> {
    let raw = content
        .get("quote")
        .or_else(|| content.get("quoted"))
        .or_else(|| content.get("reply"))?;
    let owned_obj;
    let obj = match raw {
        Value::Object(_) => raw,
        Value::String(s) => {
            let t = s.trim();
            if !t.starts_with('{') {
                return None;
            }
            owned_obj = serde_json::from_str::<Value>(t).ok()?;
            if !owned_obj.is_object() {
                return None;
            }
            &owned_obj
        }
        _ => return None,
    };

    let read_text = |keys: &[&str]| -> String {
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

    let owner = read_text(&["owner", "ownerName", "fromD", "name", "username"]);
    let owner_id = read_text(&["ownerId", "fromUid", "qmsgOwner"]);
    let msg_id = read_text(&["globalMsgId", "msgId", "qmsgId"]);
    let cli_id = read_text(&["cliMsgId", "qmsgCliId", "clientId"]);
    let cli_msg_type = obj
        .get("cliMsgType")
        .or_else(|| obj.get("qmsgType"))
        .and_then(|v| v.as_i64().or_else(|| v.as_str()?.trim().parse().ok()))
        .unwrap_or(0);
    let mut media_type = read_text(&["mediaType", "cliMsgType", "qmsgType", "msgType"]);

    let att_v: Option<Value> = match obj.get("attach") {
        Some(Value::String(s)) if !s.trim().is_empty() => {
            serde_json::from_str::<Value>(s.trim()).ok()
        }
        Some(v @ Value::Object(_)) => Some(v.clone()),
        _ => None,
    };

    let mut thumb = read_text(&["thumb"]);
    if thumb.is_empty()
        && let Some(av) = att_v.as_ref()
    {
        thumb = av
            .get("thumb")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
    }
    if media_type.is_empty()
        && let Some(av) = att_v.as_ref()
    {
        media_type = av
            .get("mediaType")
            .or_else(|| av.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
    }

    let mut msg = read_text(&["msg", "text", "message", "content", "partialQuote"]);
    let is_structured_quote =
        cli_msg_type != 0 || !media_type.is_empty() || att_v.is_some() || msg.contains("qrCodeUrl");
    if is_structured_quote && looks_like_raw_json(&msg) {
        let jv = parse_json_str(&msg);
        let extracted = str_of(&jv, "caption");
        msg = if !extracted.trim().is_empty() && !looks_like_raw_json(&extracted) {
            extracted.trim().to_string()
        } else {
            String::new()
        };
    }
    if msg.is_empty() {
        let cand = read_text(&["title", "description"]);
        if !looks_like_raw_json(&cand) {
            msg = cand;
        }
    }
    if msg.is_empty()
        && let Some(av) = att_v.as_ref()
    {
        let cand = av
            .get("title")
            .or_else(|| av.get("description"))
            .or_else(|| av.get("href"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !looks_like_raw_json(&cand) {
            msg = cand;
        }
    }
    if msg.is_empty() {
        let fb = quote_fallback_for_media_type(cli_msg_type, &media_type);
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

    if owner.is_empty()
        && owner_id.is_empty()
        && msg.is_empty()
        && ts == 0
        && msg_id.is_empty()
        && cli_id.is_empty()
        && thumb.is_empty()
    {
        return None;
    }

    Some(QuoteMeta {
        owner,
        owner_id,
        msg,
        msg_id,
        cli_id,
        ts,
        thumb,
        media_type,
    })
}

pub(crate) fn sticker_url_hint(att: &Attachment) -> Option<String> {
    if !matches!(att.kind.as_str(), "gif" | "image") {
        return None;
    }
    for cand in [&att.href, &att.url, &att.thumb] {
        let u = cand.trim();
        if u.is_empty() {
            continue;
        }
        let low = u.to_ascii_lowercase();
        if (low.contains("zadn.vn") || low.contains("zaloapp.com"))
            && (low.contains("emoticon") || low.contains("sticker"))
        {
            return Some(u.to_string());
        }
    }
    None
}

pub(crate) fn is_groupable_photo(m: &Message) -> bool {
    if !matches!(
        m.kind.as_str(),
        "chat.photo" | "chat.video.msg" | "chat.video"
    ) || m.sticker.is_some()
        || m.rich.is_some()
        || m.hidden
    {
        return false;
    }
    let Some(att) = m.attachment.as_ref() else {
        return false;
    };
    if !matches!(att.kind.as_str(), "image" | "video") {
        return false;
    }
    if sticker_url_hint(att).is_some() {
        return false;
    }
    m.quote.is_none() && quote_of(m, Lang::Vi).is_none()
}

pub(crate) fn photo_group_meta(raw: &str) -> Option<PhotoGroupMeta> {
    let t = raw.trim();
    if t.is_empty() || !t.starts_with('{') {
        return None;
    }
    let v = serde_json::from_str::<Value>(t).ok()?;
    let read_str = |obj: &Value, keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(val) = obj.get(*k) {
                let s = match val {
                    Value::String(s) => s.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                };
                if !s.is_empty() && s != "0" {
                    return Some(s);
                }
            }
        }
        None
    };
    let read_idx = |obj: &Value| -> usize {
        for k in ["id_in_group", "idInGroup"] {
            if let Some(val) = obj.get(k)
                && let Some(n) = val
                    .as_u64()
                    .or_else(|| val.as_str().and_then(|s| s.parse::<u64>().ok()))
            {
                return n as usize;
            }
        }
        0
    };
    let params = match v.get("params") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        Some(p @ Value::Object(_)) => p.clone(),
        _ => Value::Null,
    };
    let group_id = read_str(&params, &["group_layout_id", "groupLayoutId"])
        .or_else(|| read_str(&v, &["group_layout_id", "groupLayoutId"]))
        .or_else(|| {
            v.get("extMsgProp")
                .and_then(|x| match x {
                    Value::String(s) => serde_json::from_str::<Value>(s).ok(),
                    other => Some(other.clone()),
                })
                .and_then(|ext| {
                    ext.pointer("/groupMediaMsg/groupLayoutId")
                        .and_then(|g| match g {
                            Value::String(s) => Some(s.trim().to_string()),
                            Value::Number(n) => Some(n.to_string()),
                            _ => None,
                        })
                })
                .filter(|s| !s.is_empty() && s != "0")
        })?;
    let total = read_idx(&params).max(read_idx(&v));
    Some(PhotoGroupMeta { group_id, total })
}

pub(crate) fn photo_caption_of(m: &Message) -> String {
    let clean = |s: &str| -> Option<String> {
        let t = s.trim();
        if t.is_empty()
            || looks_like_raw_json(t)
            || matches!(
                t,
                "[Ảnh]" | "[Hình ảnh]" | "[Video]" | "[GIF]" | "[Tin nhắn]"
            )
        {
            None
        } else {
            Some(t.to_string())
        }
    };
    if let Some(att) = m.attachment.as_ref() {
        if let Some(c) = clean(&att.detail) {
            return c;
        }
        if let Some(c) = clean(&att.title) {
            return c;
        }
    }
    if let Some(c) = clean(&m.text) {
        return c;
    }
    String::new()
}

pub(crate) struct CapturedRecallPayload {
    pub text: String,
    pub orig_type: String,
    pub file_title: String,
    pub file_url: String,
    pub file_size: i64,
    pub media_url: String,
    pub media_thumb: String,
    pub media_is_video: bool,
}

fn extract_captured_from_obj(cv: &Value, effective_type: &str, out: &mut CapturedRecallPayload) {
    let t_txt = str_of(cv, "text");
    if !t_txt.trim().is_empty() && t_txt.trim() != "Tin nhắn đã được thu hồi" {
        out.text = t_txt.trim().to_string();
    }
    let href = str_of(cv, "href");
    let title = str_of(cv, "title");
    let desc = str_of(cv, "description");
    let thumb = str_of(cv, "thumb");
    let params_raw = str_of(cv, "params");
    let params_v = serde_json::from_str::<Value>(&params_raw).ok();

    let is_file = effective_type == "share.file"
        || effective_type == "chat.file"
        || (!href.is_empty() && href.contains("dlfl.vn"));
    let is_video = effective_type == "chat.video.msg"
        || href.to_ascii_lowercase().contains(".mp4")
        || href.contains("video");
    let is_photo = effective_type == "chat.photo"
        || effective_type == "chat.gif"
        || effective_type == "chat.doodle"
        || (!href.is_empty()
            && !is_file
            && !is_video
            && effective_type != "chat.voice"
            && effective_type != "chat.voice.msg"
            && (href.contains("zdn.vn") || !thumb.is_empty()));
    let is_voice = effective_type == "chat.voice" || effective_type == "chat.voice.msg";
    let is_sticker = matches!(effective_type, "chat.sticker" | "9" | "36");

    if is_file && !href.is_empty() {
        out.file_url = href;
        out.file_title = if title.trim().is_empty() {
            "Tệp đính kèm".to_string()
        } else {
            title.trim().to_string()
        };
        if let Some(pv) = params_v.as_ref() {
            out.file_size = num_of(pv, "fileSize");
        }
    } else if is_voice && !href.is_empty() {
        out.file_url = href;
        out.file_title = if title.trim().is_empty() {
            "Tin nhắn thoại".to_string()
        } else {
            title.trim().to_string()
        };
        if out.text.is_empty() {
            out.text = "[Tin nhắn thoại]".to_string();
        }
    } else if is_sticker {
        if out.text.is_empty() {
            out.text = "[Sticker]".to_string();
        }
        if !thumb.is_empty() || !href.is_empty() {
            out.media_url = if !href.is_empty() {
                href
            } else {
                thumb.clone()
            };
            out.media_thumb = thumb;
        }
    } else if is_video && (!href.is_empty() || !thumb.is_empty()) {
        out.media_is_video = true;
        out.media_url = if !href.is_empty() {
            href
        } else {
            thumb.clone()
        };
        out.media_thumb = thumb;
    } else if is_photo && (!href.is_empty() || !thumb.is_empty()) {
        let hd = params_v
            .as_ref()
            .map(|pv| {
                for k in ["hd", "hdUrl", "oriUrl", "rawUrl"] {
                    let u = str_of(pv, k);
                    if !u.is_empty() {
                        return u;
                    }
                }
                String::new()
            })
            .unwrap_or_default();
        out.media_url = if !hd.is_empty() {
            hd
        } else if !href.is_empty() {
            href
        } else {
            thumb.clone()
        };
        out.media_thumb = if !thumb.is_empty() {
            thumb
        } else {
            out.media_url.clone()
        };
    }

    if out.text.is_empty() || out.text == "Tin nhắn đã được thu hồi" {
        if !title.trim().is_empty() {
            out.text = title.trim().to_string();
        } else if !desc.trim().is_empty() {
            out.text = desc.trim().to_string();
        }
    }
}

pub(crate) fn extract_captured_payload(
    msg_type: &str,
    raw_text: &str,
    content: &str,
) -> CapturedRecallPayload {
    let mut out = CapturedRecallPayload {
        text: raw_text.trim().to_string(),
        orig_type: String::new(),
        file_title: String::new(),
        file_url: String::new(),
        file_size: 0,
        media_url: String::new(),
        media_thumb: String::new(),
        media_is_video: false,
    };

    if let Ok(cv) = serde_json::from_str::<Value>(content) {
        let ot = str_of(&cv, "orig_text");
        if !ot.trim().is_empty() && ot.trim() != "Tin nhắn đã được thu hồi" {
            out.text = ot.trim().to_string();
        }
        out.orig_type = str_of(&cv, "orig_type");
        let orig_type_owned = out.orig_type.clone();
        let orig_content = str_of(&cv, "orig_content");
        if !orig_content.trim().is_empty()
            && let Ok(ocv) = serde_json::from_str::<Value>(&orig_content)
        {
            let eff = if !orig_type_owned.is_empty() {
                orig_type_owned.as_str()
            } else {
                msg_type
            };
            extract_captured_from_obj(&ocv, eff, &mut out);
        }
        let eff_top = if !orig_type_owned.is_empty() {
            orig_type_owned.as_str()
        } else {
            msg_type
        };
        extract_captured_from_obj(&cv, eff_top, &mut out);
    }

    if out.text == "Tin nhắn đã được thu hồi" {
        out.text.clear();
    }
    let _ = bool_of; // ensure clean import usage if extended
    out
}

/// Decode a stored Anti-Recall JSON envelope (`{"recalled":true,"recalled_at":...,"orig_type":...,"orig_text":...,"orig_content":...}`)
/// into `(recalled_at, Option<Box<RecalledOriginal>>)` preserving text, media, stickers, voice, quotes, RTF, and rich cards.
pub(super) fn decode_recalled_envelope(
    c: &Value,
) -> (
    i64,
    Option<Box<zalo_domain::model::message::RecalledOriginal>>,
) {
    let recalled_at = num_of(c, "recalled_at").max(0);
    let orig_type = str_of(c, "orig_type");
    let orig_text = str_of(c, "orig_text");
    let orig_content = str_of(c, "orig_content");

    let has_any_text =
        !orig_text.trim().is_empty() && orig_text.trim() != "Tin nhắn đã được thu hồi";
    let has_any_content = !orig_content.trim().is_empty();
    let has_any_type =
        !orig_type.trim().is_empty() && orig_type != "chat.undo" && orig_type != "recall";

    if !has_any_text && !has_any_content && !has_any_type {
        return (recalled_at, None);
    }

    let eff_kind = if has_any_type {
        orig_type.clone()
    } else {
        "webchat".to_string()
    };
    let orig_c = super::parse_json_str(&orig_content);
    let decoded =
        super::message::decode_kind_payload(&eff_kind, &orig_c, &orig_content, orig_text.clone());
    let quote = parse_quote_meta(&orig_c);

    let orig = zalo_domain::model::message::RecalledOriginal {
        kind: eff_kind,
        text: if decoded.text.trim() == "Tin nhắn đã được thu hồi" {
            String::new()
        } else {
            decoded.text
        },
        attachment: decoded.attachment,
        sticker: decoded.sticker,
        quote,
        rich: decoded.rich,
        rtf: decoded.rtf,
        local_path: String::new(),
    };

    let empty = orig.text.trim().is_empty()
        && orig.attachment.is_none()
        && orig.sticker.is_none()
        && orig.quote.is_none()
        && orig.rich.is_none()
        && orig.rtf.is_none();
    if empty {
        (recalled_at, None)
    } else {
        (recalled_at, Some(Box::new(orig)))
    }
}

/// Return `true` when `raw` is empty or a known localized generic placeholder label
/// (so filenames beginning with `[...]` such as `[Invoice] report.v2.final.pdf` are preserved).
pub(crate) fn is_placeholder_file_label(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return true;
    }
    matches!(
        trimmed.to_ascii_lowercase().as_str(),
        "[tệp]"
            | "[tập tin]"
            | "[file]"
            | "[ảnh]"
            | "[hình ảnh]"
            | "[photo]"
            | "[image]"
            | "[video]"
            | "[gif]"
            | "[sticker]"
            | "[tin nhắn]"
            | "[message]"
            | "[tin nhắn thoại]"
            | "[voice]"
            | "[audio]"
            | "[danh thiếp]"
            | "[liên kết]"
            | "[link]"
            | "[vị trí]"
            | "[location]"
            | "[hình vẽ]"
            | "[cuộc gọi]"
            | "[call]"
            | "[attachment]"
            | "[đính kèm]"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn decode_recalled_envelope_restores_original_text_photo_and_sticker() {
        let photo_env = json!({
            "recalled": true,
            "recalled_at": 1_765_000_000_000i64,
            "orig_type": "chat.photo",
            "orig_text": "Check this photo",
            "orig_content": r#"{"href":"https://f10-zpg-r.zdn.vn/pic.jpg","thumb":"https://t.zdn.vn/pic.jpg","title":"Check this photo"}"#
        });
        let (ts, orig) = decode_recalled_envelope(&photo_env);
        assert_eq!(ts, 1_765_000_000_000i64);
        let orig = orig.expect("photo original restored");
        assert_eq!(orig.kind, "chat.photo");
        assert_eq!(orig.text, "Check this photo");
        let att = orig.attachment.expect("photo attachment restored");
        assert_eq!(att.kind, "image");
        assert_eq!(att.href, "https://f10-zpg-r.zdn.vn/pic.jpg");

        let stk_env = json!({
            "recalled": true,
            "recalled_at": 1_765_000_001_000i64,
            "orig_type": "chat.sticker",
            "orig_text": "[Sticker]",
            "orig_content": r#"{"id":24015,"catId":1023}"#
        });
        let (_, stk_orig) = decode_recalled_envelope(&stk_env);
        let stk_orig = stk_orig.expect("sticker original restored");
        assert_eq!(stk_orig.sticker, Some((24015, 1023)));
    }
}
