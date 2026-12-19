//! Group info resolution, member hydration, group CRUD, settings updates, and avatar uploads.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_domain::model::group::GroupInfo;
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::resolve::{
    clean_media_url, group_member_profiles_bulk, id_text, looks_like_global_id, user_profiles_bulk,
};
use crate::context::EngineContext;
use crate::messaging::helpers::normalize_group_id;
use crate::wire_mappers::group::group_info_from_json;

pub(crate) async fn group_info(ctx: &EngineContext, group_id: &str) -> GroupInfo {
    let guard = ctx.session_guard();
    match group_info_inner(ctx, group_id).await {
        Ok(mut info) => {
            if !ctx.check_session_guard(&guard) {
                return GroupInfo::default();
            }
            let aliases = ctx.cached_aliases();
            for gm in &mut info.members {
                if let Some(al) = aliases
                    .get(&gm.uid)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    gm.name = al.to_string();
                }
                ctx.presence_caches
                    .seed_user_mini(&gm.uid, &gm.global, &gm.name, &gm.avatar);
            }
            for gm in &mut info.members {
                if let Some(mini) = ctx.presence_caches.cached_user_mini(&gm.uid).or_else(|| {
                    (!gm.global.is_empty())
                        .then(|| ctx.presence_caches.cached_user_mini(&gm.global))
                        .flatten()
                }) {
                    if gm.name.is_empty() || gm.name == gm.uid {
                        gm.name = mini.name;
                    }
                    if gm.avatar.is_empty() {
                        gm.avatar = mini.avatar;
                    }
                }
            }
            info
        }
        Err(_) => GroupInfo::default(),
    }
}

