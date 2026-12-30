//! Partition normalization, message content mapping, mention extraction, and batch persistence.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_content::text::{
    E2EE_PLACEHOLDER_VI, is_e2ee_ciphertext, looks_like_raw_json, parse_sticker_bracket_code,
};
use zalo_protocol::sync::proto;
use zalo_storage::{SyncConvUpdate, SyncMsgRow};

#[cfg(test)]
use crate::context::EngineContext;
use crate::messaging::helpers::{deleted_ids_from_content, media_label, recalled_ids_from_content};

use super::decrypt::normalize_partition;
use super::manager::Friend;

pub(crate) type PreparedPartition = (
    String,
    String,
    usize,
    Option<i64>,
    Option<i64>,
    Vec<SyncMsgRow>,
    Option<SyncConvUpdate>,
);

pub(crate) fn conv_type_name(t: u64) -> &'static str {
    match t {
        1 => "user",
        2 => "group",
        3 => "oa",
        _ => "unknown",
    }
}

pub(crate) fn resolve_conversation(
    conv_id: &str,
    conv_type: u64,
    gmap: &HashMap<String, Friend>,
    me_global: &str,
    me_uid: &str,
) -> (String, &'static str, String) {
    let raw = conv_id.trim();
    if let Some(gid) = raw.strip_prefix("group/") {
        if let Some(f) = gmap.get(gid)
            && !f.uid.is_empty()
        {
            return (f.uid.clone(), "group", f.name.clone());
        }
        return (gid.to_string(), "group", String::new());
    }
    let is_oa_prefix = raw.starts_with("oa/") || raw.starts_with("page/");
    let gid = raw
        .strip_prefix("oneone/")
        .or_else(|| raw.strip_prefix("oa/"))
        .or_else(|| raw.strip_prefix("page/"))
        .unwrap_or(raw)
        .to_string();
    if gid.is_empty() || gid == "0" {
        return (gid, "unknown", String::new());
    }
    if !me_global.is_empty() && gid == me_global {
        let id = if me_uid.is_empty() {
            gid
        } else {
            me_uid.to_string()
        };
        return (id, "cloud", String::new());
    }
    if let Some(f) = gmap.get(&gid)
        && !f.uid.is_empty()
    {
        let t = if conv_type == 3 || is_oa_prefix {
            "oa"
        } else {
            "user"
        };
        return (f.uid.clone(), t, f.name.clone());
    }
    let fallback_t = if is_oa_prefix {
        "oa"
    } else {
        conv_type_name(conv_type)
    };
    (gid, fallback_t, String::new())
}

pub(crate) fn refine_sync_msg_type(base_type: String, content_json: &str) -> String {
    if base_type == "webchat" {
        if content_json.contains("action.open.reminder")
            || content_json.contains("action.open.sendsticker")
            || (content_json.contains("show.profile") && content_json.contains("ecard_"))
        {
            return "chat.ecard".to_string();
        }
        if parse_sticker_bracket_code(content_json).is_some()
            || ((content_json.contains("\"catId\"") || content_json.contains("\"cateId\""))
                && (content_json.contains("\"id\"") || content_json.contains("\"stickerId\"")))
        {
            return "chat.sticker".to_string();
        }
    }
    base_type
}

