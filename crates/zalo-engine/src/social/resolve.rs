//! Friend list singleflight fetch, `globalId` decryption, bulk profile resolution, and unknown sender backfill.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zalo_domain::model::{GroupInfo, UserProfileDetail};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};
use zalo_storage::{FriendConvMode, FriendIdentityEntry};

use super::groups::normalize_group_info_map;
use super::profile::normalize_user_profile_json;
use crate::context::EngineContext;
use crate::messaging::helpers::normalize_group_id;
use crate::wire_mappers::group::{group_info_from_json, looks_unresolved_uid_name};
use crate::wire_mappers::social::user_profile_from;

/// Detect 32-character uppercase alphanumeric `globalId` from `transfer-sync-v2`.
pub(crate) fn looks_like_global_id(id: &str) -> bool {
    id.len() == 32
        && id
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

pub(crate) fn id_text(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub(crate) fn clean_media_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.ends_with("/default") {
        String::new()
    } else {
        crate::wire_mappers::sanitize_wire_http_url(trimmed)
    }
}

pub(crate) fn clean_sdob(raw: &str, dob: Option<i64>) -> String {
    let trimmed = raw.trim();
    if dob == Some(0) || trimmed.is_empty() || trimmed == "01/01/1970" || trimmed == "1970-01-01" {
        String::new()
    } else {
        trimmed.to_string()
    }
}

/// Identify Zalo's official "My Documents" system account using its immutable
/// system username (`t_m7e0gb8n8z`), never user-editable display/Zalo names or avatar substrings.
pub(crate) fn is_my_documents_profile(v: &Value) -> bool {
    let uname = v
        .get("username")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    uname == "t_m7e0gb8n8z"
}

/// Singleflight + 10-minute TTL cache + 429 rate-limit cooldown for `/api/social/friend/getfriends`.
pub(crate) async fn fetch_friends_raw(
    ctx: &EngineContext,
    force: bool,
) -> Result<Vec<Value>, String> {
    const TTL: Duration = Duration::from_secs(600);
    const MIN_FORCE_INTERVAL: Duration = Duration::from_secs(20);
    const RATE_LIMIT_COOLDOWN: Duration = Duration::from_secs(90);

    let check_cache_or_cooldown = |allow_force_bypass: bool| -> Option<Result<Vec<Value>, String>> {
        let rate_limited = ctx
            .friends_rate_limit_until
            .lock()
            .ok()
            .and_then(|g| *g)
            .is_some_and(|until| Instant::now() < until);
        if let Ok(g) = ctx.friends_raw_cache.lock()
            && let Some((at, list)) = g.as_ref()
        {
            let elapsed = at.elapsed();
            if rate_limited
                || (!allow_force_bypass && elapsed < TTL)
                || (allow_force_bypass && elapsed < MIN_FORCE_INTERVAL)
            {
                return Some(Ok(list.clone()));
            }
        }
        if rate_limited {
            return Some(Err(
                "pc api /api/social/friend/getfriends: HTTP 429 Too Many Requests".into(),
            ));
        }
        None
    };

    if let Some(res) = check_cache_or_cooldown(force) {
        return res;
    }
    let _guard = ctx.friends_fetch_lock.lock().await;
    if let Some(res) = check_cache_or_cooldown(force) {
        return res;
    }

    let parts = ctx.session_parts()?;
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());

    let mut all = Vec::new();
    let mut seen = HashSet::<String>::new();
    for page in 1..=5u32 {
        let payload = json!({
            "incInvalid": 1,
            "page": page,
            "count": 20000,
            "avatar_size": 240,
            "actiontime": 0,
            "imei": parts.imei,
        });
        let v = match zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/social/friend/getfriends",
            &payload,
            Some(&parts.cookies),
        )
        .await
        {
            Ok(v) => v,
            Err(e) if page == 1 => {
                let err_str = e.to_string();
                if err_str.contains("429")
                    && let Ok(mut rl) = ctx.friends_rate_limit_until.lock()
                {
                    *rl = Some(Instant::now() + RATE_LIMIT_COOLDOWN);
                }
                if ctx.check_session_guard(&guard)
                    && let Ok(g) = ctx.friends_raw_cache.lock()
                    && let Some((_, stale)) = g.as_ref()
                {
                    return Ok(stale.clone());
                }
                return Err(err_str);
            }
            Err(_) => break,
        };
        let Some(arr) = v.get("data").and_then(Value::as_array) else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        for item in arr {
            let uid = id_text(item.get("userId").or_else(|| item.get("uid")));
            if !uid.is_empty() && seen.insert(uid) {
                all.push(item.clone());
            }
        }
        if arr.len() < 20000 {
            break;
        }
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if let Ok(mut g) = ctx.friends_raw_cache.lock() {
        *g = Some((Instant::now(), all.clone()));
    }
    Ok(all)
}

