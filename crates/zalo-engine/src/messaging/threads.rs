//! Conversation list fetching, local instant snapshots, sorting, and auxiliary overlays.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_domain::model::conversation::{LabelState, Thread};

use super::moderation::{
    get_archived_conversations, get_hidden_conversations, get_pin_conversations,
    server_hidden_pin_active, sync_server_hidden_pin_md5, thread_pin_ids,
};
use super::threads_fetch::threads_raw;
use crate::context::EngineContext;
use crate::productivity::labels::get_conversation_labels_raw;
use crate::social::presence::format_last_online;
use crate::social::resolve::{
    clean_media_url, fetch_friends_raw, group_infos_bulk, id_text, is_my_documents_profile,
    looks_like_global_id, user_profiles_bulk,
};
use crate::wire_mappers::num_of;
use crate::wire_mappers::thread::{
    default_label_palette, extract_id_list, parse_labels_value, sort_threads, thread_from_value,
};

pub(crate) fn build_friend_thread_row(
    f: &Value,
    id: &str,
    name: &str,
    avatar: &str,
    ftype: i64,
    is_oa: bool,
    is_cloud: bool,
) -> Value {
    json!({
        "id": id,
        "name": name,
        "last": "",
        "presence": f.get("status").and_then(|x| x.as_str()).unwrap_or(""),
        "is_active": f.get("isActive").and_then(|x| x.as_i64()).unwrap_or(0),
        "last_active": f.get("lastActionTime").and_then(|x| x.as_i64()).unwrap_or(0),
        "avatar": avatar,
        "type": ftype,
        "oa": is_oa,
        "cloud": is_cloud,
        "isFriend": !is_oa && !is_cloud,
    })
}

fn normalize_hidden_thread_id(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('u')
        .or_else(|| trimmed.strip_prefix('g'))
        .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or(trimmed)
}

