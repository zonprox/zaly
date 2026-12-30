//! Delivery / read receipts (`deliveredv2`, `seenv2`, `getStatusMsg`, `get-last-seen`) and classification.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_domain::model::group::GroupMember;
use zalo_domain::model::message::{Message, MsgReceiptReport, MsgStatusEntry, ReceiptOverall};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::moderation::set_unread_mark;
use super::now_millis;
use crate::context::EngineContext;
use crate::social::resolve::group_infos_bulk;
use crate::wire_mappers::str_of;

pub(crate) async fn mark_delivered(
    ctx: &EngineContext,
    thread_id: &str,
    msg_ids: &[String],
) -> Result<(), String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let is_group = ctx.is_group(thread_id);
    let Some(data) = build_seen_msg_items(ctx, thread_id, is_group, msg_ids) else {
        return Ok(());
    };
    let mut infos = json!({ "seen": 0, "data": data });
    if is_group {
        infos["grid"] = json!(thread_id);
    }
    let smap = ctx.service_map_value();
    let (host, path, payload) = if is_group {
        let host = zalo_protocol::http::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/group/deliveredv2",
            json!({ "msgInfos": infos.to_string(), "imei": imei }),
        )
    } else {
        let host = zalo_protocol::http::resolve_host(&smap, &["chat", "chat4"])
            .unwrap_or_else(|| "https://tt-chat4-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/message/deliveredv2",
            json!({ "msgInfos": infos.to_string() }),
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
    Ok(())
}

pub(crate) async fn mark_delivered_bg(ctx: &EngineContext, tid: &str, hide_delivered: bool) {
    if hide_delivered {
        tracing::debug!(thread_id = tid, "privacy blocked background deliveredv2");
        return;
    }
    let _ = mark_delivered(ctx, tid, &[]).await;
}

pub(crate) async fn mark_seen(
    ctx: &EngineContext,
    thread_id: &str,
    msg_ids: &[String],
    hide_delivered: bool,
    hide_seen: bool,
) -> Result<(), String> {
    if hide_delivered && hide_seen {
        tracing::debug!(thread_id, "privacy blocked deliveredv2 + seenv2");
        return Ok(());
    }
    if !hide_delivered {
        let _ = mark_delivered(ctx, thread_id, msg_ids).await;
    } else {
        tracing::debug!(thread_id, "privacy blocked deliveredv2");
    }
    if hide_seen {
        tracing::debug!(thread_id, "privacy blocked seenv2");
        return Ok(());
    }

    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let is_group = ctx.is_group(thread_id);
    if let Some(data) = build_seen_msg_items(ctx, thread_id, is_group, msg_ids) {
        let infos = if is_group {
            json!({ "data": data, "grid": thread_id })
        } else {
            json!({ "data": data, "senderId": thread_id })
        };
        let smap = ctx.service_map_value();
        let (host, path, payload) = if is_group {
            let host = zalo_protocol::http::resolve_host(&smap, &["group"])
                .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
            (
                host,
                "/api/group/seenv2",
                json!({ "msgInfos": infos.to_string(), "imei": imei }),
            )
        } else {
            let host = zalo_protocol::http::resolve_host(&smap, &["chat", "chat4"])
                .unwrap_or_else(|| "https://tt-chat4-wpa.chat.zalo.me".to_string());
            (
                host,
                "/api/message/seenv2",
                json!({ "msgInfos": infos.to_string(), "imei": imei }),
            )
        };
        let last_resp = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            path,
            &payload,
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())?;
        let v2_ec = last_resp
            .get("error_code")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let missing_group_si = is_group
            && data
                .first()
                .and_then(|x| x.get("si"))
                .and_then(Value::as_str)
                .map(|s| s.is_empty() || s == "0")
                .unwrap_or(true);
        if v2_ec != 0 || missing_group_si {
            let numeric_ids: Vec<Value> = data
                .iter()
                .filter_map(|item| item.get("gmi").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map(|s| {
                    s.parse::<i64>()
                        .map(Value::from)
                        .unwrap_or_else(|_| Value::String(s.to_string()))
                })
                .collect();
            if !numeric_ids.is_empty() {
                let (v1_path, v1_payload) = if is_group {
                    (
                        "/api/group/seen",
                        json!({
                            "msg_ids": numeric_ids,
                            "grid": thread_id.parse::<i64>().map(Value::from).unwrap_or_else(|_| json!(thread_id)),
                        }),
                    )
                } else {
                    (
                        "/api/message/seen",
                        json!({
                            "msg_ids": numeric_ids,
                            "senderId": thread_id.parse::<i64>().map(Value::from).unwrap_or_else(|_| json!(thread_id)),
                        }),
                    )
                };
                let _ = zalo_protocol::http::pc_post(
                    &proto_ctx,
                    &parts.secret,
                    &host,
                    v1_path,
                    &v1_payload,
                    Some(&parts.cookies),
                )
                .await;
            }
        }
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let _ = set_unread_mark(ctx, thread_id, false).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.db.mark_thread_read(thread_id);
    Ok(())
}

pub(crate) fn clear_unread_local(ctx: &EngineContext, tid: &str) {
    ctx.db.mark_thread_read(tid);
}

/// Mark a batch of conversations as read both locally in SQLite and on the Zalo server
/// (`set_unread_mark(..., false)` + `mark_seen(...)` with bounded concurrency).
pub(crate) async fn mark_all_threads_read(
    ctx: &EngineContext,
    thread_ids: &[String],
    hide_delivered: bool,
    hide_seen: bool,
) -> Result<usize, String> {
    let guard = ctx.session_guard();
    let mut unique: Vec<String> = Vec::with_capacity(thread_ids.len());
    for raw in thread_ids {
        let tid = raw.trim();
        if !tid.is_empty() && tid != "0" && !unique.iter().any(|x| x == tid) {
            unique.push(tid.to_string());
        }
    }
    if unique.is_empty() {
        return Ok(0);
    }
    // Always persist local read state immediately so restarts never restore cleared badges.
    for tid in &unique {
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        ctx.db.mark_thread_read(tid);
    }
    // Sync to Zalo server in bounded parallel chunks (max 4 in flight).
    let mut synced = 0usize;
    for chunk in unique.chunks(4) {
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        let mut join_set = tokio::task::JoinSet::new();
        for tid in chunk {
            let ctx_c = ctx.clone();
            let tid_c = tid.clone();
            join_set.spawn(async move {
                let r1 = mark_seen(&ctx_c, &tid_c, &[], hide_delivered, hide_seen).await;
                if r1.is_err() {
                    let _ = set_unread_mark(&ctx_c, &tid_c, false).await;
                }
                r1.is_ok()
            });
        }
        while let Some(res) = join_set.join_next().await {
            if matches!(res, Ok(true)) {
                synced += 1;
            }
        }
    }
    Ok(synced.max(unique.len()))
}

fn build_seen_msg_items(
    ctx: &EngineContext,
    thread_id: &str,
    is_group: bool,
    msg_ids: &[String],
) -> Option<Vec<Value>> {
    let info = ctx.db.latest_seen_info(thread_id);
    if !msg_ids.is_empty() {
        let (fallback_cmi, fallback_si, fallback_mt, fallback_ts) = info
            .as_ref()
            .map(|(_, cmi, si, mt, ts)| (cmi.clone(), si.clone(), mt.clone(), *ts))
            .unwrap_or_else(|| (String::new(), String::new(), "webchat".to_string(), 0));
        let si = if is_group {
            if !fallback_si.is_empty() && fallback_si.chars().all(|c| c.is_ascii_digit()) {
                fallback_si
            } else {
                "0".to_string()
            }
        } else {
            thread_id.to_string()
        };
        let di = if is_group { thread_id } else { "0" };
        let items: Vec<Value> = msg_ids
            .iter()
            .filter(|id| !id.trim().is_empty())
            .map(|gmi| {
                json!({
                    "cmi": if fallback_cmi.is_empty() { gmi.as_str() } else { fallback_cmi.as_str() },
                    "gmi": gmi,
                    "si": si,
                    "di": di,
                    "mt": if fallback_mt.is_empty() { "webchat" } else { fallback_mt.as_str() },
                    "st": 0,
                    "at": 0,
                    "cmd": 0,
                    "ts": fallback_ts.max(0),
                })
            })
            .collect();
        return (!items.is_empty()).then_some(items);
    }
    let (gmi, cmi, sender, mt, ts) = info?;
    if gmi.trim().is_empty() {
        return None;
    }
    let si = if is_group {
        if !sender.is_empty() && sender.chars().all(|c| c.is_ascii_digit()) {
            sender
        } else if let Some(uid) = ctx.db.find_uid_by_name(&sender) {
            uid
        } else {
            "0".to_string()
        }
    } else {
        thread_id.to_string()
    };
    let di = if is_group { thread_id } else { "0" };
    Some(vec![json!({
        "cmi": if cmi.is_empty() { gmi.as_str() } else { cmi.as_str() },
        "gmi": gmi,
        "si": si,
        "di": di,
        "mt": if mt.is_empty() { "webchat" } else { mt.as_str() },
        "st": 0,
        "at": 0,
        "cmd": 0,
        "ts": ts.max(0),
    })])
}

pub(crate) fn get_msg_status_cached(ctx: &EngineContext, thread_id: &str) -> Vec<MsgStatusEntry> {
    let rows = ctx.db.list_msg_status(thread_id);
    rows.into_iter()
        .map(|(uid, seen_msg_id, deliver_msg_id, updated_ts)| {
            let (name, avatar) = ctx.db.lookup_user_meta(&uid);
            MsgStatusEntry {
                uid,
                name,
                avatar,
                seen_msg_id,
                deliver_msg_id,
                updated_ts,
            }
        })
        .collect()
}

pub(crate) async fn get_msg_status(
    ctx: &EngineContext,
    thread_id: &str,
    member_ids: &[String],
) -> Result<Vec<MsgStatusEntry>, String> {
    let guard = ctx.session_guard();
    let tid = thread_id.trim();
    if tid.is_empty() {
        return Err("missing thread_id".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let me_uid = proto_ctx.uid.clone().unwrap_or_default();
    let is_group = ctx.is_group(tid);
    let smap = ctx.service_map_value();

    let (host, path, inner_param) = if is_group {
        let mut ids: Vec<String> = member_ids
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "0" && s != &me_uid)
            .collect();
        if ids.is_empty() {
            let infos = group_infos_bulk(ctx, &[tid.to_string()]).await;
            if let Some(info) = infos.into_iter().next() {
                for m in info.members {
                    if !m.uid.is_empty() && m.uid != "0" && m.uid != me_uid && !ids.contains(&m.uid)
                    {
                        ids.push(m.uid);
                    }
                }
            }
        }
        let host = zalo_protocol::http::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/group/getStatusMsg",
            json!({ "data": [{ "tId": tid, "ids": ids }] }).to_string(),
        )
    } else {
        let host = zalo_protocol::http::resolve_host(&smap, &["chat"])
            .unwrap_or_else(|| "https://tt-chat2-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/message/getStatusMsg",
            json!({ "data": [{ "tId": tid }] }).to_string(),
        )
    };

    let resp = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &json!({ "param": inner_param }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;

    let now = now_millis();
    let mut root_val = resp.clone();
    if let Some(d) = resp.get("data") {
        let parsed = match d {
            Value::String(s) => serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null),
            other => other.clone(),
        };
        if let Some(inner_d) = parsed.get("data") {
            let inner_parsed = match inner_d {
                Value::String(s) => serde_json::from_str::<Value>(s.trim()).unwrap_or(Value::Null),
                other => other.clone(),
            };
            if inner_parsed.is_object() {
                root_val = inner_parsed;
            } else if parsed.is_object() {
                root_val = parsed;
            }
        } else if parsed.is_object() {
            root_val = parsed;
        }
    }
    let infos = root_val
        .get("statusInfos")
        .or_else(|| root_val.pointer("/data/statusInfos"))
        .or_else(|| resp.pointer("/data/statusInfos"))
        .or_else(|| resp.get("statusInfos"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut unknown_uids: Vec<String> = Vec::new();
    for info in &infos {
        let Some(arr) = info.get("ids").and_then(Value::as_array) else {
            continue;
        };
        for item in arr {
            let uid = item
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(String::from)
                        .or_else(|| v.as_i64().map(|n| n.to_string()))
                })
                .unwrap_or_default();
            if uid.is_empty() || uid == "0" || uid == me_uid {
                continue;
            }
            let seen_id = item
                .get("seen")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .unwrap_or(0);
            let deliv_id = item
                .get("deliver")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .unwrap_or(0);
            if !ctx.check_session_guard(&guard) {
                return Err("session changed".into());
            }
            ctx.db.upsert_msg_status(tid, &uid, seen_id, deliv_id, now);
            let (name, _) = ctx.db.lookup_user_meta(&uid);
            if name.trim().is_empty() && !unknown_uids.contains(&uid) {
                unknown_uids.push(uid);
            }
        }
    }

    let mut fetched_avatars: HashMap<String, String> = HashMap::new();
    if !unknown_uids.is_empty() {
        let phones: Vec<String> = unknown_uids.iter().map(|u| format!("{u}_0")).collect();
        let prof_host = zalo_protocol::http::resolve_host(&smap, &["profile"])
            .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
        if let Ok(pr) = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &prof_host,
            "/api/social/friend/getprofiles/v2",
            &json!({
                "phonebook_version": 0,
                "friend_pversion_map": phones,
                "avatar_size": 240,
                "language": "vi",
                "show_online_status": 0,
                "imei": parts.imei,
            }),
            Some(&parts.cookies),
        )
        .await
        {
            for bucket in [
                "/data/changed_profiles",
                "/data/unchanged_profiles",
                "/changed_profiles",
                "/unchanged_profiles",
            ] {
                if let Some(obj) = pr.pointer(bucket).and_then(Value::as_object) {
                    for (k, v) in obj {
                        let uid = k.split('_').next().unwrap_or(k).to_string();
                        let name = v
                            .get("displayName")
                            .or_else(|| v.get("zaloName"))
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        let av = v
                            .get("avatar")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if !uid.is_empty() && !name.is_empty() && ctx.check_session_guard(&guard) {
                            ctx.db.remember_user(&uid, &name);
                        }
                        if !uid.is_empty() && !av.is_empty() {
                            fetched_avatars.insert(uid, av);
                        }
                    }
                }
            }
        }
    }

    let mut entries = get_msg_status_cached(ctx, tid);
    if !fetched_avatars.is_empty() {
        for entry in &mut entries {
            if entry.avatar.is_empty()
                && let Some(av) = fetched_avatars.get(&entry.uid)
            {
                entry.avatar = av.clone();
            }
        }
    }
    Ok(entries)
}

pub(crate) async fn get_last_seen_bulk(
    ctx: &EngineContext,
    oneone: &[String],
    group: &[String],
) -> Result<HashMap<String, String>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["chat"])
        .unwrap_or_else(|| "https://tt-chat2-wpa.chat.zalo.me".to_string());
    let param = json!({ "group": group, "oneone": oneone }).to_string();
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/preloadconvers/get-last-seen",
        &json!({ "param": param }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let data = v.get("data").unwrap_or(&v);
    let mut out = HashMap::new();
    for key in ["oneone", "group"] {
        if let Some(arr) = data.get(key).and_then(Value::as_array) {
            for item in arr {
                let id = str_of(item, "id");
                let last_msg = str_of(item, "lastMsgId");
                if !id.is_empty() && !last_msg.is_empty() {
                    out.insert(id, last_msg);
                }
            }
        }
    }
    Ok(out)
}