pub(crate) async fn decrypt_global_ids(
    ctx: &EngineContext,
    gids: &[String],
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut clean: Vec<String> = Vec::new();
    for s in gids {
        let trimmed = s.trim();
        if looks_like_global_id(trimmed) && !clean.iter().any(|x| x == trimmed) {
            clean.push(trimmed.to_string());
        }
    }
    if clean.is_empty() {
        return out;
    }
    let Ok(parts) = ctx.session_parts() else {
        return out;
    };
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());

    for chunk in clean.chunks(50) {
        let Ok(encoded) = serde_json::to_string(chunk) else {
            continue;
        };
        let Ok(raw) = zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/gid/decrypt",
            &json!({"globalUids": encoded}),
            Some(&parts.cookies),
        )
        .await
        else {
            continue;
        };
        let map = raw
            .pointer("/data/data")
            .or_else(|| raw.get("data"))
            .and_then(Value::as_object);
        if let Some(map) = map {
            let requested: HashSet<&str> = chunk.iter().map(String::as_str).collect();
            for (gid, v) in map {
                let uid = id_text(Some(v));
                let uid_trimmed = uid.trim();
                if requested.contains(gid.as_str())
                    && looks_like_global_id(gid)
                    && !uid_trimmed.is_empty()
                    && uid_trimmed != "0"
                    && !looks_like_global_id(uid_trimmed)
                {
                    out.insert(gid.clone(), uid_trimmed.to_string());
                }
            }
        }
    }
    out
}

pub(crate) async fn group_infos_bulk(ctx: &EngineContext, ids: &[String]) -> Vec<GroupInfo> {
    let guard = ctx.session_guard();
    let ids: Vec<String> = ids
        .iter()
        .map(|s| normalize_group_id(s))
        .filter(|s| !s.is_empty())
        .collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let Ok(parts) = ctx.session_parts() else {
        return Vec::new();
    };
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let mut out = Vec::new();
    for chunk in ids.chunks(50) {
        let mut grid = serde_json::Map::new();
        for id in chunk {
            grid.insert(id.clone(), json!(0));
        }
        let payload = json!({
            "gridVerMap": Value::Object(grid).to_string(),
            "imei": parts.imei,
        });
        let Ok(raw) = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/group/getmg-v2",
            &payload,
            Some(&parts.cookies),
        )
        .await
        else {
            continue;
        };
        if !ctx.check_session_guard(&guard) {
            return out;
        }
        let map = normalize_group_info_map(&raw);
        for id in chunk {
            let Some(info_json) = map.get(id.as_str()) else {
                continue;
            };
            if info_json.is_null() {
                continue;
            }
            let name = info_json.get("name").and_then(Value::as_str).unwrap_or("");
            let avatar = info_json
                .get("avatar")
                .and_then(Value::as_str)
                .unwrap_or("");
            let total = info_json.get("total").and_then(Value::as_i64).unwrap_or(0);
            if let Some(ggid) = info_json
                .get("global")
                .and_then(Value::as_str)
                .filter(|s| looks_like_global_id(s) && *s != id)
            {
                ctx.db
                    .migrate_global_ids(&[(ggid.to_string(), id.clone(), name.to_string())], "");
            }
            let mem_avs: Vec<String> = info_json
                .get("member_avatars")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if name.is_empty() && avatar.is_empty() && total <= 0 && mem_avs.is_empty() {
                continue;
            }
            ctx.db.remember_group(id, name, avatar, total);
            if !mem_avs.is_empty() {
                ctx.db.set_group_avatars(id, &mem_avs);
            }
            let gi = group_info_from_json(
                info_json,
                |k| ctx.presence_caches.lookup_user_mini(k),
                |uid, global, mname, mav| {
                    ctx.presence_caches.seed_user_mini(uid, global, mname, mav);
                },
            );
            out.push(gi);
        }
    }
    out
}

