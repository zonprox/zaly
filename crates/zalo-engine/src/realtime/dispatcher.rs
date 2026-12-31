//! Translate incoming WS payloads into SQLite updates and typed [`DomainEvent`] notifications.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use zalo_domain::events::DomainEvent;
use zalo_storage::ThreadReactionOp;

use super::dispatcher_messages::dispatch_messages;
use super::queue::id_str;
use crate::context::EngineContext;
use crate::messaging::helpers::{normalize_group_id, parse_jsonish};

const FRIENDS_EVENT_COALESCE: Duration = Duration::from_millis(500);
const GROUP_INFO_COALESCE: Duration = Duration::from_millis(500);

#[cfg(test)]
pub(crate) use super::dispatcher_messages::extract_quoted;

pub(crate) fn is_replay_ws_frame(ws_cmd: u64, sub_cmd: u64) -> bool {
    ws_cmd == 510
        || ws_cmd == 511
        || ((512..=529).contains(&ws_cmd) && !(ws_cmd == 521 && sub_cmd == 0))
}

pub(crate) fn dispatch_chat(ctx: &EngineContext, me_uid: &str, v: &Value) {
    if ctx.app_config.ws_debug {
        log_ws_debug(v);
    }
    let Some(data) = v.get("data") else {
        return;
    };
    let effective_me_uid: String = if !me_uid.trim().is_empty() {
        me_uid.trim().to_string()
    } else {
        ctx.current_uid().unwrap_or_default()
    };
    if effective_me_uid.is_empty() {
        return;
    }
    if ctx.current_uid().as_deref() != Some(effective_me_uid.as_str()) {
        return;
    }
    let db_owner = ctx.db.current_owner_uid();
    if let Some(owner) = db_owner.as_deref()
        && owner != effective_me_uid
    {
        return;
    }
    #[cfg(not(test))]
    if db_owner.is_none() {
        return;
    }
    let me_global = ctx.db.setting("me_global").unwrap_or_default();
    let is_me = |uid: &str| -> bool {
        uid == "0"
            || (!effective_me_uid.is_empty() && uid == effective_me_uid)
            || (!me_global.is_empty() && uid == me_global)
    };

    let ws_cmd = v.get("cmd").and_then(|x| x.as_u64()).unwrap_or(0);
    let sub_cmd = v.get("subCmd").and_then(|x| x.as_u64()).unwrap_or(0);
    let is_replay = is_replay_ws_frame(ws_cmd, sub_cmd);
    if ws_cmd == 617 && ctx.friends_event_allowed(FRIENDS_EVENT_COALESCE) {
        ctx.emit(DomainEvent::FriendsChanged {
            source: "ws_617".to_string(),
            thread_id: None,
        });
    }
    if ws_cmd == 620 {
        let mut cloud_tid = id_str(
            data.get("threadId")
                .or_else(|| data.get("destId"))
                .or_else(|| data.get("idTo")),
        );
        if (cloud_tid.is_empty() || cloud_tid == "0")
            && let Some(c) = ctx
                .db
                .conversations()
                .into_iter()
                .find(|c| c.conv_type == "cloud")
        {
            cloud_tid = c.id;
        }
        if !cloud_tid.is_empty() {
            let action = data
                .get("action")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            ctx.emit(DomainEvent::CloudSync {
                thread_id: cloud_tid,
                action,
            });
        }
    }

    if let Some(controls) = data.get("controls").and_then(|x| x.as_array()) {
        for c in controls {
            let Some(content) = c.get("content") else {
                continue;
            };
            let act_type = content
                .get("act_type")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            if act_type.contains("friend")
                || act_type.contains("alias")
                || act_type == "add_friend"
                || act_type == "accept_friend"
                || act_type == "remove_friend"
                || act_type == "new_friend"
            {
                if ctx.friends_event_allowed(FRIENDS_EVENT_COALESCE) {
                    ctx.emit(DomainEvent::FriendsChanged {
                        source: act_type.to_string(),
                        thread_id: None,
                    });
                }
                continue;
            }
            if act_type == "del_msg" || act_type == "delete_msg" {
                let ids = crate::messaging::helpers::deleted_ids_from_content(
                    &content.get("data").unwrap_or(content).to_string(),
                );
                let del_tid = id_str(
                    content
                        .pointer("/data/threadId")
                        .or_else(|| content.pointer("/data/destId"))
                        .or_else(|| content.pointer("/data/grid"))
                        .or_else(|| content.get("threadId"))
                        .or_else(|| content.get("destId")),
                );
                let del_tid = normalize_group_id(&del_tid);
                if !ids.is_empty() && !del_tid.is_empty() && del_tid != "0" {
                    ctx.db.delete_messages_in_thread(&del_tid, &ids);
                    ctx.msg_caches.invalidate_thread_msg_cache(&del_tid);
                    ctx.emit(DomainEvent::MessageDeleted {
                        thread_id: del_tid,
                        ids,
                    });
                }
                continue;
            }
            let eff_act = if !act_type.is_empty() {
                act_type
            } else {
                content.get("act").and_then(|x| x.as_str()).unwrap_or("")
            };
            if matches!(
                eff_act,
                "update_setting"
                    | "group_setting"
                    | "change_setting"
                    | "group_event"
                    | "update_group"
                    | "add_admin"
                    | "remove_admin"
                    | "change_owner"
            ) {
                let parsed_data = content
                    .get("data")
                    .and_then(|d| match d {
                        Value::String(s) => parse_jsonish(s),
                        other => Some(other.clone()),
                    })
                    .unwrap_or(Value::Null);
                let raw_gid = first_nonzero_id([
                    parsed_data.get("groupId"),
                    parsed_data.get("grid"),
                    parsed_data.get("threadId"),
                    parsed_data.get("idTo"),
                    parsed_data.get("destId"),
                ]);
                let raw_gid = if raw_gid.is_empty() {
                    first_nonzero_id([
                        content.get("groupId"),
                        content.get("grid"),
                        content.get("threadId"),
                        content.get("idTo"),
                        content.get("destId"),
                    ])
                } else {
                    raw_gid
                };
                let gid = normalize_unread_tid(&raw_gid);
                if !gid.is_empty()
                    && gid != "0"
                    && ctx.group_info_invalidation_allowed(&gid, GROUP_INFO_COALESCE)
                {
                    ctx.emit(DomainEvent::GroupInfoInvalidated { group_id: gid });
                }
                continue;
            }
            if act_type != "file_done" {
                continue;
            }
            let file_id = content
                .get("fileId")
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let url = content
                .pointer("/data/url")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if file_id.is_empty() || url.is_empty() {
                continue;
            }
            if let Ok(mut map) = EngineContext::lock(&ctx.upload_waiters)
                && let Some(tx) = map.remove(&file_id)
            {
                let _ = tx.send(url.clone());
            }
            ctx.emit(DomainEvent::UploadCompleted { file_id, url });
        }
    }

    let mut cleared_unreads = HashSet::new();
    dispatch_reactions(ctx, data, ws_cmd, &effective_me_uid, &is_me);
    dispatch_messages(ctx, data, &effective_me_uid, &is_me, is_replay);
    dispatch_receipts(ctx, data, &effective_me_uid, &is_me, &mut cleared_unreads);
    dispatch_clear_unreads(ctx, data, &mut cleared_unreads);
    dispatch_actions_and_presence(ctx, data);
}