pub(crate) fn prepare_partition_batch(
    part: &proto::Partition,
    gmap: &HashMap<String, Friend>,
    me_global: &str,
    me_uid: &str,
) -> Option<(String, Vec<SyncMsgRow>, Option<SyncConvUpdate>)> {
    if part.messages.is_empty() {
        return None;
    }
    let global_key = normalize_partition(&part.id);
    if global_key.is_empty() || global_key == "0" {
        return None;
    }
    let thread = gmap
        .get(&global_key)
        .map(|f| f.uid.clone())
        .unwrap_or_else(|| global_key.clone());
    if thread.is_empty() || thread == "0" {
        return None;
    }
    let mut rows = Vec::with_capacity(part.messages.len());
    let mut deleted_in_part: HashSet<String> = HashSet::new();
    let mut recalled_in_part: HashSet<String> = HashSet::new();
    for m in &part.messages {
        let base_type = msg_type_name(m.msg_type);
        let (mut content_json, mut text) = message_content(m, &base_type, gmap);
        let msg_type = refine_sync_msg_type(base_type, &content_json);
        let mut recall_ids = Vec::new();
        let mut delete_ids = Vec::new();
        if msg_type == "chat.delete" {
            delete_ids = deleted_ids_from_content(&content_json);
            if delete_ids.is_empty() && !m.content.trim().is_empty() {
                delete_ids = deleted_ids_from_content(&m.content);
            }
            if delete_ids.is_empty() {
                continue;
            }
            for id in &delete_ids {
                deleted_in_part.insert(id.clone());
            }
            text.clear();
            content_json.clear();
        } else if msg_type == "chat.undo" {
            recall_ids = recalled_ids_from_content(&content_json);
            if recall_ids.is_empty() && !m.content.trim().is_empty() {
                recall_ids = recalled_ids_from_content(&m.content);
            }
            for id in &recall_ids {
                recalled_in_part.insert(id.clone());
            }
            text = "Tin nhắn đã được thu hồi".to_string();
            content_json = r#"{"recalled":true}"#.to_string();
        } else if text.is_empty() && content_json.is_empty() {
            continue;
        }
        let mine = m.sender_id == "0"
            || (!me_uid.is_empty() && m.sender_id == me_uid)
            || (!me_global.is_empty() && m.sender_id == me_global);
        let sender_uid = if mine {
            me_uid.to_string()
        } else {
            gmap.get(&m.sender_id)
                .map(|f| f.uid.as_str())
                .filter(|u| !u.is_empty())
                .unwrap_or(m.sender_id.as_str())
                .to_string()
        };
        let sender = if mine {
            String::new()
        } else {
            gmap.get(&m.sender_id)
                .map(|f| f.name.clone())
                .unwrap_or_else(|| m.sender_id.clone())
        };
        let cid_opt = if m.client_id > 0 {
            Some(m.client_id.to_string())
        } else {
            None
        };
        let mid_opt = if m.global_id.is_empty() || m.global_id == "0" {
            None
        } else {
            Some(m.global_id.clone())
        };
        rows.push(SyncMsgRow {
            direction: if mine {
                "me".to_string()
            } else {
                "them".to_string()
            },
            sender,
            sender_uid,
            text,
            ts: m.timestamp as i64,
            msg_id: mid_opt,
            cli_msg_id: cid_opt,
            msg_type,
            content: content_json,
            recall_ids,
            delete_ids,
        });
    }
    if rows.is_empty() {
        return None;
    }
    let group_partition = part.id.starts_with("group/");
    let oa_partition = part.id.starts_with("oa/") || part.id.starts_with("page/");
    let cloud = (!me_uid.is_empty() && thread == me_uid)
        || (!me_global.is_empty() && global_key == me_global);
    // Only explicit `oa/` or `page/` partitions (never peer-controlled message content) may mark
    // an unknown conversation as an Official Account.
    let any_oa_msg = oa_partition && !group_partition && !cloud;
    let ctype = if group_partition {
        "group"
    } else if cloud {
        "cloud"
    } else if any_oa_msg {
        "oa"
    } else {
        "user"
    };
    let name = gmap
        .get(&global_key)
        .map(|f| f.name.clone())
        .unwrap_or_default();
    let is_deleted_target = |m: &proto::SyncMessage| -> bool {
        if deleted_in_part.is_empty() {
            return false;
        }
        (!m.global_id.is_empty() && deleted_in_part.contains(&m.global_id))
            || (m.client_id > 0 && deleted_in_part.contains(&m.client_id.to_string()))
    };
    let last = part
        .messages
        .iter()
        .filter(|m| msg_type_name(m.msg_type) != "chat.delete" && !is_deleted_target(m))
        .max_by_key(|m| m.timestamp);
    let conv_upd = if let Some(m) = last {
        let base_mt = msg_type_name(m.msg_type);
        let (content_json, raw_text) = message_content(m, &base_mt, gmap);
        let mut mt = refine_sync_msg_type(base_mt, &content_json);
        let is_recalled_target = (!m.global_id.is_empty()
            && recalled_in_part.contains(&m.global_id))
            || (m.client_id > 0 && recalled_in_part.contains(&m.client_id.to_string()));
        let text = if mt == "chat.undo" || is_recalled_target {
            mt = "chat.undo".to_string();
            "Tin nhắn đã được thu hồi".to_string()
        } else {
            raw_text
        };
        let hint_oa = any_oa_msg;
        let label: String = if is_e2ee_ciphertext(&text) {
            E2EE_PLACEHOLDER_VI.to_string()
        } else {
            text.chars().take(120).collect()
        };
        let last_cid = if m.client_id > 0 {
            m.client_id.to_string()
        } else {
            String::new()
        };
        Some(SyncConvUpdate {
            conv_type: ctype.to_string(),
            name,
            hint_oa,
            last_label: label,
            last_msg_type: mt,
            last_ts: m.timestamp as i64,
            last_msg_id: m.global_id.clone(),
            last_cli_msg_id: last_cid,
        })
    } else {
        Some(SyncConvUpdate {
            conv_type: ctype.to_string(),
            name,
            hint_oa: false,
            last_label: String::new(),
            last_msg_type: String::new(),
            last_ts: 0,
            last_msg_id: String::new(),
            last_cli_msg_id: String::new(),
        })
    };
    Some((thread, rows, conv_upd))
}