pub(crate) async fn user_profiles_bulk(
    ctx: &EngineContext,
    uids: &[String],
) -> HashMap<String, UserProfileDetail> {
    let mut out = HashMap::new();
    let mut clean: Vec<String> = Vec::new();
    let mut gids: Vec<String> = Vec::new();
    for s in uids {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed == "0" {
            continue;
        }
        if looks_like_global_id(trimmed) {
            if !gids.iter().any(|x| x == trimmed) {
                gids.push(trimmed.to_string());
            }
        } else if !clean.iter().any(|x| x == trimmed) {
            clean.push(trimmed.to_string());
        }
    }
    let gid_to_uid = if gids.is_empty() {
        HashMap::new()
    } else {
        let dec = decrypt_global_ids(ctx, &gids).await;
        for uid in dec.values() {
            if !clean.iter().any(|x| x == uid) {
                clean.push(uid.clone());
            }
        }
        dec
    };
    if clean.is_empty() {
        return out;
    }
    let Ok(parts) = ctx.session_parts() else {
        return out;
    };
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());

    let mut send2me_id_found: Option<String> = None;
    let mut db_ops: Vec<FriendIdentityEntry> = Vec::new();
    for chunk in clean.chunks(50) {
        let pver: Vec<String> = chunk.iter().map(|id| format!("{id}_0")).collect();
        let payload = json!({
            "phonebook_version": 0,
            "friend_pversion_map": pver,
            "avatar_size": 240,
            "language": "vi",
            "show_online_status": 1,
            "imei": parts.imei,
        });
        let Ok(raw) = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/social/friend/getprofiles/v2",
            &payload,
            Some(&parts.cookies),
        )
        .await
        else {
            continue;
        };
        if !ctx.check_session_guard(&guard) {
            return out;
        }
        let containers = [
            raw.pointer("/data/changed_profiles"),
            raw.pointer("/data/unchanged_profiles"),
            raw.get("data"),
        ];
        for cont in containers.into_iter().flatten() {
            if let Some(map) = cont.as_object() {
                for (k, v) in map {
                    let Some(obj) = v.as_object() else { continue };
                    let raw_uid = id_text(obj.get("userId").or_else(|| obj.get("uid")));
                    let key_uid = k.split('_').next().unwrap_or(k).to_string();
                    let uid = if raw_uid.is_empty() { key_uid } else { raw_uid };
                    if uid.is_empty() {
                        continue;
                    }
                    let (norm_val, is_cloud) = normalize_user_profile_json(v, &uid);
                    let prof = user_profile_from(&norm_val);
                    if is_cloud {
                        send2me_id_found = Some(uid.clone());
                        if !ctx.is_group(&uid) {
                            db_ops.push(FriendIdentityEntry {
                                uid: uid.clone(),
                                name: zalo_domain::model::resolve_cloud_display_name(
                                    &prof.name, &uid,
                                ),
                                avatar: prof.avatar.clone(),
                                mode: FriendConvMode::Cloud,
                            });
                        }
                    } else if !prof.name.is_empty() && prof.name != uid {
                        let mode = if ctx.is_group(&uid) {
                            FriendConvMode::None
                        } else if prof.oa {
                            FriendConvMode::Oa
                        } else {
                            FriendConvMode::ExistingUser
                        };
                        db_ops.push(FriendIdentityEntry {
                            uid: uid.clone(),
                            name: prof.name.clone(),
                            avatar: prof.avatar.clone(),
                            mode,
                        });
                    }
                    out.insert(uid, prof);
                }
            }
        }
    }
    if (send2me_id_found.is_some() || !db_ops.is_empty()) && ctx.check_session_guard(&guard) {
        ctx.db
            .batch_persist_friend_identities(send2me_id_found.as_deref(), &db_ops);
    }
    for (gid, uid) in gid_to_uid {
        if let Some(prof) = out.get(&uid).cloned() {
            out.insert(gid, prof);
        }
    }
    out
}