fn dispatch_reactions(
    ctx: &EngineContext,
    data: &Value,
    ws_cmd: u64,
    effective_me_uid: &str,
    is_me: &dyn Fn(&str) -> bool,
) {
    for key in ["reacts", "reactGroups"] {
        let Some(arr) = data.get(key).and_then(|x| x.as_array()) else {
            continue;
        };
        let is_group = key == "reactGroups";
        if ctx.core_config.sidecar_debug {
            let first = arr.first().cloned().unwrap_or(Value::Null);
            tracing::debug!("[react] {key} count={} first={first}", arr.len());
        }
        for r in arr {
            let c = match r.get("content") {
                Some(Value::String(s)) => parse_jsonish(s).unwrap_or(Value::Null),
                Some(other) => other.clone(),
                None => Value::Null,
            };
            let mut icon = c
                .get("rIcon")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            let r_type = c.get("rType").and_then(|x| x.as_i64()).unwrap_or(0);
            if icon.is_empty() && r_type > 0 {
                icon = zalo_content::reaction::official_reaction_icon(r_type)
                    .unwrap_or("")
                    .to_string();
            }
            let r_msgs: Vec<(String, String)> = if let Some(arr_m) = c
                .get("rMsg")
                .and_then(|x| x.as_array())
                .filter(|a| !a.is_empty())
            {
                arr_m
                    .iter()
                    .map(|item| {
                        let t = item
                            .get("gMsgID")
                            .or_else(|| item.get("msgId"))
                            .map(|x| match x {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .unwrap_or_default();
                        let ct = item
                            .get("cMsgID")
                            .or_else(|| item.get("cliMsgId"))
                            .map(|x| match x {
                                Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .unwrap_or_default();
                        (t, ct)
                    })
                    .filter(|(t, ct)| !t.is_empty() || !ct.is_empty())
                    .collect()
            } else {
                Vec::new()
            };
            if r_msgs.is_empty() {
                continue;
            }
            let from = id_str(r.get("uidFrom"));
            let to = id_str(r.get("idTo"));
            let from_is_me = is_me(&from);
            let thread = if is_group {
                to.trim_start_matches('g').to_string()
            } else if to.is_empty() || to == "0" {
                from.clone()
            } else if from_is_me {
                to.clone()
            } else {
                from.clone()
            };
            if thread.is_empty() || thread == "0" {
                continue;
            }
            let uid = if from_is_me {
                effective_me_uid.to_string()
            } else {
                from.clone()
            };
            let name = {
                let top = id_str(r.get("dName"));
                if top.is_empty() {
                    id_str(c.get("dName"))
                } else {
                    top
                }
            };
            if !name.is_empty() && !uid.is_empty() {
                ctx.db.remember_user(&uid, &name);
            }
            let remove = r_type == -1 || icon.is_empty();
            let base_action_id = {
                let m = id_str(r.get("msgId"));
                if !m.is_empty() && m != "0" {
                    m
                } else {
                    id_str(r.get("actionId"))
                }
            };
            for (mi, (target, cli_target)) in r_msgs.into_iter().enumerate() {
                let action_id = if base_action_id.is_empty() || mi == 0 {
                    base_action_id.clone()
                } else {
                    format!("{base_action_id}_{mi}")
                };
                if !action_id.is_empty() && !ctx.mark_reaction_action_seen(&action_id) {
                    continue;
                }
                let applied = ctx.db.apply_reaction_in_thread(&ThreadReactionOp {
                    thread_id: &thread,
                    msg_id: &target,
                    cli_msg_id: &cli_target,
                    action_id: &action_id,
                    icon: &icon,
                    uid: &uid,
                    remove,
                });
                if !applied && !action_id.is_empty() {
                    continue;
                }
                let target_mine = ctx
                    .db
                    .is_self_message_in_thread(&thread, &target, &cli_target);
                let is_historical = matches!(ws_cmd, 610 | 611);
                ctx.emit(DomainEvent::MessageReaction {
                    thread_id: thread.clone(),
                    msg_id: target,
                    cli_msg_id: cli_target,
                    action_id,
                    icon: icon.clone(),
                    uid: uid.clone(),
                    sender_name: name.clone(),
                    historical: is_historical,
                    removed: remove,
                    target_mine,
                });
            }
        }
    }
}

fn first_nonzero_id<'a>(candidates: impl IntoIterator<Item = Option<&'a Value>>) -> String {
    for c in candidates {
        let s = id_str(c);
        if !s.is_empty() && s != "0" {
            return s;
        }
    }
    String::new()
}

struct ReceiptDispatchCtx<'a> {
    ctx: &'a EngineContext,
    now_ts: i64,
    effective_me_uid: &'a str,
    is_me: &'a dyn Fn(&str) -> bool,
    cleared_unreads: &'a mut HashSet<String>,
}

fn dispatch_receipt_item(rcx: &mut ReceiptDispatchCtx<'_>, d: &Value, default_seen: bool) {
    let ctx = rcx.ctx;
    let is_seen = default_seen
        || d.get("seen")
            .and_then(|x| {
                x.as_i64()
                    .or_else(|| x.as_bool().map(|b| if b { 1 } else { 0 }))
            })
            .unwrap_or(0)
            != 0
        || d.get("seenUids")
            .and_then(|x| x.as_array())
            .is_some_and(|a| !a.is_empty());
    let msg_id_num = d
        .get("msgId")
        .or_else(|| d.get("gMsgId"))
        .or_else(|| d.get("lastMsgId"))
        .and_then(|x| {
            x.as_i64()
                .or_else(|| x.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(0);
    let ts = d
        .get("ts")
        .or_else(|| d.get("actionTs"))
        .and_then(|x| {
            x.as_i64()
                .or_else(|| x.as_str().and_then(|s| s.parse::<i64>().ok()))
        })
        .unwrap_or(0);
    let seen_uids: Vec<String> = d
        .get("seenUids")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .map(|v| id_str(Some(v)))
                .filter(|s| !s.is_empty() && s != "0")
                .collect()
        })
        .unwrap_or_default();
    let deliv_uids: Vec<String> = d
        .get("deliveredUids")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .map(|v| id_str(Some(v)))
                .filter(|s| !s.is_empty() && s != "0")
                .collect()
        })
        .unwrap_or_default();
    let from_uid = id_str(d.get("uidFrom").or_else(|| d.get("fromUid")));
    let from_is_me = !from_uid.is_empty() && (rcx.is_me)(&from_uid);
    let self_read = is_seen
        && (from_is_me
            || (!rcx.effective_me_uid.is_empty() && seen_uids.iter().any(|u| (rcx.is_me)(u))));

    let explicit_thread = first_nonzero_id([
        d.get("groupId"),
        d.get("threadId"),
        d.get("idTo"),
        d.get("toid"),
    ]);
    let thread = if !explicit_thread.is_empty() {
        explicit_thread
    } else if !self_read && !from_is_me && !from_uid.is_empty() && from_uid != "0" {
        from_uid.clone()
    } else if let Some(u) = seen_uids
        .iter()
        .chain(deliv_uids.iter())
        .find(|u| !(rcx.is_me)(u))
    {
        u.clone()
    } else {
        String::new()
    };
    if thread.is_empty() {
        return;
    }
    let stamp = if ts > 0 { ts } else { rcx.now_ts };
    if msg_id_num > 0 {
        if !seen_uids.is_empty() || !deliv_uids.is_empty() {
            for u in &seen_uids {
                ctx.db
                    .upsert_msg_status(&thread, u, msg_id_num, msg_id_num, stamp);
            }
            for u in &deliv_uids {
                ctx.db.upsert_msg_status(&thread, u, 0, msg_id_num, stamp);
            }
        } else if !ctx.is_group(&thread) {
            ctx.db.upsert_msg_status(
                &thread,
                &thread,
                if is_seen { msg_id_num } else { 0 },
                msg_id_num,
                stamp,
            );
        } else if !from_uid.is_empty() && from_uid != "0" {
            ctx.db.upsert_msg_status(
                &thread,
                &from_uid,
                if is_seen { msg_id_num } else { 0 },
                msg_id_num,
                stamp,
            );
        }
    }
    if self_read {
        let tid = normalize_unread_tid(&thread);
        if !tid.is_empty() && tid != "0" && rcx.cleared_unreads.insert(tid.clone()) {
            ctx.db.mark_thread_read(&tid);
            ctx.emit(DomainEvent::UnreadCleared { thread_id: tid });
        }
    }
    ctx.emit(DomainEvent::MessageReceipt {
        thread_id: thread,
        seen: is_seen,
        ts,
        msg_id: msg_id_num,
        seen_uids,
        delivered_uids: deliv_uids,
    });
}

fn dispatch_receipts(
    ctx: &EngineContext,
    data: &Value,
    effective_me_uid: &str,
    is_me: &dyn Fn(&str) -> bool,
    cleared_unreads: &mut HashSet<String>,
) {
    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let mut rcx = ReceiptDispatchCtx {
        ctx,
        now_ts,
        effective_me_uid,
        is_me,
        cleared_unreads,
    };
    for (key, default_seen) in [
        ("delivereds", false),
        ("groupSeens", true),
        ("seens", true),
        ("seenMsgs", true),
    ] {
        if let Some(arr) = data.get(key).and_then(|x| x.as_array()) {
            for d in arr {
                dispatch_receipt_item(&mut rcx, d, default_seen);
            }
        }
    }
    if let Some(arr) = data.get("controls").and_then(|x| x.as_array()) {
        for c in arr {
            let Some(content) = c.get("content") else {
                continue;
            };
            let act = content
                .get("act_type")
                .or_else(|| content.get("act"))
                .and_then(|x| x.as_str())
                .unwrap_or("");
            if act != "seen" {
                continue;
            }
            let payload = match content.get("data") {
                Some(Value::String(s)) => parse_jsonish(s).unwrap_or(Value::Null),
                Some(other) => other.clone(),
                None => content.clone(),
            };
            match payload {
                Value::Array(items) => {
                    for item in &items {
                        dispatch_receipt_item(&mut rcx, item, true);
                    }
                }
                obj @ Value::Object(_) => {
                    dispatch_receipt_item(&mut rcx, &obj, true);
                }
                _ => {}
            }
        }
    }
}

fn normalize_unread_tid(raw: &str) -> String {
    let base = normalize_group_id(raw);
    if let Some(rest) = base.strip_prefix('g')
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        rest.to_string()
    } else {
        base
    }
}