#[cfg(test)]
pub(crate) fn save_partition(
    ctx: &EngineContext,
    part: &proto::Partition,
    gmap: &HashMap<String, Friend>,
    me_global: &str,
) -> u64 {
    let me_uid = ctx.current_uid().unwrap_or_default();
    let Some((thread, rows, conv_upd)) = prepare_partition_batch(part, gmap, me_global, &me_uid)
    else {
        return 0;
    };
    ctx.db
        .save_sync_partition_batch(&thread, &rows, conv_upd.as_ref())
}

pub(crate) fn message_content(
    m: &proto::SyncMessage,
    msg_type: &str,
    gmap: &HashMap<String, Friend>,
) -> (String, String) {
    let raw = m.content.trim();
    let parsed = serde_json::from_str::<Value>(raw).ok();
    let mut obj = match &parsed {
        Some(Value::Object(o)) => o.clone(),
        _ => serde_json::Map::new(),
    };
    if let Some(meta) = &m.meta {
        if let Some(a) = meta.attaches.first() {
            let mut put = |k: &str, v: String| {
                if !v.is_empty() {
                    obj.entry(k.to_string()).or_insert(Value::String(v));
                }
            };
            put("attType", a.att_type.clone());
            put("action", a.action.clone());
            put("params", a.params.clone());
            put("title", a.title.clone());
            put("href", a.href.clone());
            put("thumb", a.thumb.clone());
            put("description", a.description.clone());
            put("extInfo", a.ext_info.clone());
            put("extra", a.extra.clone());
            put("remains", a.remains.clone());
            put("zinstantData", a.zinstant_data.clone());
            put("zinstantMsg", a.zinstant_msg.clone());
            if a.cat_id > 0 {
                obj.entry("catId".to_string())
                    .or_insert(Value::Number(a.cat_id.into()));
            }
            if a.id > 0 {
                obj.entry("id".to_string())
                    .or_insert(Value::Number(a.id.into()));
            }
        }
        if meta.attaches.len() > 1 {
            let extra: Vec<Value> = meta
                .attaches
                .iter()
                .map(|a| {
                    json!({
                        "attType": a.att_type,
                        "action": a.action,
                        "title": a.title,
                        "href": a.href,
                        "thumb": a.thumb,
                        "description": a.description,
                        "params": a.params,
                        "extInfo": a.ext_info,
                        "extra": a.extra,
                        "remains": a.remains,
                        "zinstantData": a.zinstant_data,
                        "zinstantMsg": a.zinstant_msg,
                    })
                })
                .collect();
            obj.entry("attaches".to_string())
                .or_insert(Value::Array(extra));
        }
        if let Some(prop) = &meta.property
            && (prop.ext.contains("mentions") || prop.ext.contains("decorInfo"))
        {
            let mut pobj = serde_json::Map::new();
            if prop.size != 0 {
                pobj.insert("size".into(), Value::Number(prop.size.into()));
            }
            if prop.color != 0 {
                pobj.insert("color".into(), Value::Number(prop.color.into()));
            }
            if prop.prop_type != 0 {
                pobj.insert("type".into(), Value::Number(prop.prop_type.into()));
            }
            if prop.sub_type != 0 {
                pobj.insert("subType".into(), Value::Number(prop.sub_type.into()));
            }
            if !prop.ext.is_empty() {
                pobj.insert("ext".into(), Value::String(prop.ext.clone()));
            }
            if !pobj.is_empty() {
                obj.entry("propertyExt".to_string())
                    .or_insert(Value::Object(pobj));
            }
        }
        if let Some(q) = &meta.quote
            && (!q.msg.is_empty()
                || !q.attach.is_empty()
                || !q.partial_quote.is_empty()
                || !q.from_d.is_empty()
                || q.ts > 0
                || q.cli_msg_id > 0)
        {
            let mut qobj = serde_json::Map::new();
            let resolved_owner = gmap.get(&q.owner_id);
            let owner_uid = resolved_owner
                .map(|f| f.uid.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or(q.owner_id.as_str());
            if !owner_uid.is_empty() {
                qobj.insert("ownerId".into(), Value::String(owner_uid.to_string()));
            }
            let from_d = if !q.from_d.is_empty() {
                q.from_d.clone()
            } else {
                resolved_owner.map(|f| f.name.clone()).unwrap_or_default()
            };
            if !from_d.is_empty() {
                qobj.insert("fromD".into(), Value::String(from_d));
            }
            if !q.msg.is_empty() {
                qobj.insert("msg".into(), Value::String(q.msg.clone()));
            }
            if !q.attach.is_empty() {
                qobj.insert("attach".into(), Value::String(q.attach.clone()));
            }
            if !q.partial_quote.is_empty() {
                qobj.insert(
                    "partialQuote".into(),
                    Value::String(q.partial_quote.clone()),
                );
            }
            if q.cli_msg_type > 0 {
                qobj.insert("cliMsgType".into(), Value::Number(q.cli_msg_type.into()));
            }
            if q.ts > 0 {
                qobj.insert("ts".into(), Value::Number(q.ts.into()));
            }
            if q.cli_msg_id > 0 {
                qobj.insert("cliMsgId".into(), Value::String(q.cli_msg_id.to_string()));
            }
            if !q.global_msg_id.is_empty() && q.global_msg_id != "0" {
                qobj.insert("globalMsgId".into(), Value::String(q.global_msg_id.clone()));
            }
            obj.entry("quote".to_string())
                .or_insert(Value::Object(qobj));
        }
    }
    if let Some(mentions) = extract_sync_mentions(m, &obj, gmap) {
        obj.insert("mentions".to_string(), mentions);
    }
    if let Some((sid, cat)) = parse_sticker_bracket_code(raw) {
        if cat > 0 {
            obj.entry("catId".to_string())
                .or_insert(Value::Number(cat.into()));
        }
        obj.entry("id".to_string())
            .or_insert(Value::Number(sid.into()));
    }
    if matches!(msg_type, "chat.gif" | "chat.photo" | "chat.video.msg") && raw.starts_with("http") {
        obj.entry("href".to_string())
            .or_insert(Value::String(raw.to_string()));
        if msg_type == "chat.photo" {
            obj.entry("thumb".to_string())
                .or_insert(Value::String(raw.to_string()));
        }
    }
    if msg_type == "share.file" && obj.get("title").is_none() && !raw.is_empty() {
        obj.entry("title".to_string())
            .or_insert(Value::String(raw.to_string()));
    }
    let content_json = if obj.is_empty() {
        match &parsed {
            Some(Value::Object(_)) => "{}".to_string(),
            Some(Value::String(s)) => s.clone(),
            _ => raw.to_string(),
        }
    } else {
        Value::Object(obj.clone()).to_string()
    };
    let action_low = obj
        .get("action")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_rtf = action_low == "rtf";
    let is_contact_card = action_low == "recommened.user"
        || action_low == "recommend.user"
        || matches!(msg_type, "chat.contact" | "chat.vcard");
    let obj_text = |o: &serde_json::Map<String, Value>| -> Option<String> {
        let non_empty = |k: &str| {
            o.get(k)
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty() && !looks_like_raw_json(s))
                .map(str::to_string)
        };
        if is_contact_card {
            let cap = o
                .get("description")
                .and_then(|x| x.as_str())
                .filter(|s| looks_like_raw_json(s))
                .and_then(|s| serde_json::from_str::<Value>(s.trim()).ok())
                .and_then(|v| {
                    v.get("caption")
                        .and_then(|x| x.as_str())
                        .map(str::trim)
                        .filter(|c| !c.is_empty() && !looks_like_raw_json(c))
                        .map(str::to_string)
                });
            return cap.or_else(|| non_empty("title").map(|nm| format!("[Danh thiếp] {nm}")));
        }
        if action_low == "zinstant.bankcard" {
            return Some("[Tài khoản ngân hàng]".to_string());
        }
        let raw_title = o
            .get("title")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .unwrap_or("");
        if action_low.contains("call")
            || raw_title.eq_ignore_ascii_case("sendBubbleMessage")
            || raw_title.eq_ignore_ascii_case("sendGroupCallMessage")
        {
            return non_empty("description")
                .filter(|d| {
                    !d.eq_ignore_ascii_case("sendBubbleMessage")
                        && !d.eq_ignore_ascii_case("sendGroupCallMessage")
                })
                .or_else(|| Some("[Cuộc gọi]".to_string()));
        }
        if is_rtf {
            non_empty("title").or_else(|| non_empty("description"))
        } else {
            non_empty("description").or_else(|| non_empty("title"))
        }
    };
    let fallback_label = if msg_type == "chat.sticker" {
        String::new()
    } else if msg_type == "chat.recommended" {
        if action_low.contains("link") {
            "[Liên kết]".to_string()
        } else if action_low.contains("bankcard") {
            "[Tài khoản ngân hàng]".to_string()
        } else if action_low.contains("user") || action_low.contains("card") {
            "[Danh thiếp]".to_string()
        } else if action_low.contains("call")
            || obj.get("call_id").is_some()
            || obj.get("callType").is_some()
        {
            "[Cuộc gọi]".to_string()
        } else {
            "[Liên kết]".to_string()
        }
    } else {
        media_label(msg_type).to_string()
    };
    let is_plain_text_kind = msg_type.is_empty() || msg_type == "webchat";
    let text = match &parsed {
        Some(Value::String(s))
            if !s.is_empty() && (is_plain_text_kind || !looks_like_raw_json(s)) =>
        {
            s.clone()
        }
        Some(Value::Object(o)) => obj_text(o)
            .or_else(|| obj_text(&obj))
            .unwrap_or(fallback_label),
        _ => {
            if is_rtf {
                obj_text(&obj).unwrap_or_else(|| raw.to_string())
            } else if !raw.is_empty()
                && !raw.starts_with("http")
                && msg_type != "chat.sticker"
                && (is_plain_text_kind || !looks_like_raw_json(raw))
            {
                raw.to_string()
            } else {
                fallback_label
            }
        }
    };
    (content_json, text)
}

