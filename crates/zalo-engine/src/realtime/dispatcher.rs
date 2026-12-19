//! Translate incoming WS payloads into SQLite updates and typed [`DomainEvent`] notifications.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use zalo_domain::events::DomainEvent;
use zalo_storage::ThreadReactionOp;

use super::dispatcher_messages::dispatch_messages;
use super::queue::id_str;
use crate::context::EngineContext;
use crate::messaging::helpers::{normalize_group_id, parse_jsonish};

const FRIENDS_EVENT_COALESCE: Duration = Duration::from_millis(500);

#[cfg(test)]
pub(crate) use super::dispatcher_messages::extract_quoted;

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

    dispatch_reactions(ctx, data, ws_cmd, &effective_me_uid, &is_me);
    dispatch_messages(ctx, data, &effective_me_uid, &is_me);
    dispatch_receipts(ctx, data);
    dispatch_clear_unreads(ctx, data);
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

fn dispatch_receipts(ctx: &EngineContext, data: &Value) {
    let now_ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    for (key, default_seen) in [("delivereds", false), ("groupSeens", true), ("seens", true)] {
        if let Some(arr) = data.get(key).and_then(|x| x.as_array()) {
            for d in arr {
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
                let thread = id_str(
                    d.get("groupId")
                        .or_else(|| d.get("threadId"))
                        .or_else(|| d.get("idTo"))
                        .or_else(|| d.get("uidFrom")),
                );
                let thread = if !thread.is_empty() && thread != "0" {
                    thread
                } else if let Some(u) = seen_uids.first().or_else(|| deliv_uids.first()) {
                    u.clone()
                } else {
                    String::new()
                };
                if thread.is_empty() {
                    continue;
                }
                let stamp = if ts > 0 { ts } else { now_ts };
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
                    } else {
                        let fallback_uid = id_str(d.get("uidFrom").or_else(|| d.get("fromUid")));
                        if !fallback_uid.is_empty() && fallback_uid != "0" {
                            ctx.db.upsert_msg_status(
                                &thread,
                                &fallback_uid,
                                if is_seen { msg_id_num } else { 0 },
                                msg_id_num,
                                stamp,
                            );
                        }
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
            if !trimmed.is_empty() && trimmed != "0" {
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

fn dispatch_clear_unreads(ctx: &EngineContext, data: &Value) {
    let mut tids: Vec<String> = Vec::new();
    for key in ["clearUnreads", "clear_unreads", "readThreads"] {
        if let Some(v) = data.get(key) {
            if let Some(s) = v.as_str()
                && let Some(parsed) = parse_jsonish(s)
            {
                collect_unread_clear_tids(&parsed, &mut tids);
            } else {
                collect_unread_clear_tids(v, &mut tids);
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
            if matches!(
                act,
                "clearUnreads" | "clear_unreads" | "clear_unread" | "mark_read" | "markRead"
            ) {
                if let Some(d) = content.get("data") {
                    if let Some(s) = d.as_str()
                        && let Some(parsed) = parse_jsonish(s)
                    {
                        collect_unread_clear_tids(&parsed, &mut tids);
                    } else {
                        collect_unread_clear_tids(d, &mut tids);
                    }
                } else {
                    collect_unread_clear_tids(content, &mut tids);
                }
            }
        }
    }

    let mut seen = std::collections::HashSet::new();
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