pub fn classify_msg_receipts(
    m: &Message,
    entries: &[MsgStatusEntry],
    my_uid: &str,
    peer_name: &str,
    peer_avatar: &str,
    is_group: bool,
    group_members: &[GroupMember],
) -> MsgReceiptReport {
    let msg_num = m.id.trim().parse::<i64>().unwrap_or(0);
    let member_map: HashMap<&str, &GroupMember> = group_members
        .iter()
        .filter(|gm| !gm.uid.is_empty())
        .map(|gm| (gm.uid.as_str(), gm))
        .collect();
    let sender_uid = m.sender_uid.trim();
    let sender_name = m.sender.trim();
    let is_excluded = |uid: &str, name: &str| -> bool {
        if uid.is_empty() || uid == "0" {
            return true;
        }
        if !my_uid.is_empty() && uid == my_uid {
            return true;
        }
        if !m.mine {
            if !sender_uid.is_empty() && uid == sender_uid {
                return true;
            }
            if sender_uid.is_empty()
                && !sender_name.is_empty()
                && !name.is_empty()
                && name == sender_name
            {
                return true;
            }
        }
        false
    };

    let mut seen = Vec::new();
    let mut delivered = Vec::new();
    let mut accounted: HashSet<String> = HashSet::new();
    for e in entries {
        let mut item = e.clone();
        if let Some(gm) = member_map.get(item.uid.as_str()) {
            if item.name.trim().is_empty() && !gm.name.trim().is_empty() {
                item.name = gm.name.clone();
            }
            if item.avatar.trim().is_empty() && !gm.avatar.trim().is_empty() {
                item.avatar = gm.avatar.clone();
            }
        }
        if is_excluded(&item.uid, item.name.trim()) {
            continue;
        }
        if item.name.trim().is_empty() && !is_group && !peer_name.trim().is_empty() {
            item.name = peer_name.to_string();
        }
        if item.avatar.trim().is_empty() && !is_group && !peer_avatar.trim().is_empty() {
            item.avatar = peer_avatar.to_string();
        }
        if item.name.trim().is_empty() {
            item.name = "Member".to_string();
        }
        if msg_num > 0 && item.seen_msg_id > 0 && msg_num <= item.seen_msg_id {
            accounted.insert(item.uid.clone());
            seen.push(item);
        } else if msg_num > 0 && item.deliver_msg_id > 0 && msg_num <= item.deliver_msg_id {
            accounted.insert(item.uid.clone());
            delivered.push(item);
        }
    }

    let mut unseen = Vec::new();
    if is_group {
        for gm in group_members {
            if accounted.contains(&gm.uid) || is_excluded(&gm.uid, gm.name.trim()) {
                continue;
            }
            unseen.push(MsgStatusEntry {
                uid: gm.uid.clone(),
                name: if gm.name.trim().is_empty() {
                    "Member".to_string()
                } else {
                    gm.name.clone()
                },
                avatar: gm.avatar.clone(),
                seen_msg_id: 0,
                deliver_msg_id: 0,
                updated_ts: 0,
            });
        }
    }

    let overall = if m.failed {
        ReceiptOverall::Failed
    } else if m.pending {
        ReceiptOverall::Pending
    } else if !seen.is_empty() || m.seen {
        ReceiptOverall::Seen
    } else if !delivered.is_empty() || m.delivered || !m.mine {
        ReceiptOverall::Delivered
    } else {
        ReceiptOverall::Sent
    };
    MsgReceiptReport {
        overall,
        seen,
        delivered,
        unseen,
    }
}