pub(crate) fn threads_local_instant(ctx: &EngineContext) -> Vec<Thread> {
    let convs = ctx.db.conversations();
    if convs.is_empty() {
        return Vec::new();
    }
    let aliases = ctx.cached_aliases();
    let names = ctx.user_names_with_aliases();
    let muted_set = ctx.db.server_muted_ids();
    let deleted_cutoffs = ctx.db.deleted_thread_cutoffs().unwrap_or_default();
    let local_pin_ids: HashSet<String> = thread_pin_ids(ctx).into_iter().collect();
    let server_pin_active = server_hidden_pin_active(ctx);
    let ids: Vec<String> = convs
        .iter()
        .filter(|r| !r.id.trim().is_empty() && r.id != "0")
        .map(|r| r.id.clone())
        .collect();
    let previews = ctx.db.latest_previews_batch(&ids);
    let sender_meta = ctx.db.latest_sender_meta_batch(&ids, &names);
    let me_uid = ctx.current_uid().unwrap_or_default();
    let send2me_id = ctx.send2me_id();
    let unread_ids: Vec<String> = convs
        .iter()
        .filter(|r| r.unread > 0)
        .map(|r| r.id.clone())
        .collect();
    let mention_unreads = ctx.db.unread_mention_thread_ids(&me_uid, &unread_ids);
    let replied_threads = ctx.db.replied_thread_ids();
    let mut out: Vec<Thread> = convs
        .into_iter()
        .filter(|r| !r.id.trim().is_empty() && r.id != "0")
        .filter_map(|r| {
            let is_cloud = r.conv_type == "cloud"
                || send2me_id.as_deref() == Some(r.id.as_str())
                || (!me_uid.is_empty() && r.id == me_uid);
            let is_group = r.conv_type == "group";
            let is_oa = !is_cloud && r.conv_type == "oa";
            let latest_preview_ts = previews.get(&r.id).map(|p| p.2).unwrap_or(0);
            let effective_ts = r.last_ts.max(latest_preview_ts);
            if !is_cloud
                && deleted_cutoffs
                    .get(&r.id)
                    .is_some_and(|&cutoff| effective_ts <= cutoff)
            {
                return None;
            }
            let alias = if !is_group && !is_cloud {
                aliases
                    .get(&r.id)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            } else {
                None
            };
            let name = if is_cloud {
                if r.conv_type == "cloud" {
                    zalo_domain::model::resolve_cloud_display_name(&r.name, &r.id)
                } else {
                    zalo_domain::model::DEFAULT_MY_DOCUMENTS_NAME.to_string()
                }
            } else if let Some(al) = alias {
                al
            } else if !r.name.trim().is_empty() {
                r.name.clone()
            } else if let Some(n) = names.get(&r.id).filter(|s| !s.trim().is_empty()) {
                n.clone()
            } else {
                r.id.clone()
            };
            let muted = r.muted || muted_set.contains(&r.id);
            let (last, last_ts) = if let Some((_mt, text, ts, dir, sender)) = previews.get(&r.id) {
                let ts = *ts;
                if ts > 0 && ts >= r.last_ts && !text.trim().is_empty() && text != "[Tin nhắn]" {
                    let body: String = text.trim().chars().take(120).collect();
                    let formatted = if dir == "me" {
                        if body.starts_with("Bạn:") || body.starts_with("You:") {
                            body
                        } else {
                            format!("Bạn: {body}")
                        }
                    } else if is_group {
                        let resolved_sender = sender_meta
                            .get(&r.id)
                            .map(|(_, nm)| nm.trim())
                            .filter(|nm| !nm.is_empty())
                            .unwrap_or_else(|| sender.trim());
                        let valid_name = !resolved_sender.is_empty()
                            && !(resolved_sender.len() >= 24
                                && resolved_sender.bytes().all(|b| b.is_ascii_alphanumeric()))
                            && !resolved_sender.bytes().all(|b| b.is_ascii_digit());
                        if valid_name && !body.starts_with(&format!("{resolved_sender}:")) {
                            format!("{resolved_sender}: {body}")
                        } else {
                            body
                        }
                    } else {
                        body
                    };
                    (formatted, ts)
                } else {
                    (r.last_text, r.last_ts)
                }
            } else {
                (r.last_text, r.last_ts)
            };
            let (last_mine, last_sender) = sender_meta
                .get(&r.id)
                .cloned()
                .unwrap_or((false, String::new()));
            let unread_mention = r.unread > 0 && mention_unreads.contains(&r.id);
            let pin_protected = local_pin_ids.contains(&r.id) || (r.hidden && server_pin_active);
            let is_friend = !is_group
                && !is_oa
                && !is_cloud
                && r.conv_type != "stranger"
                && replied_threads.contains(&r.id);
            Some(Thread {
                id: r.id,
                name,
                last,
                avatar: r.avatar,
                group: is_group,
                oa: is_oa,
                cloud: is_cloud,
                is_friend,
                member_avatars: r.member_avatars,
                derived: false,
                unread: r.unread.max(0),
                last_ts,
                presence: String::new(),
                pinned: r.pinned,
                pin_order: None,
                muted,
                hidden: r.hidden,
                archived: false,
                last_mine,
                last_sender,
                label_ids: Vec::new(),
                member: r.member_count,
                last_reaction: None,
                pin_protected,
                unread_mention,
            })
        })
        .collect();
    sort_threads(&mut out);
    out
}

pub(crate) async fn threads_local_instant_async(ctx: &EngineContext) -> Vec<Thread> {
    let ctx_bg = ctx.clone();
    tokio::task::spawn_blocking(move || threads_local_instant(&ctx_bg))
        .await
        .unwrap_or_default()
}

pub(crate) fn thread_name_from_db(ctx: &EngineContext, tid: &str) -> Option<String> {
    let tid = tid.trim();
    if tid.is_empty() {
        return None;
    }
    ctx.alias_for_uid(tid)
        .or_else(|| ctx.db.conversation_name(tid))
}

pub(crate) fn is_thread_muted_in_db(ctx: &EngineContext, tid: &str) -> bool {
    let t = tid.trim();
    if t.is_empty() {
        return false;
    }
    if ctx.db.server_muted_ids().contains(t) {
        return true;
    }
    ctx.db.is_conversation_muted(t)
}

