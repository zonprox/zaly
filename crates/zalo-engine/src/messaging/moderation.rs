//! Message recall/delete, hidden/trashed vault, conversation flags, PINs, aliases, and auto-delete.

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use zalo_domain::model::conversation::ThreadInteractionStat;
use zalo_domain::model::message::HiddenMsgItem;
use zalo_domain::model::social::NotificationItem;
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

pub(crate) use super::moderation_pin::{
    get_hidden_conversations, server_hidden_pin_active, set_hidden, set_hidden_chat_pin,
    set_hidden_verified, set_thread_pin, set_thread_pin_verified, sync_server_hidden_pin_md5,
    thread_pin_ids, verify_thread_pin, verify_thread_pin_async,
};
use super::now_millis;
use crate::context::EngineContext;
use crate::wire_mappers::message::hidden_msg_item_from_row;
use crate::wire_mappers::num_or_str;

pub(crate) async fn recall(
    ctx: &EngineContext,
    tid: &str,
    mid: &str,
    cid: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    recall_message(ctx, tid, mid, cid).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    Ok(())
}

pub(crate) async fn recall_message(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    cli_msg_id: &str,
) -> Result<Value, String> {
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if msg_id.is_empty() {
        return Err("missing msg_id parameter".to_string());
    }
    if cli_msg_id.is_empty() {
        return Err("missing cli_msg_id parameter".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let mut payload = json!({
        "msgId": msg_id,
        "clientId": now_millis(),
        "cliMsgIdUndo": cli_msg_id,
    });
    let smap = ctx.service_map_value();
    let (host, path) = if ctx.is_group(thread_id) {
        payload["grid"] = json!(thread_id);
        payload["visibility"] = json!(0);
        payload["imei"] = json!(imei);
        let host = zalo_protocol::http::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (host, "/api/group/undomsg")
    } else {
        payload["toid"] = json!(thread_id);
        let host = zalo_protocol::http::resolve_host(&smap, &["chat", "chat4"])
            .unwrap_or_else(|| "https://tt-chat4-wpa.chat.zalo.me".to_string());
        (host, "/api/message/undo")
    };
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())
}

pub(crate) async fn delete_for_me(
    ctx: &EngineContext,
    tid: &str,
    mid: &str,
    cid: &str,
    owner_uid: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    delete_message(ctx, tid, mid, cid, owner_uid, true).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    Ok(())
}

pub(crate) async fn delete_message(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    cli_msg_id: &str,
    uid_from: &str,
    for_me: bool,
) -> Result<Value, String> {
    let guard = ctx.session_guard();
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if msg_id.is_empty() {
        return Err("missing msg_id parameter".to_string());
    }
    if cli_msg_id.is_empty() {
        return Err("missing cli_msg_id parameter".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let owner = if uid_from.is_empty() {
        proto_ctx.uid.clone().unwrap_or_default()
    } else {
        uid_from.to_string()
    };
    let only_me = if ctx.is_group(thread_id) {
        for_me
    } else {
        true
    };
    let mut payload = json!({
        "cliMsgId": now_millis(),
        "msgs": [{
            "cliMsgId": num_or_str(cli_msg_id),
            "globalMsgId": num_or_str(msg_id),
            "ownerId": owner,
            "destId": thread_id,
        }],
        "onlyMe": if only_me { 1 } else { 0 },
    });
    let smap = ctx.service_map_value();
    let (host, path) = if ctx.is_group(thread_id) {
        payload["grid"] = json!(thread_id);
        let host = zalo_protocol::http::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (host, "/api/group/deletemsg")
    } else {
        payload["toid"] = json!(thread_id);
        payload["imei"] = json!(imei);
        let host = zalo_protocol::http::resolve_host(&smap, &["chat", "chat4"])
            .unwrap_or_else(|| "https://tt-chat4-wpa.chat.zalo.me".to_string());
        (host, "/api/message/delete")
    };
    let res = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.db
        .delete_messages_in_thread(thread_id, &[msg_id.to_string(), cli_msg_id.to_string()]);
    Ok(res)
}

pub(crate) fn set_message_hidden(
    ctx: &EngineContext,
    tid: &str,
    msg_id: &str,
    cli_id: &str,
    ts: i64,
    hidden: bool,
) -> Result<(), String> {
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    ctx.db
        .set_message_hidden(tid, msg_id, cli_id, ts, hidden)
        .map(|_| ())
}

pub(crate) fn set_message_trashed(
    ctx: &EngineContext,
    tid: &str,
    msg_id: &str,
    cli_id: &str,
    ts: i64,
    trashed: bool,
) -> Result<(), String> {
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    ctx.db
        .set_message_trashed(tid, msg_id, cli_id, ts, trashed)
        .map(|_| ())
}

pub(crate) fn purge_trashed_messages(ctx: &EngineContext) -> Result<usize, String> {
    let purged = ctx.db.purge_trashed_messages()?;
    if purged > 0 {
        ctx.msg_caches.clear_all();
    }
    Ok(purged)
}

pub(crate) fn purge_single_trashed_message(
    ctx: &EngineContext,
    tid: &str,
    msg_id: &str,
    cli_id: &str,
) -> Result<bool, String> {
    let purged = ctx.db.purge_single_trashed_message(tid, msg_id, cli_id)?;
    if purged {
        ctx.msg_caches.invalidate_thread_msg_cache(tid);
    }
    Ok(purged)
}

pub(crate) fn hidden_or_trashed_messages(ctx: &EngineContext, limit: usize) -> Vec<HiddenMsgItem> {
    ctx.db
        .list_hidden_or_trashed_rows(limit)
        .into_iter()
        .filter_map(hidden_msg_item_from_row)
        .collect()
}

pub(crate) fn recalled_messages_page(
    ctx: &EngineContext,
    before_ts: Option<i64>,
    limit: usize,
) -> (Vec<HiddenMsgItem>, usize) {
    let (rows, total) = ctx.db.list_recalled_message_rows_page(before_ts, limit);
    let items = rows
        .into_iter()
        .filter_map(hidden_msg_item_from_row)
        .collect();
    (items, total)
}

pub(crate) fn thread_interaction_stats(
    ctx: &EngineContext,
) -> HashMap<String, ThreadInteractionStat> {
    ctx.db
        .thread_interaction_stats()
        .into_iter()
        .map(|s| (s.thread_id.clone(), s))
        .collect()
}

pub(crate) fn recent_activity_events(
    ctx: &EngineContext,
    my_name: &str,
    limit: usize,
) -> Vec<NotificationItem> {
    ctx.db
        .recent_activity_events_with_lang(my_name, limit, ctx.lang())
}

pub(crate) async fn get_pin_conversations(ctx: &EngineContext) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/pinconvers/list",
        &json!({"imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.get("data").cloned().unwrap_or(v))
}

pub(crate) async fn get_mute(ctx: &EngineContext) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/social/profile/getmute",
        &json!({"imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.get("data").cloned().unwrap_or(v))
}

pub(crate) async fn set_pin_conversation(
    ctx: &EngineContext,
    thread_id: &str,
    pinned: bool,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let prefix = if ctx.is_group(thread_id) { "g" } else { "u" };
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/pinconvers/updatev2",
        &json!({
            "actionType": if pinned { 1 } else { 2 },
            "conversations": [format!("{prefix}{thread_id}")],
            "tab": 1,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.db
        .set_conversation_flags(thread_id, None, None, Some(pinned), None);
    Ok(())
}

pub(crate) async fn set_mute(
    ctx: &EngineContext,
    thread_id: &str,
    action: i64,
    duration: i64,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/social/profile/setmute",
        &json!({
            "toid": thread_id,
            "duration": duration,
            "action": action,
            "startTime": now,
            "muteType": if ctx.is_group(thread_id) { 2 } else { 1 },
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let muted = match action {
        1 => Some(true),
        3 => Some(false),
        _ => None,
    };
    if let Some(m) = muted {
        ctx.db
            .set_conversation_flags(thread_id, None, Some(m), None, None);
    }
    Ok(())
}

pub(crate) async fn get_auto_delete_convers(
    ctx: &EngineContext,
) -> Result<HashMap<String, i64>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation", "label"])
            .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/conv/autodelete/getConvers",
        &json!({}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let mut out = HashMap::new();
    let data = v.get("data").unwrap_or(&v);
    if let Some(arr) = data
        .get("convers")
        .and_then(|x| x.as_array())
        .or_else(|| data.as_array())
    {
        for item in arr {
            let id = item
                .get("destId")
                .or_else(|| item.get("threadId"))
                .or_else(|| item.get("id"))
                .and_then(|x| {
                    x.as_str()
                        .map(str::to_string)
                        .or_else(|| x.as_i64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            let ttl = item.get("ttl").and_then(|x| x.as_i64()).unwrap_or(0);
            if !id.is_empty() {
                out.insert(id, ttl);
            }
        }
    }
    ctx.set_auto_delete_ttls(&out);
    Ok(out)
}

pub(crate) async fn update_auto_delete_convers(
    ctx: &EngineContext,
    thread_id: &str,
    ttl_ms: i64,
) -> Result<(), String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let is_group = if ctx.is_group(thread_id) { 1 } else { 0 };
    let host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation", "label"])
            .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let payload = json!({
        "threadId": thread_id,
        "isGroup": is_group,
        "ttl": ttl_ms.max(0),
        "clientLang": "vi",
    });
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/conv/autodelete/updateConvers",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    ctx.set_thread_ttl_ms(thread_id, ttl_ms);
    Ok(())
}

pub(crate) async fn get_archived_conversations(ctx: &EngineContext) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["label"])
        .unwrap_or_else(|| "https://tt-label-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/archivedchat/list",
        &json!({"version": 1, "imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.get("data").cloned().unwrap_or(v))
}

pub(crate) async fn set_archived_conversation(
    ctx: &EngineContext,
    thread_id: &str,
    archived: bool,
) -> Result<(), String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["label"])
        .unwrap_or_else(|| "https://tt-label-wpa.chat.zalo.me".to_string());
    let conv_type = if ctx.is_group(thread_id) { 1 } else { 0 };
    let cur_ver = get_archived_conversations(ctx)
        .await
        .ok()
        .and_then(|v| {
            v.get("version")
                .or_else(|| v.pointer("/data/version"))
                .and_then(|x| x.as_i64())
        })
        .unwrap_or(0);
    let payload = json!({
        "actionType": if archived { 0 } else { 1 },
        "ids": [{"id": thread_id, "type": conv_type}],
        "version": cur_ver + 1,
        "imei": parts.imei,
    });
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/archivedchat/update",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn get_unread_marks(ctx: &EngineContext) -> Result<Vec<String>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/conv/getUnreadMark",
        &json!({}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let data = v.get("data").cloned().unwrap_or(v);
    let inner = match data.get("data") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
        Some(other) => other.clone(),
        None => data,
    };
    let mut ids = Vec::new();
    for key in ["convsUser", "convsGroup"] {
        if let Some(arr) = inner.get(key).and_then(|x| x.as_array()) {
            for item in arr {
                let id = match item.get("id") {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => item.as_str().unwrap_or("").to_string(),
                };
                if !id.is_empty() && id != "0" {
                    ids.push(id);
                }
            }
        }
    }
    Ok(ids)
}

pub(crate) async fn set_unread_mark(
    ctx: &EngineContext,
    thread_id: &str,
    unread: bool,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let is_group = ctx.is_group(thread_id);
    let ts = now_millis();
    let (path, payload) = if unread {
        let entry = json!({
            "id": thread_id,
            "cliMsgId": ts.to_string(),
            "fromUid": "0",
            "ts": ts,
        });
        (
            "/api/conv/addUnreadMark",
            json!({
                "param": json!({
                    "convsGroup": if is_group { json!([entry]) } else { json!([]) },
                    "convsUser": if is_group { json!([]) } else { json!([entry]) },
                    "imei": parts.imei,
                }).to_string(),
            }),
        )
    } else {
        let data_entry = json!({ "id": thread_id, "ts": ts });
        (
            "/api/conv/removeUnreadMark",
            json!({
                "param": json!({
                    "convsGroup": if is_group { json!([thread_id]) } else { json!([]) },
                    "convsUser": if is_group { json!([]) } else { json!([thread_id]) },
                    "convsGroupData": if is_group { json!([data_entry]) } else { json!([]) },
                    "convsUserData": if is_group { json!([]) } else { json!([data_entry]) },
                }).to_string(),
            }),
        )
    };
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if unread {
        ctx.db
            .set_conversation_flags(thread_id, None, None, None, Some(1));
    } else {
        ctx.db.mark_thread_read(thread_id);
    }
    Ok(())
}

pub(crate) async fn delete_conversation(
    ctx: &EngineContext,
    thread_id: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let is_group = ctx.is_group(thread_id);
    let latest = ctx
        .db
        .history(thread_id, None, None, 1)
        .ok()
        .and_then(|mut v| v.pop());
    let last_msg_id = latest
        .as_ref()
        .map(|m| m.msg_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("0")
        .to_string();
    let last_cli_id = latest
        .as_ref()
        .map(|m| m.cli_msg_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("0")
        .to_string();
    let last_ts = latest.as_ref().map(|m| m.ts).unwrap_or(0);
    let conv_last_ts = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == thread_id)
        .map(|c| c.last_ts)
        .unwrap_or(0);
    let cutoff_ts = last_ts.max(conv_last_ts).max(now_millis());
    let owner_id = latest
        .as_ref()
        .map(|m| m.sender_uid.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let from_me = latest.as_ref().is_some_and(|m| m.from == "me");
            if from_me {
                proto_ctx.uid.clone().unwrap_or_else(|| "0".to_string())
            } else {
                thread_id.to_string()
            }
        });
    let conver = json!({
        "ownerId": owner_id,
        "cliMsgId": last_cli_id,
        "globalMsgId": last_msg_id,
        "ts": last_ts,
    });
    let smap = ctx.service_map_value();
    let (host, path, payload) = if is_group {
        let host = zalo_protocol::http::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/group/deleteconver",
            json!({
                "grid": thread_id,
                "cliMsgId": last_cli_id,
                "conver": conver,
                "onlyMe": 1,
                "imei": parts.imei,
            }),
        )
    } else {
        let host = zalo_protocol::http::resolve_host(&smap, &["chat", "chat4"])
            .unwrap_or_else(|| "https://tt-chat4-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/message/deleteconver",
            json!({
                "toid": thread_id,
                "cliMsgId": last_cli_id,
                "conver": conver,
                "onlyMe": 1,
                "imei": parts.imei,
            }),
        )
    };
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    finalize_delete_conversation_local(ctx, thread_id, cutoff_ts)
}

pub(crate) fn finalize_delete_conversation_local(
    ctx: &EngineContext,
    thread_id: &str,
    cutoff_ts: i64,
) -> Result<(), String> {
    ctx.db
        .delete_thread_local_before(thread_id, cutoff_ts)
        .map_err(|e| e.to_string())?;
    ctx.msg_caches.invalidate_thread_msg_cache(thread_id);
    Ok(())
}

pub(super) fn parse_alias_list_response(v: &Value) -> Result<Vec<(String, String)>, String> {
    if let Some(code) = v.get("error_code").and_then(Value::as_i64)
        && code != 0
    {
        let msg = v
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("alias api error");
        return Err(format!("alias api error {code}: {msg}"));
    }
    let decoded_data = match v.get("data") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(other) => Some(other.clone()),
        None => None,
    };
    let items = decoded_data
        .as_ref()
        .and_then(|d| {
            d.get("items")
                .or_else(|| d.get("list"))
                .or_else(|| d.get("aliases"))
                .and_then(Value::as_array)
                .or_else(|| d.as_array())
        })
        .or_else(|| v.get("items").and_then(Value::as_array))
        .or_else(|| v.as_array())
        .ok_or_else(|| "alias list response missing items array".to_string())?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let uid = item
            .get("userId")
            .or_else(|| item.get("friendId"))
            .or_else(|| item.get("uid"))
            .or_else(|| item.get("id"))
            .map(|x| match x {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default();
        let alias = item
            .get("alias")
            .or_else(|| item.get("displayName"))
            .or_else(|| item.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !uid.is_empty() && !alias.is_empty() {
            out.push((uid, alias));
        }
    }
    Ok(out)
}

async fn fetch_aliases_paginated(
    proto_ctx: &Context,
    secret: &str,
    host: &str,
    cookies: &str,
    imei: &str,
    path: &str,
    include_src: bool,
) -> Result<HashMap<String, String>, String> {
    const PAGE_SIZE: usize = 100;
    const MAX_PAGES: usize = 20;
    let mut map = HashMap::new();
    for page in 1..=MAX_PAGES {
        let payload = if include_src {
            json!({ "page": page, "count": PAGE_SIZE, "src": -1, "imei": imei })
        } else {
            json!({ "page": page, "count": PAGE_SIZE, "imei": imei })
        };
        let v = zalo_protocol::http::pc_get_with_cookies(
            proto_ctx,
            secret,
            host,
            path,
            &payload,
            Some(cookies),
        )
        .await
        .map_err(|e| e.to_string())?;
        let items = parse_alias_list_response(&v)?;
        let page_count = items.len();
        let before = map.len();
        for (uid, alias) in items {
            map.insert(uid, alias);
        }
        if page_count < PAGE_SIZE || map.len() == before {
            break;
        }
    }
    Ok(map)
}

pub(crate) async fn get_aliases(ctx: &EngineContext) -> Result<HashMap<String, String>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["alias"])
        .unwrap_or_else(|| "https://alias-wpa.chat.zalo.me".to_string());
    let primary = fetch_aliases_paginated(
        &proto_ctx,
        &parts.secret,
        &host,
        &parts.cookies,
        &parts.imei,
        "/api/alias/list",
        false,
    )
    .await;
    if let Ok(ref map) = primary
        && !map.is_empty()
    {
        return primary;
    }
    let fallback = fetch_aliases_paginated(
        &proto_ctx,
        &parts.secret,
        &host,
        &parts.cookies,
        &parts.imei,
        "/api/alias/list/v2",
        true,
    )
    .await;
    match (primary, fallback) {
        (_, Ok(m)) if !m.is_empty() => Ok(m),
        (Ok(m), _) => Ok(m),
        (Err(_), Ok(m)) => Ok(m),
        (Err(e1), Err(e2)) => Err(format!(
            "/api/alias/list failed ({e1}); /api/alias/list/v2 failed ({e2})"
        )),
    }
}

/// Singleflight-cached remote alias loader (3-minute TTL) falling back cleanly to local cache.
pub(crate) async fn ensure_aliases_loaded(
    ctx: &EngineContext,
    force: bool,
) -> HashMap<String, String> {
    const TTL: std::time::Duration = std::time::Duration::from_secs(180);
    if !force && let Some(fresh) = ctx.fresh_aliases(TTL) {
        return fresh;
    }
    let _lock = ctx.alias_fetch_lock.lock().await;
    if !force && let Some(fresh) = ctx.fresh_aliases(TTL) {
        return fresh;
    }
    let guard = ctx.session_guard();
    match get_aliases(ctx).await {
        Ok(map) => {
            if !ctx.check_session_guard(&guard) {
                return HashMap::new();
            }
            ctx.store_aliases(&guard, map.clone());
            map
        }
        Err(e) => {
            tracing::warn!(error = %e, "get_aliases failed; keeping cached aliases");
            if !ctx.check_session_guard(&guard) {
                return HashMap::new();
            }
            ctx.cached_aliases()
        }
    }
}

pub(crate) async fn set_alias(
    ctx: &EngineContext,
    user_id: &str,
    alias: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["alias"])
        .unwrap_or_else(|| "https://alias-wpa.chat.zalo.me".to_string());
    let trimmed = alias.trim();
    let (path, payload) = if trimmed.is_empty() {
        ("/api/alias/remove", json!({ "friendId": user_id }))
    } else {
        (
            "/api/alias/update",
            json!({ "friendId": user_id, "alias": trimmed, "imei": parts.imei }),
        )
    };
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if let Some(code) = resp.get("error_code").and_then(Value::as_i64)
        && code != 0
    {
        let msg = resp
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("alias update failed");
        return Err(format!("alias api error {code}: {msg}"));
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.apply_single_alias(&guard, user_id, trimmed);
    ctx.invalidate_friends_cache();
    Ok(())
}

pub(crate) async fn conv(
    ctx: &EngineContext,
    tid: &str,
    kind: &str,
    on: bool,
) -> Result<(), String> {
    match kind {
        "pin" => set_pin_conversation(ctx, tid, on).await,
        "mute" => set_mute(ctx, tid, if on { 1 } else { 3 }, -1).await,
        "archive" => set_archived_conversation(ctx, tid, on).await,
        "unread" => set_unread_mark(ctx, tid, on).await,
        _ => set_hidden(ctx, tid, on).await,
    }
}