pub(crate) async fn group_member_profiles_bulk(
    ctx: &EngineContext,
    uids: &[String],
) -> HashMap<String, UserProfileDetail> {
    let mut out = HashMap::new();
    let mut clean: Vec<String> = Vec::new();
    let mut gids: Vec<String> = Vec::new();
    for s in uids {
        let trimmed = s.trim();
        if trimmed.is_empty() || trimmed == "0" {
            continue;
        }
        if looks_like_global_id(trimmed) {
            if !gids.iter().any(|x| x == trimmed) {
                gids.push(trimmed.to_string());
            }
        } else if !clean.iter().any(|x| x == trimmed) {
            clean.push(trimmed.to_string());
        }
    }
    let gid_to_uid = if gids.is_empty() {
        HashMap::new()
    } else {
        let dec = decrypt_global_ids(ctx, &gids).await;
        for uid in dec.values() {
            if !uid.is_empty() && uid != "0" && !clean.iter().any(|x| x == uid) {
                clean.push(uid.clone());
            }
        }
        dec
    };
    if clean.is_empty() {
        return out;
    }
    let Ok(parts) = ctx.session_parts() else {
        return out;
    };
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());

    let mut user_ops: Vec<FriendIdentityEntry> = Vec::new();
    let mut ingest_profiles = |raw: &Value, out: &mut HashMap<String, UserProfileDetail>| {
        let containers = [
            raw.pointer("/data/profiles"),
            raw.pointer("/data/changed_profiles"),
            raw.pointer("/data/unchanged_profiles"),
            raw.pointer("/data/data"),
            raw.get("data"),
        ];
        for cont in containers.into_iter().flatten() {
            if let Some(map) = cont.as_object() {
                for (k, v) in map {
                    let Some(obj) = v.as_object() else { continue };
                    let raw_uid = id_text(
                        obj.get("userId")
                            .or_else(|| obj.get("uid"))
                            .or_else(|| obj.get("id")),
                    );
                    let key_uid = k.split('_').next().unwrap_or(k).to_string();
                    let uid = if raw_uid.is_empty() { key_uid } else { raw_uid };
                    if uid.is_empty() {
                        continue;
                    }
                    let (norm_val, _) = normalize_user_profile_json(v, &uid);
                    let prof = user_profile_from(&norm_val);
                    let valid_name = !looks_unresolved_uid_name(&prof.name, &uid);
                    if valid_name || !prof.avatar.is_empty() {
                        user_ops.push(FriendIdentityEntry {
                            uid: uid.clone(),
                            name: if valid_name {
                                prof.name.clone()
                            } else {
                                String::new()
                            },
                            avatar: prof.avatar.clone(),
                            mode: FriendConvMode::None,
                        });
                        let entry = out.entry(uid.clone()).or_insert_with(|| prof.clone());
                        if valid_name && looks_unresolved_uid_name(&entry.name, &uid) {
                            entry.name = prof.name.clone();
                        }
                        if entry.avatar.is_empty() && !prof.avatar.is_empty() {
                            entry.avatar = prof.avatar.clone();
                        }
                    }
                }
            } else if let Some(arr) = cont.as_array() {
                for v in arr {
                    let Some(obj) = v.as_object() else { continue };
                    let uid = id_text(
                        obj.get("userId")
                            .or_else(|| obj.get("uid"))
                            .or_else(|| obj.get("id")),
                    );
                    if uid.is_empty() {
                        continue;
                    }
                    let (norm_val, _) = normalize_user_profile_json(v, &uid);
                    let prof = user_profile_from(&norm_val);
                    let valid_name = !looks_unresolved_uid_name(&prof.name, &uid);
                    if valid_name || !prof.avatar.is_empty() {
                        user_ops.push(FriendIdentityEntry {
                            uid: uid.clone(),
                            name: if valid_name {
                                prof.name.clone()
                            } else {
                                String::new()
                            },
                            avatar: prof.avatar.clone(),
                            mode: FriendConvMode::None,
                        });
                        let entry = out.entry(uid.clone()).or_insert_with(|| prof.clone());
                        if valid_name && looks_unresolved_uid_name(&entry.name, &uid) {
                            entry.name = prof.name.clone();
                        }
                        if entry.avatar.is_empty() && !prof.avatar.is_empty() {
                            entry.avatar = prof.avatar.clone();
                        }
                    }
                }
            }
        }
    };

    for chunk in clean.chunks(50) {
        let pver: Vec<String> = chunk.iter().map(|id| format!("{id}_0")).collect();
        let payload = json!({ "friend_pversion_map": pver });
        if let Ok(raw) = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/social/group/members",
            &payload,
            Some(&parts.cookies),
        )
        .await
        {
            if !ctx.check_session_guard(&guard) {
                return out;
            }
            ingest_profiles(&raw, &mut out);
        }
    }

    let still_missing: Vec<String> = clean
        .into_iter()
        .filter(|uid| {
            out.get(uid)
                .map(|p| looks_unresolved_uid_name(&p.name, uid) || p.avatar.is_empty())
                .unwrap_or(true)
        })
        .collect();
    for chunk in still_missing.chunks(50) {
        let payload = json!({
            "friend_ids": chunk,
            "avatar_size": 240,
            "incInvalid": 1,
            "srcReq": -1,
        });
        if let Ok(raw) = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/social/friend/getminiprofiles",
            &payload,
            Some(&parts.cookies),
        )
        .await
        {
            if !ctx.check_session_guard(&guard) {
                return out;
            }
            ingest_profiles(&raw, &mut out);
        }
    }

    if !user_ops.is_empty() && ctx.check_session_guard(&guard) {
        ctx.db.batch_persist_friend_identities(None, &user_ops);
    }
    for (gid, uid) in gid_to_uid {
        if let Some(prof) = out.get(&uid).cloned() {
            out.insert(gid, prof);
        }
    }
    out
}