fn collect_unread_clear_tids(val: &Value, out: &mut Vec<String>) {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            if !trimmed.is_empty()
                && trimmed != "0"
                && !trimmed.starts_with('{')
                && !trimmed.starts_with('[')
            {
                out.push(normalize_unread_tid(trimmed));
            }
        }
        Value::Number(n) => {
            let s = n.to_string();
            if !s.is_empty() && s != "0" {
                out.push(s);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_unread_clear_tids(item, out);
            }
        }
        Value::Object(map) => {
            for key in [
                "threadId", "groupId", "uid", "userId", "destId", "idTo", "id",
            ] {
                if let Some(v) = map.get(key) {
                    let s = id_str(Some(v));
                    if !s.is_empty() && s != "0" {
                        out.push(normalize_unread_tid(&s));
                        return;
                    }
                }
            }
            for nested_key in ["threads", "threadIds", "uids", "groupIds", "items", "data"] {
                if let Some(nested) = map.get(nested_key) {
                    if let Some(s) = nested.as_str()
                        && let Some(parsed) = parse_jsonish(s)
                    {
                        collect_unread_clear_tids(&parsed, out);
                    } else {
                        collect_unread_clear_tids(nested, out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn collect_from_jsonish(val: &Value, tids: &mut Vec<String>) {
    if let Some(s) = val.as_str() {
        if let Some(parsed) = parse_jsonish(s) {
            collect_unread_clear_tids(&parsed, tids);
        } else {
            let trimmed = s.trim();
            if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
                collect_unread_clear_tids(val, tids);
            }
        }
    } else {
        collect_unread_clear_tids(val, tids);
    }
}

fn dispatch_clear_unreads(ctx: &EngineContext, data: &Value, seen: &mut HashSet<String>) {
    let mut tids: Vec<String> = Vec::new();
    for key in [
        "clearUnreads",
        "clear_unreads",
        "readThreads",
        "clearUnreadInfo",
    ] {
        if let Some(v) = data.get(key) {
            collect_from_jsonish(v, &mut tids);
        }
    }
    if let Some(nested) = data.get("data").and_then(|d| d.get("clearUnreadInfo")) {
        collect_from_jsonish(nested, &mut tids);
    }
    if let Some(arr) = data.get("controls").and_then(|x| x.as_array()) {
        for c in arr {
            let Some(content) = c.get("content") else {
                continue;
            };
            let act = content
                .get("act_type")
                .or_else(|| content.get("act"))
                .and_then(|x| x.as_str())
                .unwrap_or("");
            if matches!(
                act,
                "clearUnreads"
                    | "clear_unreads"
                    | "clear_unread"
                    | "clear_unread_msg"
                    | "mark_read"
                    | "markRead"
            ) {
                if let Some(d) = content.get("data") {
                    collect_from_jsonish(d, &mut tids);
                } else {
                    collect_unread_clear_tids(content, &mut tids);
                }
            }
        }
    }

    for tid in tids {
        if tid.is_empty() || tid == "0" || !seen.insert(tid.clone()) {
            continue;
        }
        ctx.db.mark_thread_read(&tid);
        ctx.emit(DomainEvent::UnreadCleared { thread_id: tid });
    }
}

fn dispatch_actions_and_presence(ctx: &EngineContext, data: &Value) {
    if let Some(arr) = data.get("actions").and_then(|x| x.as_array()) {
        for a in arr {
            let act_type = a.get("act_type").and_then(|x| x.as_str()).unwrap_or("");
            match act_type {
                "typing" => {
                    let raw = a.get("data").and_then(|x| x.as_str()).unwrap_or("");
                    if let Some(uid) = super::dispatcher_messages::extract_quoted(raw, "uid") {
                        ctx.emit(DomainEvent::Typing {
                            thread_id: uid,
                            stopped: false,
                        });
                    }
                }
                "online_status" => {
                    let parsed = a
                        .get("data")
                        .and_then(|x| {
                            x.as_str()
                                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                                .or_else(|| Some(x.clone()))
                        })
                        .unwrap_or(Value::Null);
                    let uid = id_str(parsed.get("uid").or_else(|| parsed.get("userId")));
                    let last = parsed
                        .get("lastOnline")
                        .or_else(|| parsed.get("lastActionTime"))
                        .and_then(|x| x.as_i64().or_else(|| x.as_str()?.parse().ok()))
                        .unwrap_or(0);
                    if !uid.is_empty() {
                        ctx.emit(DomainEvent::Presence {
                            thread_id: uid,
                            last_online_ms: last,
                        });
                    }
                }
                "hidden_convers"
                | "hiddenconvers"
                | "update_hidden_convers"
                | "hide_conversation"
                | "unhide_conversation" => {
                    ctx.emit(DomainEvent::HiddenThreadsChanged);
                }
                _ => {}
            }
        }
    }
    if let Some(arr) = data.get("controls").and_then(|x| x.as_array()) {
        for c in arr {
            let Some(content) = c.get("content") else {
                continue;
            };
            let act = content.get("act").and_then(|x| x.as_str()).unwrap_or("");
            if matches!(
                act,
                "hidden_convers"
                    | "hiddenconvers"
                    | "update_hidden_convers"
                    | "add_hidden_convers"
                    | "del_hidden_convers"
                    | "hide_conversation"
                    | "unhide_conversation"
            ) {
                ctx.emit(DomainEvent::HiddenThreadsChanged);
            } else if act == "online_status" {
                let d = content
                    .get("data")
                    .and_then(|x| {
                        x.as_str()
                            .and_then(|s| serde_json::from_str::<Value>(s).ok())
                            .or_else(|| Some(x.clone()))
                    })
                    .unwrap_or(Value::Null);
                let uid = id_str(d.get("uid").or_else(|| d.get("userId")));
                let last = d
                    .get("lastOnline")
                    .or_else(|| d.get("lastActionTime"))
                    .and_then(|x| x.as_i64().or_else(|| x.as_str()?.parse().ok()))
                    .unwrap_or(0);
                if !uid.is_empty() {
                    ctx.emit(DomainEvent::Presence {
                        thread_id: uid,
                        last_online_ms: last,
                    });
                }
            }
        }
    }
}

fn log_ws_debug(v: &Value) {
    let data = v.get("data");
    let mut keys: Vec<String> = data
        .and_then(|d| d.as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort();
    let cmd = v.get("cmd").and_then(|x| x.as_u64()).unwrap_or(0);
    let sub = v.get("subCmd").and_then(|x| x.as_u64()).unwrap_or(0);
    let msgs = data
        .and_then(|d| d.get("msgs"))
        .and_then(|m| m.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let group_msgs = data
        .and_then(|d| d.get("groupMsgs"))
        .and_then(|m| m.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let page_msgs = data
        .and_then(|d| d.get("pageMsgs"))
        .and_then(|m| m.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let more = data
        .and_then(|d| d.get("more"))
        .map(|x| x.to_string())
        .unwrap_or_default();
    let shape: String = data
        .and_then(|d| {
            d.get("msgs")
                .and_then(|m| m.as_array())
                .filter(|a| !a.is_empty())
                .or_else(|| {
                    d.get("groupMsgs")
                        .and_then(|m| m.as_array())
                        .filter(|a| !a.is_empty())
                })
                .or_else(|| {
                    d.get("pageMsgs")
                        .and_then(|m| m.as_array())
                        .filter(|a| !a.is_empty())
                })
        })
        .and_then(|a| a.first())
        .map(|m| {
            let from = m.get("uidFrom").map(|x| x.to_string()).unwrap_or_default();
            let to = m.get("idTo").map(|x| x.to_string()).unwrap_or_default();
            let mk = m.get("msgKey").map(|x| x.to_string()).unwrap_or_default();
            let mt = m.get("msgType").map(|x| x.to_string()).unwrap_or_default();
            format!("first[uidFrom={from} idTo={to} msgKey={mk} msgType={mt}]")
        })
        .unwrap_or_default();
    tracing::debug!(
        "[wsdbg] cmd={cmd} sub={sub} keys={keys:?} msgs={msgs} groupMsgs={group_msgs} pageMsgs={page_msgs} more={more} {shape}"
    );
}