/// Fast discovery of the active account's "My Documents" (`send2me_id`) from local DB or
/// `/api/social/friend/getfriends` (`t_m7e0gb8n8z`) without falling back to `me_uid`.
async fn discover_authoritative_cloud_id(ctx: &EngineContext) -> Result<Option<String>, String> {
    if let Some(id) = ctx.send2me_id() {
        return Ok(Some(id));
    }
    let guard = ctx.session_guard();
    let raw_friends = fetch_friends_raw(ctx, false).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    for f in &raw_friends {
        let id = id_text(f.get("userId").or_else(|| f.get("uid")));
        if id.is_empty() || id == "0" {
            continue;
        }
        let name = f
            .get("displayName")
            .or_else(|| f.get("zaloName"))
            .or_else(|| f.get("username"))
            .and_then(Value::as_str)
            .unwrap_or(&id);
        let avatar = clean_media_url(f.get("avatar").and_then(Value::as_str).unwrap_or(""));
        if is_my_documents_profile(f) {
            let db_fr = ctx.db.clone();
            let ctx_chk = ctx.clone();
            let guard_chk = guard.clone();
            let cid = id.clone();
            let resolved_name = zalo_domain::model::resolve_cloud_display_name(name, &id);
            let av = avatar.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if ctx_chk.check_session_guard(&guard_chk) {
                    let op = zalo_storage::FriendIdentityEntry {
                        uid: cid.clone(),
                        name: resolved_name,
                        avatar: av,
                        mode: zalo_storage::FriendConvMode::Cloud,
                    };
                    db_fr.batch_persist_friend_identities(Some(cid.as_str()), &[op]);
                }
            })
            .await;
            return Ok(Some(id));
        }
    }
    Ok(ctx.send2me_id())
}

/// Fast non-fallback lookup of an authoritative My Documents ID (local DB or `getfriends`).
pub(crate) async fn resolve_cloud_id_fast(ctx: &EngineContext) -> Result<Option<String>, String> {
    discover_authoritative_cloud_id(ctx).await
}

/// Resolve the active account's "My Documents" (`send2me_id`) conversation ID for direct navigation.
///
/// Order:
/// 1. Local authoritative `send2me_id` setting or existing `conv_type = 'cloud'` row.
/// 2. Official My Documents system account (`t_m7e0gb8n8z`) from `/api/social/friend/getfriends`.
/// 3. Own numeric `me_uid` fallback when friends fetch succeeded without a dedicated system entry
///    (or when `me_uid` already exists in local conversations), stored as `conv_type = 'cloud'`
///    without locking `send2me_id` so a later authoritative ID still takes precedence.
pub(crate) async fn resolve_cloud_id_for_open(ctx: &EngineContext) -> Result<String, String> {
    let guard = ctx.session_guard();
    let fast_res = discover_authoritative_cloud_id(ctx).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if let Ok(Some(id)) = fast_res {
        return Ok(id);
    }
    if let Some(id) = ctx.send2me_id() {
        return Ok(id);
    }
    let me_uid = ctx
        .current_uid()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "0" && !looks_like_global_id(s));
    if let Some(uid) = me_uid {
        let has_local_row = ctx.db.conversations().iter().any(|r| r.id == uid);
        if fast_res.is_ok() || has_local_row {
            let db_c = ctx.db.clone();
            let ctx_chk = ctx.clone();
            let guard_chk = guard.clone();
            let uid_persist = uid.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if ctx_chk.check_session_guard(&guard_chk) {
                    db_c.remember_conversation(
                        &uid_persist,
                        zalo_domain::model::DEFAULT_MY_DOCUMENTS_NAME,
                        "",
                        "cloud",
                    );
                }
            })
            .await;
            return Ok(uid);
        }
    }
    match fast_res {
        Err(e) => Err(e),
        Ok(_) => Err("My Documents conversation not found".into()),
    }
}