pub(crate) async fn group_info_raw(ctx: &EngineContext, group_id: &str) -> Result<Value, String> {
    let guard = ctx.session_guard();
    let group_id = normalize_group_id(group_id);
    if group_id.is_empty() {
        return Err("empty group id".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let mut used_getmg = false;
    let fetch_getmg = || async {
        let mut grid = serde_json::Map::new();
        grid.insert(group_id.clone(), json!(0));
        let payload = json!({
            "gridVerMap": Value::Object(grid).to_string(),
            "imei": parts.imei,
        });
        zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/group/getmg-v2",
            &payload,
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())
    };
    let has_valid_gi = |v: &Value| -> bool {
        let ec = v.get("error_code").and_then(Value::as_i64).unwrap_or(0);
        if ec != 0 {
            return false;
        }
        v.pointer("/data/gridInfoMap")
            .and_then(Value::as_object)
            .is_some_and(|m| !m.is_empty())
            || v.pointer("/data/groupInfoMap")
                .and_then(Value::as_object)
                .is_some_and(|m| !m.is_empty())
            || v.get("data").and_then(Value::as_object).is_some_and(|o| {
                o.get("name").is_some()
                    || o.get("gname").is_some()
                    || o.get("currentMems").is_some()
                    || o.get("memVerList").is_some()
                    || o.get("totalMember").is_some()
            })
    };
    let mut raw = match zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/getgi/v2",
        &json!({
            "grid": group_id,
            "avatar_size": 240,
            "member_avatar_size": 60,
            "mpage": 1,
            "mcount": 100,
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    {
        Ok(v) if has_valid_gi(&v) => v,
        _ => {
            used_getmg = true;
            fetch_getmg().await?
        }
    };
    let mut out = normalize_group_info(&raw, &group_id);
    let mems_empty = out
        .get("members")
        .and_then(Value::as_array)
        .map(|a| a.is_empty())
        .unwrap_or(true);
    let mut mg_raw_extra: Option<Value> = None;
    if mems_empty
        && !used_getmg
        && let Ok(mg_raw) = fetch_getmg().await
        && has_valid_gi(&mg_raw)
    {
        let mg_out = normalize_group_info(&mg_raw, &group_id);
        let mg_has_mems = mg_out
            .get("members")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty());
        if mg_has_mems
            || out
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            raw = mg_raw;
            out = mg_out;
        } else {
            mg_raw_extra = Some(mg_raw);
        }
    }

    let mut missing_uids: Vec<String> = Vec::new();
    let mut known_uids: HashSet<String> = HashSet::new();
    if let Some(mems) = out.get("members").and_then(Value::as_array) {
        for m in mems {
            let uid = m.get("uid").and_then(Value::as_str).unwrap_or("").trim();
            if uid.is_empty() {
                continue;
            }
            known_uids.insert(uid.to_string());
            let mname = m.get("name").and_then(Value::as_str).unwrap_or("").trim();
            let mav = m.get("avatar").and_then(Value::as_str).unwrap_or("").trim();
            if mav.is_empty() || mname.is_empty() || mname == uid {
                missing_uids.push(uid.to_string());
            }
        }
    }
    if known_uids.len() < 40 {
        let mut push_uid = |raw_u: &str| {
            let uid = raw_u.split('_').next().unwrap_or("").trim();
            if !uid.is_empty()
                && uid != "0"
                && !known_uids.contains(uid)
                && !missing_uids.iter().any(|x| x == uid)
            {
                missing_uids.push(uid.to_string());
            }
        };
        if let Some(cid) = out.get("creator_id").and_then(Value::as_str) {
            push_uid(cid);
        }
        if let Some(aids) = out.get("admin_ids").and_then(Value::as_array) {
            for v in aids {
                push_uid(&id_text(Some(v)));
            }
        }
        for src in std::iter::once(&raw).chain(mg_raw_extra.iter()) {
            let info_obj = src
                .pointer("/data/gridInfoMap")
                .or_else(|| src.pointer("/data/groupInfoMap"))
                .or_else(|| src.pointer("/gridInfoMap"))
                .or_else(|| src.pointer("/groupInfoMap"))
                .and_then(Value::as_object)
                .and_then(|m| m.get(&group_id))
                .or_else(|| src.get("data"));
            if let Some(o) = info_obj {
                if let Some(cid) = o.get("creatorId").or_else(|| o.get("creator")) {
                    push_uid(&id_text(Some(cid)));
                }
                for arr_key in ["adminIds", "memberIds", "memVerList", "topMember"] {
                    if let Some(arr) = o.get(arr_key).and_then(Value::as_array) {
                        for item in arr.iter().take(100) {
                            push_uid(&id_text(Some(item)));
                        }
                    }
                }
            }
        }
    }
    if !missing_uids.is_empty() {
        missing_uids.truncate(100);
        let mut hydrated = user_profiles_bulk(ctx, &missing_uids).await;
        let still_unhydrated: Vec<String> = missing_uids
            .iter()
            .filter(|uid| {
                hydrated
                    .get(*uid)
                    .map(|prof| {
                        let pname = prof.name.trim();
                        let pav = prof.avatar.trim();
                        pname.is_empty() || pname == uid.as_str() || pav.is_empty()
                    })
                    .unwrap_or(true)
            })
            .cloned()
            .collect();
        if !still_unhydrated.is_empty() {
            let grp_hydrated = group_member_profiles_bulk(ctx, &still_unhydrated).await;
            for (k, v) in grp_hydrated {
                hydrated.entry(k).or_insert(v);
            }
        }
        let local_names = ctx.db.user_names();
        if !hydrated.is_empty() || !local_names.is_empty() {
            let creator_id = out
                .get("creator_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let admin_ids: Vec<String> = out
                .get("admin_ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(mems) = out.get_mut("members").and_then(Value::as_array_mut) {
                let mut present: HashSet<String> = HashSet::new();
                for m in mems.iter_mut() {
                    let uid = m
                        .get("uid")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    present.insert(uid.clone());
                    if let Some(prof) = hydrated.get(&uid) {
                        let pname = prof.name.trim();
                        let pav = clean_media_url(&prof.avatar);
                        if let Some(obj) = m.as_object_mut() {
                            let cur_n = obj.get("name").and_then(Value::as_str).unwrap_or("");
                            if !pname.is_empty() && (cur_n.is_empty() || cur_n == uid) {
                                obj.insert("name".to_string(), json!(pname));
                            }
                            let cur_av = obj.get("avatar").and_then(Value::as_str).unwrap_or("");
                            if !pav.is_empty() && cur_av.is_empty() {
                                obj.insert("avatar".to_string(), json!(pav));
                            }
                        }
                    }
                    if let Some(obj) = m.as_object_mut() {
                        let cur_n = obj
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        if (cur_n.is_empty() || cur_n == uid)
                            && let Some(ln) = local_names
                                .get(&uid)
                                .map(|s| s.trim())
                                .filter(|s| !s.is_empty() && *s != uid)
                        {
                            obj.insert("name".to_string(), json!(ln));
                        }
                    }
                }
                for uid in &missing_uids {
                    if present.contains(uid) {
                        continue;
                    }
                    if let Some(prof) = hydrated.get(uid) {
                        let pname = if prof.name.trim().is_empty() {
                            uid.as_str()
                        } else {
                            prof.name.trim()
                        };
                        let pav = clean_media_url(&prof.avatar);
                        let admin = admin_ids.iter().any(|a| a == uid) || creator_id == *uid;
                        mems.push(json!({
                            "uid": uid,
                            "name": pname,
                            "avatar": pav,
                            "global": "",
                            "admin": admin,
                        }));
                        present.insert(uid.clone());
                    } else if let Some(ln) = local_names
                        .get(uid)
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty() && *s != uid.as_str())
                    {
                        let admin = admin_ids.iter().any(|a| a == uid) || creator_id == *uid;
                        mems.push(json!({
                            "uid": uid,
                            "name": ln,
                            "avatar": "",
                            "global": "",
                            "admin": admin,
                        }));
                        present.insert(uid.clone());
                    }
                }
            }
            let mut refreshed_avs: Vec<String> = Vec::new();
            if let Some(mems) = out.get("members").and_then(Value::as_array) {
                for m in mems {
                    let av = clean_media_url(m.get("avatar").and_then(Value::as_str).unwrap_or(""));
                    if !av.is_empty() && !refreshed_avs.iter().any(|x| x == &av) {
                        refreshed_avs.push(av);
                        if refreshed_avs.len() >= 4 {
                            break;
                        }
                    }
                }
            }
            if !refreshed_avs.is_empty()
                && let Some(obj) = out.as_object_mut()
            {
                obj.insert("member_avatars".to_string(), json!(refreshed_avs));
            }
        }
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let gname = out.get("name").and_then(Value::as_str).unwrap_or("");
    let gavatar = out.get("avatar").and_then(Value::as_str).unwrap_or("");
    let gtotal = out.get("total").and_then(Value::as_i64).unwrap_or(0);
    if let Some(ggid) = out
        .get("global")
        .and_then(Value::as_str)
        .filter(|s| looks_like_global_id(s) && *s != group_id)
    {
        ctx.db.migrate_global_ids(
            &[(ggid.to_string(), group_id.clone(), gname.to_string())],
            "",
        );
    }
    if let Some(mems) = out.get("members").and_then(Value::as_array) {
        let mut pairs: Vec<(String, String)> = Vec::new();
        for m in mems {
            let uid = m.get("uid").and_then(Value::as_str).unwrap_or("");
            let mname = m.get("name").and_then(Value::as_str).unwrap_or("");
            let mgid = m.get("global").and_then(Value::as_str).unwrap_or("");
            if !uid.is_empty() && !mname.is_empty() && mname != uid {
                pairs.push((uid.to_string(), mname.to_string()));
                if looks_like_global_id(mgid) && mgid != uid {
                    pairs.push((mgid.to_string(), mname.to_string()));
                }
            }
        }
        if !pairs.is_empty() {
            let _ = ctx.db.resolve_sender_names(&pairs);
        }
    }
    ctx.db.remember_group(&group_id, gname, gavatar, gtotal);
    let mem_avs: Vec<String> = out
        .get("member_avatars")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if !mem_avs.is_empty() {
        ctx.db.set_group_avatars(&group_id, &mem_avs);
    }
    Ok(out)
}

async fn group_info_inner(ctx: &EngineContext, group_id: &str) -> Result<GroupInfo, String> {
    let raw = group_info_raw(ctx, group_id).await?;
    Ok(group_info_from_json(
        &raw,
        |k| ctx.presence_caches.lookup_user_mini(k),
        |uid, global, mname, mav| {
            ctx.presence_caches.seed_user_mini(uid, global, mname, mav);
        },
    ))
}

pub(crate) fn setting_flag(obj: &Value, key: &str) -> bool {
    match obj.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|v| v != 0).unwrap_or(false),
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true"),
        _ => false,
    }
}