fn extract_sync_mentions(
    m: &proto::SyncMessage,
    obj: &serde_json::Map<String, Value>,
    gmap: &HashMap<String, Friend>,
) -> Option<Value> {
    let pick_from_val = |v: &Value| -> Option<Vec<Value>> {
        match v {
            Value::Array(arr) if !arr.is_empty() => {
                if arr.iter().any(|it| {
                    it.is_object()
                        && (it.get("uid").is_some()
                            || it.get("pos").is_some()
                            || it.get("len").is_some())
                }) {
                    Some(arr.clone())
                } else {
                    None
                }
            }
            Value::Object(map) => {
                for key in ["mentions", "mentionInfo"] {
                    if let Some(sub) = map.get(key) {
                        match sub {
                            Value::Array(arr) if !arr.is_empty() => return Some(arr.clone()),
                            Value::String(s) => {
                                if let Ok(Value::Array(arr)) =
                                    serde_json::from_str::<Value>(s.trim())
                                    && !arr.is_empty()
                                {
                                    return Some(arr);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                None
            }
            _ => None,
        }
    };

    let mut raw_arr = obj.get("mentions").and_then(|v| match v {
        Value::Array(a) if !a.is_empty() => Some(a.clone()),
        Value::String(s) => serde_json::from_str::<Value>(s.trim())
            .ok()
            .and_then(|p| pick_from_val(&p)),
        _ => None,
    });

    if raw_arr.is_none()
        && let Some(meta) = &m.meta
    {
        if let Some(prop) = &meta.property {
            let ext = prop.ext.trim();
            if !ext.is_empty()
                && let Ok(v) = serde_json::from_str::<Value>(ext)
            {
                raw_arr = pick_from_val(&v);
            }
        }
        if raw_arr.is_none() {
            for a in &meta.attaches {
                for s in [a.params.trim(), a.ext_info.trim()] {
                    if s.is_empty() {
                        continue;
                    }
                    if let Ok(v) = serde_json::from_str::<Value>(s)
                        && let Some(found) = pick_from_val(&v)
                    {
                        raw_arr = Some(found);
                        break;
                    }
                }
                if raw_arr.is_some() {
                    break;
                }
            }
        }
    }

    let mut arr = raw_arr?;
    for item in &mut arr {
        if let Some(map) = item.as_object_mut()
            && let Some(uid_str) = map.get("uid").and_then(Value::as_str)
            && let Some(friend) = gmap.get(uid_str)
            && !friend.uid.is_empty()
        {
            map.insert("uid".into(), Value::String(friend.uid.clone()));
        }
    }
    Some(Value::Array(arr))
}

pub(crate) fn msg_type_name(t: i32) -> String {
    match t {
        0 | 1 | 20 => "webchat",
        2 | 37 => "chat.doodle",
        3 | 4 | 31 | 32 => "chat.photo",
        6 => "chat.voice",
        10 => "chat.sticker",
        12 | 38 => "chat.recommended",
        14 | 16 | 17 | 28 | 51 => "chat.ecard",
        15 => "chat.list.action",
        18 | 43 => "chat.location.new",
        19 | 44 => "chat.video.msg",
        21 | 40 => "chat.link",
        22 | 46 => "share.file",
        23 | 49 => "chat.gif",
        24 | 52 => "chat.webcontent",
        25 => "chat.video.live.msg",
        26 => "group.poll",
        33 => "chat.delete",
        36 | 45 => "chat.undo",
        53 | 61 => "chat.webcontent.v2",
        _ => "webchat",
    }
    .to_string()
}
