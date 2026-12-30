//! Friends list, incoming/sent friend requests, user phone lookup, blocking, and mutual groups.

use std::collections::HashSet;

use serde_json::{Value, json};
use zalo_domain::model::social::{FriendItem, FriendRequest, UserProfileDetail};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};
use zalo_storage::{FriendConvMode, FriendIdentityEntry};

use super::now_millis;
use super::profile::normalize_user_profile_json;
use super::resolve::{
    clean_media_url, clean_sdob, fetch_friends_raw, id_text, is_my_documents_profile,
};
use crate::context::EngineContext;
use crate::messaging::helpers::friend_is_oa;
use crate::wire_mappers::social::{friend_item_from, friend_request_from, user_profile_from};

pub(crate) async fn friends_list(ctx: &EngineContext) -> Result<Vec<FriendItem>, String> {
    friends_list_refresh(ctx, false).await
}

pub(crate) async fn friends_list_refresh(
    ctx: &EngineContext,
    force: bool,
) -> Result<Vec<FriendItem>, String> {
    let guard = ctx.session_guard();
    let raw_friends = fetch_friends_raw(ctx, force).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let aliases = crate::messaging::moderation::ensure_aliases_loaded(ctx, force).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let mut out = Vec::new();
    let mut seen = HashSet::<String>::new();
    let mut send2me_id_found: Option<String> = None;
    let mut user_ops: Vec<FriendIdentityEntry> = Vec::with_capacity(raw_friends.len());
    let now_ms = now_millis();
    for f in &raw_friends {
        let uid = id_text(f.get("userId").or_else(|| f.get("uid")));
        if uid.is_empty() || !seen.insert(uid.clone()) {
            continue;
        }
        let ftype = f.get("type").and_then(Value::as_i64).unwrap_or(0);
        let base_name = f
            .get("displayName")
            .or_else(|| f.get("zaloName"))
            .or_else(|| f.get("username"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&uid)
            .to_string();
        let name = aliases
            .get(&uid)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| base_name.clone());
        let avatar = clean_media_url(f.get("avatar").and_then(Value::as_str).unwrap_or(""));
        if is_my_documents_profile(f) {
            if send2me_id_found.is_none() {
                send2me_id_found = Some(uid.clone());
            }
            user_ops.push(FriendIdentityEntry {
                uid: uid.clone(),
                name: zalo_domain::model::resolve_cloud_display_name(&base_name, &uid),
                avatar,
                mode: FriendConvMode::Cloud,
            });
            continue;
        }
        if friend_is_oa(f, &base_name, ftype) {
            continue;
        }
        let status = f.get("status").and_then(Value::as_str).unwrap_or("");
        let last_act = f.get("lastActionTime").and_then(Value::as_i64).unwrap_or(0);
        let last_act_ms = if last_act > 0 && last_act < 10_000_000_000 {
            last_act * 1000
        } else {
            last_act
        };
        let recent_online = last_act_ms > 0 && now_ms.saturating_sub(last_act_ms) < 180_000;
        let online = recent_online
            || f.get("isActiveWeb").and_then(Value::as_i64).unwrap_or(0) > 0
            || matches!(status, "online" | "1");
        let sdob = clean_sdob(
            f.get("sdob").and_then(Value::as_str).unwrap_or(""),
            f.get("dob").and_then(Value::as_i64),
        );
        user_ops.push(FriendIdentityEntry {
            uid: uid.clone(),
            name: base_name,
            avatar: String::new(),
            mode: FriendConvMode::None,
        });
        let row = json!({
            "uid": uid,
            "name": name,
            "zalo_name": f.get("zaloName").and_then(Value::as_str).unwrap_or(""),
            "avatar": avatar,
            "status": status,
            "online": online,
            "gender": f.get("gender").and_then(Value::as_i64).unwrap_or(0),
            "sdob": sdob,
        });
        out.push(friend_item_from(&row));
    }
    if send2me_id_found.is_some() || !user_ops.is_empty() {
        let db_fr = ctx.db.clone();
        let ctx_chk = ctx.clone();
        let guard_chk = guard.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if ctx_chk.check_session_guard(&guard_chk) {
                db_fr.batch_persist_friend_identities(send2me_id_found.as_deref(), &user_ops);
            }
        })
        .await;
    }
    Ok(out)
}