pub(crate) fn build_group_setting_params(group_id: &str, current: &Value, patch: &Value) -> Value {
    let pick_flag = |key: &str, default_val: bool| -> i64 {
        let b = if patch.get(key).is_some() {
            setting_flag(patch, key)
        } else if current.get(key).is_some() {
            setting_flag(current, key)
        } else {
            default_val
        };
        if b { 1 } else { 0 }
    };
    let ban_duration = patch
        .get("banDuration")
        .or_else(|| current.get("banDuration"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    json!({
        "grid": group_id,
        "blockName": pick_flag("blockName", false),
        "signAdminMsg": pick_flag("signAdminMsg", false),
        "addMemberOnly": pick_flag("addMemberOnly", false),
        "setTopicOnly": pick_flag("setTopicOnly", false),
        "enableMsgHistory": pick_flag("enableMsgHistory", true),
        "lockCreatePost": pick_flag("lockCreatePost", false),
        "lockCreatePoll": pick_flag("lockCreatePoll", false),
        "joinAppr": pick_flag("joinAppr", false),
        "lockSendMsg": pick_flag("lockSendMsg", false),
        "bannFeature": pick_flag("bannFeature", false),
        "dirtyMedia": pick_flag("dirtyMedia", false),
        "banDuration": ban_duration,
    })
}

pub(crate) fn normalize_group_info_map(raw: &Value) -> HashMap<String, Value> {
    let mut out = HashMap::new();
    for pointer in [
        "/data/gridInfoMap",
        "/data/groupInfoMap",
        "/gridInfoMap",
        "/groupInfoMap",
    ] {
        if let Some(map) = raw.pointer(pointer).and_then(Value::as_object) {
            for k in map.keys() {
                out.insert(k.clone(), normalize_group_info(raw, k));
            }
            if !out.is_empty() {
                return out;
            }
        }
    }
    out
}

pub(crate) fn normalize_group_info(raw: &Value, group_id: &str) -> Value {
    let map = raw
        .pointer("/data/gridInfoMap")
        .or_else(|| raw.pointer("/data/groupInfoMap"))
        .or_else(|| raw.pointer("/gridInfoMap"))
        .or_else(|| raw.pointer("/groupInfoMap"))
        .and_then(|x| x.as_object());
    let info = map
        .and_then(|m| m.get(group_id))
        .or_else(|| {
            raw.get("data")
                .filter(|d| d.get("gridInfoMap").is_none() && d.get("groupInfoMap").is_none())
        })
        .cloned()
        .unwrap_or(Value::Null);

    let admin_ids: Vec<String> = info
        .get("adminIds")
        .and_then(|x| x.as_array())
        .map(|a| a.iter().map(|v| id_text(Some(v))).collect())
        .unwrap_or_default();
    let creator = id_text(info.get("creatorId").or_else(|| info.get("creator")));

    let mut members: Vec<Value> = Vec::new();
    let mem_arr = info
        .get("currentMems")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .or_else(|| info.get("members").and_then(Value::as_array));
    if let Some(arr) = mem_arr {
        for m in arr {
            let uid = id_text(
                m.get("id")
                    .or_else(|| m.get("userId"))
                    .or_else(|| m.get("uid")),
            );
            if uid.is_empty() {
                continue;
            }
            let name = m
                .get("dName")
                .or_else(|| m.get("displayName"))
                .or_else(|| m.get("zaloName"))
                .or_else(|| m.get("name"))
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&uid)
                .to_string();
            let avatar = clean_media_url(
                m.get("avatar")
                    .or_else(|| m.get("avt"))
                    .and_then(|x| x.as_str())
                    .unwrap_or(""),
            );
            let global = m
                .get("globalId")
                .or_else(|| m.get("global_id"))
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            let admin = admin_ids.iter().any(|a| a == &uid) || creator == uid;
            members.push(json!({
                "uid": uid,
                "name": name,
                "avatar": avatar,
                "global": global,
                "admin": admin,
            }));
        }
    }
    members.sort_by(|a, b| {
        let aa = a.get("admin").and_then(|x| x.as_bool()).unwrap_or(false);
        let bb = b.get("admin").and_then(|x| x.as_bool()).unwrap_or(false);
        bb.cmp(&aa)
    });

    let name = info
        .get("name")
        .or_else(|| info.get("gname"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let avatar = clean_media_url(
        info.get("avt")
            .or_else(|| info.get("avatar"))
            .and_then(|x| x.as_str())
            .unwrap_or(""),
    );
    let global = info
        .get("globalId")
        .or_else(|| info.get("global_id"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let total = info
        .get("totalMember")
        .and_then(|x| x.as_i64())
        .unwrap_or(members.len() as i64);

    let raw_setting = info.get("setting").unwrap_or(&Value::Null);
    let enable_link = if raw_setting.get("enableLink").is_some() {
        setting_flag(raw_setting, "enableLink")
    } else if info.get("enableLink").is_some() {
        setting_flag(&info, "enableLink")
    } else if let Some(ld) = info.get("linkDetail") {
        setting_flag(ld, "enabled") || setting_flag(ld, "enableLink")
    } else {
        false
    };
    let setting = json!({
        "blockName": setting_flag(raw_setting, "blockName"),
        "signAdminMsg": setting_flag(raw_setting, "signAdminMsg"),
        "setTopicOnly": setting_flag(raw_setting, "setTopicOnly"),
        "enableMsgHistory": setting_flag(raw_setting, "enableMsgHistory"),
        "lockCreatePost": setting_flag(raw_setting, "lockCreatePost"),
        "lockCreatePoll": setting_flag(raw_setting, "lockCreatePoll"),
        "lockSendMsg": setting_flag(raw_setting, "lockSendMsg"),
        "lockViewMember": setting_flag(raw_setting, "lockViewMember"),
        "joinAppr": setting_flag(raw_setting, "joinAppr"),
        "addMemberOnly": setting_flag(raw_setting, "addMemberOnly"),
        "enableLink": enable_link,
        "bannFeature": setting_flag(raw_setting, "bannFeature"),
        "dirtyMedia": setting_flag(raw_setting, "dirtyMedia"),
        "banDuration": raw_setting.get("banDuration").and_then(Value::as_i64).unwrap_or(0),
    });

    let mut member_avatars: Vec<String> = Vec::new();
    for m in &members {
        let av = clean_media_url(m.get("avatar").and_then(Value::as_str).unwrap_or(""));
        if !av.is_empty() && !member_avatars.iter().any(|x| x == &av) {
            member_avatars.push(av);
            if member_avatars.len() >= 4 {
                break;
            }
        }
    }
    if member_avatars.is_empty() {
        member_avatars = extract_group_member_avatars(&info);
    }

    json!({
        "id": group_id,
        "global": global,
        "name": name,
        "avatar": avatar,
        "total": total,
        "creator": creator,
        "creator_id": creator,
        "admins": admin_ids,
        "admin_ids": admin_ids,
        "setting": setting,
        "member_avatars": member_avatars,
        "members": members,
    })
}

fn extract_group_member_avatars(info: &Value) -> Vec<String> {
    let mut avs = Vec::new();
    for key in [
        "memAvatars",
        "memberAvatars",
        "avtList",
        "avatars",
        "memAvatarList",
    ] {
        let Some(arr) = info.get(key).and_then(Value::as_array) else {
            continue;
        };
        for item in arr {
            let raw = item
                .as_str()
                .or_else(|| item.get("avatar").and_then(Value::as_str))
                .or_else(|| item.get("avt").and_then(Value::as_str))
                .unwrap_or("");
            let cleaned = clean_media_url(raw);
            if cleaned.is_empty() || avs.iter().any(|x| x == &cleaned) {
                continue;
            }
            avs.push(cleaned);
            if avs.len() >= 4 {
                return avs;
            }
        }
        if !avs.is_empty() {
            return avs;
        }
    }
    avs
}