pub(crate) async fn resolve_unknown_senders(
    ctx: &EngineContext,
    thread_id: Option<&str>,
    limit: usize,
) -> usize {
    let guard = ctx.session_guard();
    if !ctx.check_session_guard(&guard) {
        return 0;
    }
    let mut total = ctx.db.backfill_cached_sender_names();
    let unresolved = ctx.db.unresolved_sender_ids(thread_id, limit);
    if unresolved.is_empty() {
        return total;
    }
    let mut gids = Vec::new();
    let mut direct_uids = Vec::new();
    for s in &unresolved {
        if looks_like_global_id(s) {
            gids.push(s.clone());
        } else if s.len() >= 6 && s.bytes().all(|b| b.is_ascii_digit()) {
            direct_uids.push(s.clone());
        }
    }
    let gid_to_uid = if gids.is_empty() {
        HashMap::new()
    } else {
        decrypt_global_ids(ctx, &gids).await
    };
    if !ctx.check_session_guard(&guard) {
        return total;
    }
    let mut uids_to_fetch: Vec<String> = direct_uids;
    for uid in gid_to_uid.values() {
        if !uid.is_empty() && !uids_to_fetch.iter().any(|x| x == uid) {
            uids_to_fetch.push(uid.clone());
        }
    }
    if uids_to_fetch.is_empty() {
        return total;
    }
    let mut profs = user_profiles_bulk(ctx, &uids_to_fetch).await;
    if !ctx.check_session_guard(&guard) {
        return total;
    }
    let extract_name = |p: &UserProfileDetail, uid: &str| -> String {
        let nm = p.name.trim();
        if !nm.is_empty() && nm != uid {
            return nm.to_string();
        }
        let zn = p.zalo_name.trim();
        if !zn.is_empty() && zn != uid {
            return zn.to_string();
        }
        String::new()
    };
    let missing_uids: Vec<String> = uids_to_fetch
        .iter()
        .filter(|uid| {
            profs
                .get(uid.as_str())
                .map(|p| extract_name(p, uid).is_empty())
                .unwrap_or(true)
        })
        .cloned()
        .collect();
    if !missing_uids.is_empty() {
        let extra = group_member_profiles_bulk(ctx, &missing_uids).await;
        for (uid, p) in extra {
            profs.entry(uid).or_insert(p);
        }
    }
    if profs.is_empty() || !ctx.check_session_guard(&guard) {
        return total;
    }
    let mut mapping: Vec<(String, String)> = Vec::new();
    for (uid, p) in &profs {
        let name = extract_name(p, uid);
        if !name.is_empty() {
            mapping.push((uid.clone(), name));
        }
    }
    for (gid, uid) in &gid_to_uid {
        if let Some(p) = profs.get(uid) {
            let name = extract_name(p, uid);
            if !name.is_empty() {
                mapping.push((gid.clone(), name));
            }
        }
    }
    if ctx.check_session_guard(&guard) {
        total += ctx.db.resolve_sender_names(&mapping);
    }
    total
}

#[cfg(test)]
mod security_tests {
    use super::*;

    #[test]
    fn cloud_profile_detection_rejects_display_name_spoofing() {
        let spoof = json!({
            "userId": "999999",
            "displayName": "My Documents",
            "zaloName": "My Documents",
            "username": "attacker_handle",
        });
        assert!(!is_my_documents_profile(&spoof));

        let official = json!({
            "userId": "200000000",
            "displayName": "My Documents",
            "username": "t_m7e0gb8n8z",
        });
        assert!(is_my_documents_profile(&official));
    }
}