pub(crate) async fn threads(ctx: &EngineContext) -> Result<Vec<Thread>, String> {
    let guard = ctx.session_guard();
    let (threads_res, pins, hidden_res, archived_res, labels_res) = tokio::join!(
        threads_raw(ctx),
        get_pin_conversations(ctx),
        get_hidden_conversations(ctx),
        get_archived_conversations(ctx),
        get_conversation_labels_raw(ctx),
    );
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let vals = threads_res?;

    let me_uid = ctx.current_uid().unwrap_or_default();
    let pins_ok = pins.is_ok();
    let hidden_ok = hidden_res.is_ok();
    let parsed_pins: Option<Vec<String>> = pins.ok().map(|v| {
        let mut out = Vec::new();
        for list in [
            v.get("conversations")
                .or_else(|| v.pointer("/data/conversations"))
                .or_else(|| v.get("data"))
                .and_then(|x| x.as_array()),
            v.get("otherTabConvs")
                .or_else(|| v.pointer("/data/otherTabConvs"))
                .and_then(|x| x.as_array()),
        ]
        .into_iter()
        .flatten()
        {
            for x in list {
                if let Some(s) = x.as_str().map(str::trim).filter(|s| !s.is_empty())
                    && !out.iter().any(|p| p == s)
                {
                    out.push(s.to_string());
                }
            }
        }
        out
    });
    let parsed_hidden: Option<Vec<String>> = hidden_res
        .as_ref()
        .ok()
        .map(|v| extract_id_list(v, &["threads", "hidden_convers", "conversations", "data"]));
    if let Ok(ref v) = hidden_res
        && let Some(server_pin) = v
            .get("pin")
            .or_else(|| v.pointer("/data/pin"))
            .and_then(Value::as_str)
    {
        sync_server_hidden_pin_md5(ctx, server_pin);
    }
    let parsed_archived: Option<Vec<String>> = archived_res
        .ok()
        .map(|v| extract_id_list(&v, &["ids", "items", "conversations", "threads", "data"]));

    let (pin_ids, hidden_ids, archived_ids) =
        if let Ok(mut g) = ctx.msg_caches.aux_thread_cache.lock() {
            if g.0 != me_uid {
                *g = (me_uid.clone(), Vec::new(), Vec::new(), Vec::new());
            }
            if let Some(v) = parsed_pins {
                g.1 = v;
            }
            if let Some(v) = parsed_hidden {
                g.2 = v;
            }
            if let Some(v) = parsed_archived {
                g.3 = v;
            }
            (g.1.clone(), g.2.clone(), g.3.clone())
        } else {
            (
                parsed_pins.unwrap_or_default(),
                parsed_hidden.unwrap_or_default(),
                parsed_archived.unwrap_or_default(),
            )
        };
    if pins_ok {
        ctx.sync_pinned_flags(&pin_ids);
    }
    if hidden_ok {
        ctx.sync_hidden_flags(&hidden_ids);
    }
    let server_muted = ctx.db.server_muted_ids();
    let mute_ids: Vec<String> = Vec::new();
    let label_state = match labels_res {
        Ok(v) => {
            let st = parse_labels_value(&v);
            ctx.msg_caches.set_labels_for_uid(&me_uid, st.clone());
            st
        }
        Err(_) => ctx
            .msg_caches
            .labels_for_uid(&me_uid)
            .unwrap_or_else(|| LabelState {
                version: 0,
                labels: default_label_palette(),
            }),
    };
    let local_pin_ids: HashSet<String> = thread_pin_ids(ctx).into_iter().collect();
    let server_pin_active = server_hidden_pin_active(ctx);

    let mut out: Vec<Thread> = vals
        .iter()
        .map(|v| {
            let mut t = thread_from_value(v, &pin_ids, &mute_ids);
            if !t.group && !t.oa && !t.cloud {
                if let Some(cached) = ctx.presence_caches.cached_friend_presence(&t.id) {
                    t.presence = cached.unwrap_or_default();
                } else {
                    let last_act = num_of(v, "last_active");
                    if let Some(p) =
                        format_last_online(last_act, ctx.lang().is_en()).filter(|s| s != "online")
                    {
                        t.presence = p;
                    } else {
                        t.presence.clear();
                    }
                }
            }
            let is_hidden_server = hidden_ids
                .iter()
                .any(|h| h == &t.id || normalize_hidden_thread_id(h) == t.id);
            if hidden_ok {
                t.hidden = is_hidden_server;
            } else if is_hidden_server {
                t.hidden = true;
            }
            if local_pin_ids.contains(&t.id) || (t.hidden && server_pin_active) {
                t.pin_protected = true;
            } else if hidden_ok && !t.hidden {
                t.pin_protected = local_pin_ids.contains(&t.id);
            }
            if archived_ids.iter().any(|a| a == &t.id) {
                t.archived = true;
            }
            let prefix = if t.group { "g" } else { "u" };
            let prefixed = format!("{prefix}{}", t.id);
            for lb in &label_state.labels {
                if lb
                    .conversations
                    .iter()
                    .any(|c| c == &t.id || c == &prefixed)
                {
                    t.label_ids.push(lb.id);
                }
            }
            t
        })
        .filter(|t| !t.id.is_empty())
        .collect();

    let mut missing_pin_users: Vec<String> = Vec::new();
    let mut missing_pins: Vec<(String, bool, usize)> = Vec::new();
    for (idx, raw) in pin_ids.iter().enumerate() {
        let (raw_id, is_group) = if let Some(g) = raw.strip_prefix('g') {
            (g.to_string(), true)
        } else if let Some(u) = raw.strip_prefix('u') {
            (u.to_string(), false)
        } else {
            (raw.clone(), false)
        };
        if raw_id.is_empty() || out.iter().any(|t| t.id == raw_id) {
            continue;
        }
        if !is_group {
            missing_pin_users.push(raw_id.clone());
        }
        missing_pins.push((raw_id, is_group, idx));
    }
    if !missing_pins.is_empty() {
        let mut user_meta: HashMap<String, (String, String)> = HashMap::new();
        if !missing_pin_users.is_empty() {
            let profs = user_profiles_bulk(ctx, &missing_pin_users).await;
            for (uid, p) in profs {
                user_meta.insert(
                    uid,
                    (p.name.trim().to_string(), p.avatar.trim().to_string()),
                );
            }
        }
        let missing_pin_groups: Vec<String> = missing_pins
            .iter()
            .filter(|(_, g, _)| *g)
            .map(|(id, _, _)| id.clone())
            .collect();
        let mut group_meta: HashMap<String, (String, String)> = HashMap::new();
        if !missing_pin_groups.is_empty() {
            for g in group_infos_bulk(ctx, &missing_pin_groups).await {
                group_meta.insert(g.id, (g.name, g.avatar));
            }
        }
        for (raw_id, is_group, idx) in missing_pins {
            let (name, avatar) = if is_group {
                group_meta.remove(&raw_id).unwrap_or_default()
            } else {
                user_meta.remove(&raw_id).unwrap_or_default()
            };
            let display_name = if !name.is_empty() {
                name
            } else if is_group {
                format!("Nhóm {raw_id}")
            } else if raw_id.chars().count() > 4 {
                let tail: String = raw_id
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                format!("Người dùng …{tail}")
            } else {
                raw_id.clone()
            };
            if !ctx.check_session_guard(&guard) {
                return Err("session changed".into());
            }
            let archived = archived_ids.iter().any(|a| a == &raw_id);
            let muted = server_muted.contains(&raw_id);
            let hidden = hidden_ids.iter().any(|h| h == &raw_id);
            let pin_protected = local_pin_ids.contains(&raw_id) || (hidden && server_pin_active);
            out.push(Thread {
                id: raw_id,
                name: display_name,
                avatar,
                group: is_group,
                pinned: true,
                pin_order: Some(idx),
                muted,
                hidden,
                archived,
                pin_protected,
                derived: true,
                ..Default::default()
            });
        }
    }

    sort_threads(&mut out);
    Ok(out)
}
