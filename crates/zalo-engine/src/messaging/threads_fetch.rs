//! Remote conversation list, preload messages, group hydration, and alias enrichment.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use zalo_protocol::context::{PC_API_TYPE, PC_API_VERSION};
use zalo_storage::{Db, FriendConvMode, FriendIdentityEntry};

use super::helpers::{friend_is_oa, media_label, normalize_group_id};
use super::history::sync_group_history_catchup;
use super::moderation::{ensure_aliases_loaded, get_mute, get_unread_marks};
use super::threads::build_friend_thread_row;
use super::threads_enrich::{
    collect_getlg_groups, enrich_missing_group_names, enrich_missing_user_names,
    ingest_preload_messages_blocking, parse_muted_ids,
};
use super::threads_merge::{MergeSourcesInput, format_sidebar_preview, merge_thread_sources};
use crate::context::EngineContext;
use crate::social::profile::own_profile_global_id;
use crate::social::resolve::{
    clean_media_url, fetch_friends_raw, group_infos_bulk, id_text, is_my_documents_profile,
    looks_like_global_id, user_profiles_bulk,
};

pub(crate) async fn threads_raw(ctx: &EngineContext) -> Result<Vec<Value>, String> {
    let parts = ctx.session_parts()?;
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let mut proto_ctx = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let secret = parts.secret;
    let imei = parts.imei;
    let cookies = parts.cookies;

    if ctx.check_session_guard(&guard) {
        ctx.db.prune_stale_global_id_groups();
    }

    let group_host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());

    let raw_friends = match fetch_friends_raw(ctx, false).await {
        Ok(list) => list,
        Err(e) => {
            tracing::warn!(
                error = %e,
                "fetch_friends_raw failed during threads_raw; continuing with local DB and preload"
            );
            Vec::new()
        }
    };
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let mut out = Vec::new();
    let mut seen_friend = HashSet::<String>::new();
    let mut gid_pairs: Vec<(String, String, String)> = Vec::new();
    let mut send2me_id_found: Option<String> = None;
    let mut friend_db_ops: Vec<FriendIdentityEntry> = Vec::with_capacity(raw_friends.len());
    for f in &raw_friends {
        let id = id_text(f.get("userId").or_else(|| f.get("uid")));
        if id.is_empty() || !seen_friend.insert(id.clone()) {
            continue;
        }
        let name = f
            .get("displayName")
            .or_else(|| f.get("zaloName"))
            .or_else(|| f.get("username"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&id);
        let ftype = f.get("type").and_then(|x| x.as_i64()).unwrap_or(0);
        let avatar = clean_media_url(f.get("avatar").and_then(|x| x.as_str()).unwrap_or(""));
        let is_cloud = is_my_documents_profile(f);
        let is_oa = !is_cloud && friend_is_oa(f, name, ftype);
        let eff_name_owned =
            is_cloud.then(|| zalo_domain::model::resolve_cloud_display_name(name, &id));
        let eff_name = eff_name_owned.as_deref().unwrap_or(name);
        if is_cloud {
            if send2me_id_found.is_none() {
                send2me_id_found = Some(id.clone());
            }
            friend_db_ops.push(FriendIdentityEntry {
                uid: id.clone(),
                name: eff_name.to_string(),
                avatar: avatar.clone(),
                mode: FriendConvMode::Cloud,
            });
        } else if let Some(real_name) = f
            .get("displayName")
            .or_else(|| f.get("zaloName"))
            .or_else(|| f.get("name"))
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
        {
            let mode = if !is_oa {
                FriendConvMode::ExistingUser
            } else {
                FriendConvMode::None
            };
            friend_db_ops.push(FriendIdentityEntry {
                uid: id.clone(),
                name: real_name.to_string(),
                avatar: avatar.clone(),
                mode,
            });
        }
        if let Some(gid) = f
            .get("globalId")
            .and_then(|x| x.as_str())
            .filter(|s| looks_like_global_id(s) && *s != id)
        {
            gid_pairs.push((gid.to_string(), id.clone(), eff_name.to_string()));
        }
        out.push(build_friend_thread_row(
            f, &id, eff_name, &avatar, ftype, is_oa, is_cloud,
        ));
    }
    if send2me_id_found.is_some() || !friend_db_ops.is_empty() {
        let db_fr = ctx.db.clone();
        let ctx_chk = ctx.clone();
        let guard_chk = guard.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if ctx_chk.check_session_guard(&guard_chk) {
                db_fr.batch_persist_friend_identities(send2me_id_found.as_deref(), &friend_db_ops);
            }
        })
        .await;
    }

    let me_uid_hint = proto_ctx.uid.clone().unwrap_or_default();
    let me_global = own_profile_global_id(ctx).await.unwrap_or_default();
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if looks_like_global_id(&me_global) {
        ctx.db.set_setting("me_global", &me_global);
    }
    if looks_like_global_id(&me_global) && !me_uid_hint.is_empty() {
        gid_pairs.push((
            me_global.clone(),
            me_uid_hint.clone(),
            zalo_domain::model::DEFAULT_MY_DOCUMENTS_NAME.into(),
        ));
    }
    let gid_key = format!("{}:{me_uid_hint}", guard.session_gen);
    let need_gid_migrate = ctx
        .gid_migrated_key
        .lock()
        .map(|mut g| {
            if *g != gid_key {
                *g = gid_key;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if need_gid_migrate && !gid_pairs.is_empty() {
        let db_mig = ctx.db.clone();
        let ctx_chk = ctx.clone();
        let guard_chk = guard.clone();
        let me_g = me_global.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if ctx_chk.check_session_guard(&guard_chk) {
                db_mig.migrate_global_ids(&gid_pairs, &me_g);
            }
        })
        .await;
    }

    if let Ok(g4) = zalo_protocol::http::pc_get_plain(
        &proto_ctx,
        &secret,
        &group_host,
        "/api/group/getlg/v4",
        Some(&cookies),
    )
    .await
    {
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        if let Some(map) = g4.pointer("/data/gridVerMap").and_then(Value::as_object) {
            let v4_ids: Vec<String> = map
                .keys()
                .map(|k| normalize_group_id(k))
                .filter(|id| !id.is_empty() && !looks_like_global_id(id))
                .collect();
            if !v4_ids.is_empty() {
                ctx.db.merge_group_ids(&v4_ids);
            }
        }
    }

    let mut groups_fetched = false;
    for page in 1..=5u32 {
        let Ok(g) = zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &secret,
            &group_host,
            "/api/group/getlg/v3",
            &json!({
                "page": page,
                "count": 50,
                "avatar_size": 240,
                "member_avatar_size": 60,
                "imei": imei,
            }),
            Some(&cookies),
        )
        .await
        else {
            break;
        };
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        let Some(arr) = g
            .get("data")
            .and_then(|d| d.get("groups"))
            .and_then(|x| x.as_array())
        else {
            break;
        };
        if arr.is_empty() {
            break;
        }
        groups_fetched = true;
        let group_ids = collect_getlg_groups(ctx, arr, &mut out);
        ctx.db.merge_group_ids(&group_ids);
        if arr.len() < 50 {
            break;
        }
    }
    if !groups_fetched
        && let Ok(g) = zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &secret,
            &group_host,
            "/api/group/getlg/v3",
            &json!({}),
            Some(&cookies),
        )
        .await
    {
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        if let Some(arr) = g
            .get("data")
            .and_then(|d| d.get("groups"))
            .and_then(|x| x.as_array())
        {
            let group_ids = collect_getlg_groups(ctx, arr, &mut out);
            ctx.db.merge_group_ids(&group_ids);
        }
    }

    let mut unread: HashSet<String> = HashSet::new();
    let mut watermarks: HashMap<String, String> = HashMap::new();
    let mut last_by_thread: HashMap<String, (String, i64, i64)> = HashMap::new();
    let me_uid = proto_ctx.uid.clone().unwrap_or_default();
    let db_lmm = ctx.db.clone();
    let (local_map, local_ts_before) = tokio::task::spawn_blocking(move || {
        db_lmm
            .local_latest_ts_and_msg_map(Db::LOCAL_MSG_MAP_MAX_THREADS, Db::LOCAL_MSG_MAP_MAX_BYTES)
    })
    .await
    .unwrap_or_else(|_| ("{}".into(), HashMap::new()));
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let convers_host =
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation", "convers"])
            .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let preload_res = match zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        &convers_host,
        "/api/preloadconvers/get-last-msgs",
        &json!({"threadIdLocalMsgId": local_map, "imei": imei}),
        Some(&cookies),
    )
    .await
    {
        Ok(p) => Ok(p),
        Err(e) => {
            tracing::warn!(error = %e, "get-last-msgs failed, retrying with empty map");
            match zalo_protocol::http::pc_get_with_cookies(
                &proto_ctx,
                &secret,
                &convers_host,
                "/api/preloadconvers/get-last-msgs",
                &json!({"threadIdLocalMsgId": "{}", "imei": imei}),
                Some(&cookies),
            )
            .await
            {
                Ok(p) => Ok(p),
                Err(e2) => {
                    tracing::warn!(error = %e2, "get-last-msgs empty-map retry also failed");
                    Err(e2)
                }
            }
        }
    };
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let mut group_tip_ts: HashMap<String, i64> = HashMap::new();
    let mut had_new_1v1 = false;
    let mut had_new_oa = false;
    if let Ok(p) = preload_res {
        if let Some(arr) = p
            .get("data")
            .and_then(|d| d.get("clearUnreads"))
            .and_then(|x| x.as_array())
        {
            for u in arr {
                let id = u.get("idTo").and_then(|x| x.as_str()).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let last_msg = u
                    .get("lastMsgId")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                if !last_msg.is_empty() && last_msg != "0" {
                    watermarks.insert(id.to_string(), last_msg);
                }
            }
        }
        let preload_msgs: Vec<(Value, bool, bool)> = p
            .pointer("/data/msgs")
            .and_then(|x| x.as_array())
            .into_iter()
            .flatten()
            .map(|m| (m.clone(), false, false))
            .chain(
                p.pointer("/data/groupMsgs")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                    .map(|m| (m.clone(), true, false)),
            )
            .chain(
                p.pointer("/data/pageMsgs")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                    .map(|m| (m.clone(), false, true)),
            )
            .chain(
                p.pointer("/data/oaMsgs")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                    .map(|m| (m.clone(), false, true)),
            )
            .chain(
                p.pointer("/data/znsMsgs")
                    .and_then(|x| x.as_array())
                    .into_iter()
                    .flatten()
                    .map(|m| (m.clone(), false, true)),
            )
            .collect();
        if !preload_msgs.is_empty() {
            let ctx_pre = ctx.clone();
            let guard_pre = guard.clone();
            let me_uid_pre = me_uid.clone();
            let local_ts_pre = local_ts_before.clone();
            let ingested = tokio::task::spawn_blocking(move || {
                ingest_preload_messages_blocking(
                    &ctx_pre,
                    &guard_pre,
                    &me_uid_pre,
                    &local_ts_pre,
                    preload_msgs,
                )
            })
            .await
            .map_err(|e| e.to_string())?;
            let Some((pre_unread, pre_last, new_gaps, pre_tips, new_1v1, new_oa)) = ingested else {
                return Err("session changed".into());
            };
            for tid in pre_unread {
                unread.insert(tid);
            }
            last_by_thread.extend(pre_last);
            group_tip_ts.extend(pre_tips);
            had_new_1v1 = new_1v1;
            had_new_oa = new_oa;
            if !new_gaps.is_empty()
                && let Ok(mut map) = ctx.pending_group_gaps.lock()
            {
                for (gid, prev_ts) in new_gaps {
                    map.entry(gid).or_insert(prev_ts);
                }
            }
        }
    }

    if had_new_1v1 {
        let _ = ctx.request_old_messages(false);
    }
    if had_new_oa {
        let _ = ctx.request_old_oa_messages();
    }
    let pending_snapshot: Vec<(String, i64)> = ctx
        .pending_group_gaps
        .lock()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), *v)).collect())
        .unwrap_or_default();
    if !pending_snapshot.is_empty() {
        let mut g_list: Vec<(i64, String)> = pending_snapshot
            .into_iter()
            .filter(|(gid, _)| !ctx.group_hist_cooling(gid))
            .map(|(gid, prev_ts)| {
                let sort_ts = group_tip_ts
                    .get(&gid)
                    .copied()
                    .or_else(|| last_by_thread.get(&gid).map(|x| x.1))
                    .or_else(|| local_ts_before.get(&gid).copied())
                    .unwrap_or(prev_ts);
                (sort_ts, gid)
            })
            .collect();
        g_list.sort_by_key(|b| std::cmp::Reverse(b.0));
        g_list.truncate(12);
        if !g_list.is_empty() {
            let mut set = tokio::task::JoinSet::new();
            for (_, gid) in g_list {
                ctx.mark_group_hist(&gid);
                let ctx_c = ctx.clone();
                set.spawn(async move {
                    let ok = sync_group_history_catchup(&ctx_c, &gid, 40).await.is_some();
                    (gid, ok)
                });
            }
            let mut completed_gids = Vec::new();
            let _ = tokio::time::timeout(Duration::from_secs(8), async {
                while let Some(joined) = set.join_next().await {
                    if let Ok((done_gid, true)) = joined {
                        completed_gids.push(done_gid);
                    }
                }
            })
            .await;
            if !completed_gids.is_empty()
                && ctx.check_session_guard(&guard)
                && let Ok(mut map) = ctx.pending_group_gaps.lock()
            {
                for done_gid in completed_gids {
                    map.remove(&done_gid);
                }
            }
        }
    }

    if let Ok(marked) = get_unread_marks(ctx).await {
        for id in marked {
            unread.insert(id);
        }
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }

    let out_ids: Vec<String> = out
        .iter()
        .filter_map(|t| t.get("id").and_then(|x| x.as_str()).map(str::to_string))
        .filter(|id| !id.is_empty())
        .collect();
    let db_prev = ctx.db.clone();
    let local_previews =
        tokio::task::spawn_blocking(move || db_prev.latest_previews_batch(&out_ids))
            .await
            .unwrap_or_default();

    for t in out.iter_mut() {
        let id = t
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        if let Some((text, ts, count)) = last_by_thread.get(&id) {
            if !text.is_empty() {
                let preview: String = text.chars().take(120).collect();
                t["last"] = json!(preview);
            }
            t["lastTs"] = json!(ts);
            if *count > 0 {
                t["unread"] = json!(count);
            }
        }
        if unread.contains(&id) {
            if t.get("unread").and_then(|x| x.as_i64()).unwrap_or(0) == 0 {
                t["unread"] = json!(1);
            }
            if t.get("last")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .is_empty()
            {
                t["last"] = json!("Tin nhắn mới");
            }
        }
        let is_group = t.get("group").and_then(Value::as_bool).unwrap_or(false);
        if let Some((mt, text, ts, dir, sender)) = local_previews.get(&id) {
            let ts = *ts;
            let cur_ts = t.get("lastTs").and_then(|x| x.as_i64()).unwrap_or(0);
            if ts > 0 && ts >= cur_ts {
                let base = if text.trim().is_empty() || text == "[Tin nhắn]" {
                    media_label(mt).to_string()
                } else {
                    text.chars().take(120).collect()
                };
                let formatted = format_sidebar_preview(is_group, dir, sender, &base);
                if !formatted.is_empty() {
                    t["last"] = json!(formatted);
                }
                if ts > cur_ts {
                    t["lastTs"] = json!(ts);
                }
            }
        }
    }

    let mut unresolved_group_gids: HashSet<String> = HashSet::new();
    let mut unresolved_gids: Vec<String> = Vec::new();
    for r in ctx.db.conversations() {
        if looks_like_global_id(&r.id) {
            if r.conv_type == "group" {
                unresolved_group_gids.insert(r.id.clone());
            }
            unresolved_gids.push(r.id);
        }
    }
    if !unresolved_gids.is_empty() {
        let dec = crate::social::resolve::decrypt_global_ids(ctx, &unresolved_gids).await;
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        if !dec.is_empty() {
            let mut dec_group_ids: Vec<String> = Vec::new();
            let mut dec_user_uids: Vec<String> = Vec::new();
            let mut dec_pairs: Vec<(String, String, String)> = Vec::with_capacity(dec.len());
            for (gid, uid) in dec {
                if unresolved_group_gids.contains(&gid) || ctx.is_group(&uid) {
                    if !dec_group_ids.iter().any(|x| x == &uid) {
                        dec_group_ids.push(uid.clone());
                    }
                } else if !dec_user_uids.iter().any(|x| x == &uid) {
                    dec_user_uids.push(uid.clone());
                }
                dec_pairs.push((gid, uid, String::new()));
            }
            ctx.db.migrate_global_ids(&dec_pairs, &me_global);
            if !dec_group_ids.is_empty() {
                ctx.db.merge_group_ids(&dec_group_ids);
                let _ = group_infos_bulk(ctx, &dec_group_ids).await;
                if !ctx.check_session_guard(&guard) {
                    return Err("session changed".into());
                }
            }
            if !dec_user_uids.is_empty() {
                let _ = user_profiles_bulk(ctx, &dec_user_uids).await;
                if !ctx.check_session_guard(&guard) {
                    return Err("session changed".into());
                }
            }
        }
    }

    let now_sec = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let server_muted: HashSet<String> = match get_mute(ctx).await {
        Ok(v) => {
            if !ctx.check_session_guard(&guard) {
                return Err("session changed".into());
            }
            let muted_ids = parse_muted_ids(&v, now_sec);
            ctx.db.sync_muted_flags(&muted_ids);
            muted_ids.into_iter().collect()
        }
        Err(_) => {
            if !ctx.check_session_guard(&guard) {
                return Err("session changed".into());
            }
            ctx.db.server_muted_ids()
        }
    };

    let oa_key = format!("{}:{me_uid}", guard.session_gen);
    let need_oa_scan = ctx
        .oa_upgraded_key
        .lock()
        .map(|mut g| {
            if *g != oa_key {
                *g = oa_key;
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if need_oa_scan {
        let friend_ids: HashSet<String> = out
            .iter()
            .filter(|t| {
                t.get("isFriend").and_then(Value::as_bool).unwrap_or(false)
                    && !t.get("group").and_then(Value::as_bool).unwrap_or(false)
                    && !t.get("oa").and_then(Value::as_bool).unwrap_or(false)
                    && !t.get("cloud").and_then(Value::as_bool).unwrap_or(false)
            })
            .filter_map(|t| t.get("id").and_then(Value::as_str).map(str::to_string))
            .collect();
        let db_oa = ctx.db.clone();
        let ctx_chk = ctx.clone();
        let guard_chk = guard.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if ctx_chk.check_session_guard(&guard_chk) {
                let _ = db_oa.upgrade_oa_conversations_from_messages(&friend_ids);
            }
        })
        .await;
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }

    let registry = ctx.db.conversations();
    let group_ids = ctx.db.group_ids();
    let names = ctx.db.user_names();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &last_by_thread,
        unread: &unread,
        watermarks: &watermarks,
        registry: &registry,
        db: &ctx.db,
        me_uid: &me_uid,
        names: &names,
        group_ids: &group_ids,
    });
    if !server_muted.is_empty() {
        for t in out.iter_mut() {
            let id = t.get("id").and_then(|x| x.as_str()).unwrap_or("");
            if !id.is_empty() && server_muted.contains(id) {
                t["muted"] = json!(true);
            }
        }
    }

    enrich_missing_group_names(ctx, &mut out).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if ctx.db.setting("group_names_healed_v1").as_deref() != Some("1") {
        let derived_gids: Vec<String> = out
            .iter()
            .filter(|t| {
                t.get("group").and_then(Value::as_bool).unwrap_or(false)
                    && t.get("derived").and_then(Value::as_bool).unwrap_or(false)
            })
            .filter_map(|t| t.get("id").and_then(Value::as_str).map(str::trim))
            .filter(|id| !id.is_empty() && !looks_like_global_id(id))
            .map(str::to_string)
            .collect();
        if !derived_gids.is_empty() {
            let infos = group_infos_bulk(ctx, &derived_gids).await;
            if !ctx.check_session_guard(&guard) {
                return Err("session changed".into());
            }
            let gmap_heal: HashMap<&str, &zalo_domain::model::group::GroupInfo> = infos
                .iter()
                .filter(|g| !g.id.is_empty())
                .map(|g| (g.id.as_str(), g))
                .collect();
            if !gmap_heal.is_empty() {
                for t in out.iter_mut() {
                    let id = t
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let Some(g) = gmap_heal.get(id.as_str()) else {
                        continue;
                    };
                    let name = g.name.trim();
                    if !name.is_empty() {
                        t["name"] = json!(name);
                    }
                    if !g.avatar.is_empty()
                        && t.get("avatar")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .is_empty()
                    {
                        t["avatar"] = json!(g.avatar);
                    }
                    if !g.member_avatars.is_empty() {
                        let has_avs = t
                            .get("memberAvatars")
                            .and_then(Value::as_array)
                            .map(|a| !a.is_empty())
                            .unwrap_or(false);
                        if !has_avs {
                            t["memberAvatars"] = json!(g.member_avatars);
                        }
                    }
                    if g.total > 0 {
                        t["member"] = json!(g.total);
                    }
                }
                ctx.db.set_setting("group_names_healed_v1", "1");
            }
        } else {
            ctx.db.set_setting("group_names_healed_v1", "1");
        }
    }

    enrich_missing_user_names(ctx, &mut out).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }

    let aliases_map = ensure_aliases_loaded(ctx, false).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let mut names_with_aliases = names;
    if !aliases_map.is_empty() {
        for (uid, al) in &aliases_map {
            let trimmed = al.trim();
            if !uid.trim().is_empty() && !trimmed.is_empty() {
                names_with_aliases.insert(uid.clone(), trimmed.to_string());
            }
        }
        for t in out.iter_mut() {
            if t.get("group").and_then(|x| x.as_bool()).unwrap_or(false)
                || t.get("cloud").and_then(|x| x.as_bool()).unwrap_or(false)
            {
                continue;
            }
            let id = t
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            if let Some(al) = aliases_map.get(&id).filter(|s| !s.trim().is_empty()) {
                t["name"] = json!(al);
                t["alias"] = json!(al);
            }
        }
    }

    let meta_ids: Vec<String> = out
        .iter()
        .filter_map(|t| t.get("id").and_then(|x| x.as_str()).map(str::to_string))
        .filter(|id| !id.is_empty())
        .collect();
    let sender_meta = ctx
        .db
        .latest_sender_meta_batch(&meta_ids, &names_with_aliases);
    for t in out.iter_mut() {
        let id = t.get("id").and_then(|x| x.as_str()).unwrap_or("");
        if let Some((mine, sender)) = sender_meta.get(id) {
            t["lastMine"] = json!(*mine);
            if !sender.is_empty() {
                t["lastSender"] = json!(sender);
            }
        }
    }
    ctx.db.shrink_memory();
    let unread_count = out
        .iter()
        .filter(|t| t.get("unread").and_then(|x| x.as_i64()).unwrap_or(0) > 0)
        .count();
    tracing::debug!(
        conversations = out.len(),
        unread = unread_count,
        "threads refreshed"
    );
    Ok(out)
}