pub(crate) async fn friend_requests_incoming(
    ctx: &EngineContext,
) -> Result<Vec<FriendRequest>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/recommendsv2/list",
        &json!({"imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(normalize_incoming_requests(&raw)
        .iter()
        .map(|v| friend_request_from(v, Some(true)))
        .collect())
}

pub(crate) async fn friend_requests_sent(
    ctx: &EngineContext,
) -> Result<Vec<FriendRequest>, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    match zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/requested/list",
        &json!({"imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    {
        Ok(raw) => Ok(normalize_sent_requests(&raw)
            .iter()
            .map(|v| friend_request_from(v, Some(false)))
            .collect()),
        Err(e) => {
            let s = e.to_string();
            if s.contains("112") {
                Ok(Vec::new())
            } else {
                Err(s)
            }
        }
    }
}

pub(crate) async fn find_user_by_phone(
    ctx: &EngineContext,
    phone: &str,
) -> Result<UserProfileDetail, String> {
    let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 {
        return Err("invalid phone number".into());
    }
    let normalized = if let Some(rest) = digits.strip_prefix('0') {
        format!("84{rest}")
    } else {
        digits
    };
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/profile/get",
        &json!({
            "phone": normalized,
            "avatar_size": 240,
            "language": "vi",
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let data = raw.get("data").unwrap_or(&raw);
    let uid = id_text(data.get("uid").or_else(|| data.get("userId")));
    if uid.is_empty() {
        return Err("no Zalo account found for this phone number".into());
    }
    let (norm, _) = normalize_user_profile_json(data, &uid);
    Ok(user_profile_from(&norm))
}

pub(crate) async fn send_friend_request(
    ctx: &EngineContext,
    to_uid: &str,
    msg: &str,
) -> Result<(), String> {
    let to_uid = to_uid.trim();
    if to_uid.is_empty() {
        return Err("missing recipient uid".into());
    }
    if ctx.current_uid().as_deref().map(str::trim) == Some(to_uid) {
        return Err("cannot send friend request to yourself".into());
    }
    let parts = ctx.session_parts()?;
    if to_uid == parts.uid.trim() {
        return Err("cannot send friend request to yourself".into());
    }
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    let text = if msg.trim().is_empty() {
        "Xin chào, mình muốn kết bạn với bạn!"
    } else {
        msg.trim()
    };
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/sendreq",
        &json!({
            "toid": to_uid,
            "msg": text,
            "reqsrc": 30,
            "imei": parts.imei,
            "language": "vi",
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn accept_friend_request(ctx: &EngineContext, fid: &str) -> Result<(), String> {
    let fid = fid.trim();
    if fid.is_empty() {
        return Err("missing fid".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/accept",
        &json!({"fid": fid, "language": "vi"}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    ctx.invalidate_friends_cache();
    Ok(())
}

pub(crate) async fn reject_friend_request(ctx: &EngineContext, fid: &str) -> Result<(), String> {
    let fid = fid.trim();
    if fid.is_empty() {
        return Err("missing fid".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/reject",
        &json!({"fid": fid}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn undo_friend_request(ctx: &EngineContext, fid: &str) -> Result<(), String> {
    let fid = fid.trim();
    if fid.is_empty() {
        return Err("missing fid".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/undo",
        &json!({"fid": fid}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn remove_friend(ctx: &EngineContext, fid: &str) -> Result<(), String> {
    let fid = fid.trim();
    if fid.is_empty() {
        return Err("missing fid".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/remove",
        &json!({"fid": fid, "imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    ctx.invalidate_friends_cache();
    Ok(())
}

pub(crate) async fn set_block_friend(
    ctx: &EngineContext,
    fid: &str,
    block: bool,
) -> Result<(), String> {
    let fid = fid.trim();
    if fid.is_empty() {
        return Err("missing fid".into());
    }
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    let path = if block {
        "/api/friend/block"
    } else {
        "/api/friend/unblock"
    };
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &json!({"fid": fid, "imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if ctx.check_session_guard(&guard) {
        ctx.db.set_blocked_user_flag(fid, block);
    }
    ctx.invalidate_friends_cache();
    Ok(())
}

pub(crate) fn parse_blocked_friends_response(raw: &Value) -> Vec<FriendItem> {
    let root = raw.get("data").unwrap_or(raw);
    let arr = root
        .as_array()
        .or_else(|| root.get("blockedUsers").and_then(Value::as_array))
        .or_else(|| root.get("list").and_then(Value::as_array))
        .or_else(|| root.get("items").and_then(Value::as_array))
        .or_else(|| root.get("uids").and_then(Value::as_array))
        .or_else(|| root.get("fids").and_then(Value::as_array));
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let Some(items) = arr else {
        return out;
    };
    for it in items {
        let (uid, name, zalo_name, avatar) = match it {
            Value::String(s) => (
                s.trim().to_string(),
                String::new(),
                String::new(),
                String::new(),
            ),
            Value::Number(n) => (n.to_string(), String::new(), String::new(), String::new()),
            Value::Object(map) => {
                let u = id_text(
                    map.get("userId")
                        .or_else(|| map.get("uid"))
                        .or_else(|| map.get("fid"))
                        .or_else(|| map.get("id")),
                );
                let zn = map
                    .get("zaloName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let dn = map
                    .get("displayName")
                    .or_else(|| map.get("name"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let av = clean_media_url(map.get("avatar").and_then(Value::as_str).unwrap_or(""));
                let name = if !dn.is_empty() { dn } else { zn.clone() };
                (u, name, zn, av)
            }
            _ => continue,
        };
        if uid.is_empty() || uid == "0" || !seen.insert(uid.clone()) {
            continue;
        }
        out.push(FriendItem {
            uid,
            name,
            zalo_name,
            avatar,
            ..Default::default()
        });
    }
    out
}

pub(crate) async fn blocked_list(ctx: &EngineContext) -> Result<Vec<FriendItem>, String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());

    let remote_raw = match zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/blocked",
        &json!({ "imei": parts.imei }),
        Some(&parts.cookies),
    )
    .await
    {
        Ok(v) => Some(v),
        Err(_) => zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/friend/blocked/list",
            &json!({ "imei": parts.imei }),
            Some(&parts.cookies),
        )
        .await
        .ok(),
    };
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }

    let mut out: Vec<FriendItem> = remote_raw
        .as_ref()
        .map(parse_blocked_friends_response)
        .unwrap_or_default();
    let mut seen: HashSet<String> = out.iter().map(|f| f.uid.clone()).collect();
    for item in &out {
        ctx.db.set_blocked_user_flag(&item.uid, true);
    }

    for uid in ctx.db.get_blocked_user_ids() {
        if !uid.trim().is_empty() && uid != "0" && seen.insert(uid.clone()) {
            out.push(FriendItem {
                uid,
                ..Default::default()
            });
        }
    }
    if out.is_empty() {
        return Ok(out);
    }

    let missing_uids: Vec<String> = out
        .iter()
        .filter(|f| f.name.trim().is_empty() || f.avatar.trim().is_empty())
        .map(|f| f.uid.clone())
        .collect();
    if !missing_uids.is_empty() {
        let resolved = super::profile::resolve_user_profiles_batch(ctx, missing_uids).await;
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        let cached_names = ctx.db.user_names();
        for item in &mut out {
            if let Some(mini) = resolved.get(&item.uid) {
                if item.name.trim().is_empty() && !mini.name.trim().is_empty() {
                    item.name = mini.name.clone();
                }
                if item.avatar.trim().is_empty() && !mini.avatar.trim().is_empty() {
                    item.avatar = mini.avatar.clone();
                }
            }
            if item.name.trim().is_empty()
                && let Some(nm) = cached_names.get(&item.uid)
                && !nm.trim().is_empty()
            {
                item.name = nm.clone();
            }
            if item.name.trim().is_empty() {
                item.name = item.uid.clone();
            }
        }
    }

    out.sort_by_key(|a| a.name.to_lowercase());
    Ok(out)
}

pub(crate) async fn set_block_feed(
    ctx: &EngineContext,
    fid: &str,
    block: bool,
) -> Result<(), String> {
    let fid = fid.trim();
    if fid.is_empty() {
        return Err("missing fid".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/feed/block",
        &json!({
            "fid": fid,
            "isBlockFeed": if block { 1 } else { 0 },
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn related_groups(ctx: &EngineContext, fid: &str) -> Result<Vec<String>, String> {
    let fid = fid.trim();
    if fid.is_empty() {
        return Ok(Vec::new());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["friend"])
        .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    let friend_ids_str = serde_json::to_string(&[fid]).unwrap_or_else(|_| "[]".into());
    let resp = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/friend/group/related",
        &json!({"friend_ids": friend_ids_str, "imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(parse_related_group_ids(&resp, fid))
}

pub(crate) fn parse_related_group_ids(resp: &Value, fid: &str) -> Vec<String> {
    let root = resp.get("data").unwrap_or(resp);
    let arr = root
        .get("groupRelateds")
        .and_then(|g| g.get(fid))
        .or_else(|| root.get(fid))
        .or_else(|| root.get("gids"))
        .or_else(|| root.get("groups"))
        .and_then(Value::as_array);
    let mut out = Vec::new();
    if let Some(items) = arr {
        for it in items {
            let id = match it {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                Value::Object(m) => id_text(
                    m.get("groupId")
                        .or_else(|| m.get("gid"))
                        .or_else(|| m.get("id")),
                ),
                _ => String::new(),
            };
            if !id.is_empty() && !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

pub(crate) fn normalize_incoming_requests(raw: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(items) = raw
        .pointer("/data/recommItems")
        .or_else(|| raw.get("recommItems"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for it in items {
        let d = it.get("dataInfo").unwrap_or(it);
        let rtype = d
            .get("recommType")
            .or_else(|| it.get("recommType"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let uid = id_text(d.get("userId").or_else(|| d.get("uid")));
        if uid.is_empty() {
            continue;
        }
        let name = d
            .get("displayName")
            .or_else(|| d.get("zaloName"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&uid)
            .to_string();
        let avatar = clean_media_url(d.get("avatar").and_then(Value::as_str).unwrap_or(""));
        let msg = d
            .get("recommInfo")
            .and_then(|r| r.get("message"))
            .or_else(|| d.get("message"))
            .or_else(|| d.get("desc"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let ts = normalize_epoch_ms(
            d.get("recommTime")
                .or_else(|| d.get("time"))
                .and_then(Value::as_i64)
                .unwrap_or(0),
        );
        let incoming = rtype == 2;
        out.push(json!({
            "uid": uid,
            "name": name,
            "avatar": avatar,
            "msg": msg,
            "ts": ts,
            "incoming": incoming,
        }));
    }
    out
}

pub(crate) fn normalize_sent_requests(raw: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let Some(data) = raw.get("data") else {
        return out;
    };
    if let Some(map) = data.as_object() {
        for (k, v) in map {
            let Some(obj) = v.as_object() else { continue };
            let uid = id_text(obj.get("userId").or_else(|| obj.get("uid")));
            let uid = if uid.is_empty() { k.clone() } else { uid };
            if uid.is_empty() {
                continue;
            }
            let name = obj
                .get("displayName")
                .or_else(|| obj.get("zaloName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&uid)
                .to_string();
            let avatar = obj.get("avatar").and_then(Value::as_str).unwrap_or("");
            let msg = obj
                .get("fReqInfo")
                .and_then(|r| r.get("message"))
                .or_else(|| obj.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let ts = normalize_epoch_ms(
                obj.get("fReqInfo")
                    .and_then(|r| r.get("time"))
                    .or_else(|| obj.get("time"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
            );
            out.push(json!({
                "uid": uid,
                "name": name,
                "avatar": avatar,
                "msg": msg,
                "ts": ts,
            }));
        }
    } else if let Some(arr) = data.as_array() {
        for v in arr {
            let uid = id_text(v.get("userId").or_else(|| v.get("uid")));
            if uid.is_empty() {
                continue;
            }
            let name = v
                .get("displayName")
                .or_else(|| v.get("zaloName"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&uid)
                .to_string();
            let avatar = v.get("avatar").and_then(Value::as_str).unwrap_or("");
            let msg = v.get("message").and_then(Value::as_str).unwrap_or("");
            let ts = normalize_epoch_ms(v.get("time").and_then(Value::as_i64).unwrap_or(0));
            out.push(json!({
                "uid": uid,
                "name": name,
                "avatar": avatar,
                "msg": msg,
                "ts": ts,
            }));
        }
    }
    out
}

/// Normalize Unix timestamps returned in seconds (10 digits) to milliseconds (13 digits).
pub(crate) fn normalize_epoch_ms(ts: i64) -> i64 {
    if ts > 0 && ts < 100_000_000_000 {
        ts.saturating_mul(1000)
    } else {
        ts
    }
}
