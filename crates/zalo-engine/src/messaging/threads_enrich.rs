//! Preload message ingestion, getlg group collection, missing name enrichment, and mute parsing.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_storage::{GroupBatchRow, PreloadConvLastEntry, PreloadUserEntry};

use super::helpers::{
    content_hints_oa, content_value_text, decode_action_text, deleted_ids_from_content,
    embed_meta_in_content_typed, embed_oa_extras_in_content, extract_mentions_from_msg,
    is_plain_text_msg_type, media_label, normalize_group_id, recalled_ids_from_content,
    should_decode_text,
};
use super::threads_merge::is_member_count_preview;
use crate::context::{EngineContext, SessionGuard};
use crate::media::capture_worker::{CaptureJob, enqueue_anti_recall_capture};
use crate::social::resolve::{
    clean_media_url, group_infos_bulk, id_text, looks_like_global_id, user_profiles_bulk,
};

pub(crate) type PreloadIngestResult = (
    HashSet<String>,
    HashMap<String, (String, i64, i64)>,
    HashMap<String, i64>,
    HashMap<String, i64>,
    bool,
    bool,
);

pub(crate) fn ingest_preload_messages_blocking(
    ctx: &EngineContext,
    guard: &SessionGuard,
    me_uid: &str,
    local_ts_before: &HashMap<String, i64>,
    preload_msgs: Vec<(Value, bool, bool)>,
) -> Option<PreloadIngestResult> {
    if !ctx.check_session_guard(guard) {
        return None;
    }
    let preload_known_names = ctx.db.user_names();
    let deleted_cutoffs = ctx.db.deleted_thread_cutoffs().unwrap_or_default();
    let mut unread = HashSet::new();
    let mut last_by_thread: HashMap<String, (String, i64, i64)> = HashMap::new();
    let mut new_group_gaps: HashMap<String, i64> = HashMap::new();
    let mut group_tip_ts: HashMap<String, i64> = HashMap::new();
    let mut had_new_1v1 = false;
    let mut had_new_oa = false;
    let mut user_ops: Vec<PreloadUserEntry> = Vec::new();
    let mut discovered_groups: Vec<String> = Vec::new();
    let mut conv_last_ops: Vec<PreloadConvLastEntry> = Vec::new();

    for (m, is_group_bucket, force_oa) in &preload_msgs {
        if !ctx.check_session_guard(guard) {
            return None;
        }
        let s = |k: &str| -> String {
            match m.get(k) {
                Some(Value::String(v)) => v.clone(),
                Some(Value::Number(v)) => v.to_string(),
                _ => String::new(),
            }
        };
        let from = s("uidFrom");
        let to = s("idTo");
        let key_hint = s("msgKey");
        let key_is_group = *is_group_bucket || key_hint.starts_with("group/");
        let mut thread = if key_is_group {
            if !to.is_empty() && to != "0" {
                to.clone()
            } else if !from.is_empty() && from != "0" && from != me_uid {
                from.clone()
            } else {
                key_hint
                    .strip_prefix("group/")
                    .unwrap_or(&key_hint)
                    .to_string()
            }
        } else if from == me_uid || from == "0" {
            to.clone()
        } else if !from.is_empty() {
            from.clone()
        } else {
            to.clone()
        };
        if let Some(gid) = thread
            .strip_prefix("group/")
            .or_else(|| thread.strip_prefix("oneone/"))
            .or_else(|| thread.strip_prefix("oa/"))
            .or_else(|| thread.strip_prefix("page/"))
        {
            thread = gid.to_string();
        }
        if thread.is_empty() || thread == "0" {
            continue;
        }
        let ts = s("ts").parse::<i64>().unwrap_or(0);
        if let Some(&cutoff_ms) = deleted_cutoffs.get(&thread)
            && ts <= cutoff_ms
        {
            continue;
        }
        if key_is_group && !discovered_groups.iter().any(|g| g == &thread) {
            discovered_groups.push(thread.clone());
        }
        let msg_type = s("msgType");
        let mentions_val = extract_mentions_from_msg(m);
        let content = embed_oa_extras_in_content(
            embed_meta_in_content_typed(
                &msg_type,
                m.get("content"),
                m.get("quote"),
                m.get("propertyExt"),
                mentions_val.as_ref(),
            ),
            m,
        );
        let mut text = content_value_text(m.get("content"), &msg_type);
        let plain_string =
            is_plain_text_msg_type(&msg_type) && matches!(m.get("content"), Some(Value::String(_)));
        if !plain_string
            && should_decode_text(&msg_type, &content, &text)
            && let Some(decoded) = decode_action_text(&msg_type, &content, &text)
            && !decoded.trim().is_empty()
        {
            text = decoded;
        }
        if text.trim().is_empty() {
            text = media_label(&msg_type).to_string();
        }
        let count = m
            .pointer("/paramsExt/countUnread")
            .and_then(|x| x.as_i64())
            .unwrap_or(0);
        let prev_local_ts = local_ts_before.get(&thread).copied().unwrap_or(0);
        if ts > prev_local_ts {
            if key_is_group {
                new_group_gaps
                    .entry(thread.clone())
                    .or_insert(prev_local_ts);
                group_tip_ts
                    .entry(thread.clone())
                    .and_modify(|cur| {
                        if ts > *cur {
                            *cur = ts;
                        }
                    })
                    .or_insert(ts);
            } else if *force_oa {
                had_new_oa = true;
            } else {
                had_new_1v1 = true;
            }
        }
        if !text.is_empty() && ts > 0 {
            let mid = {
                let m1 = s("msgId");
                if !m1.is_empty() {
                    m1
                } else {
                    let m2 = s("globalMsgId");
                    if !m2.is_empty() { m2 } else { s("realMsgId") }
                }
            };
            let cid = s("cliMsgId");
            let me = from == me_uid || from == "0";
            if from == "0" && to.is_empty() {
                continue;
            }
            let dname = s("dName");
            let person = if from == "0" {
                me_uid.to_string()
            } else {
                from.clone()
            };
            if !dname.is_empty() && !person.is_empty() && person != "0" {
                user_ops.push(PreloadUserEntry {
                    uid: person,
                    name: dname.clone(),
                });
            }
            if msg_type == "chat.delete" {
                let ids = deleted_ids_from_content(&content);
                if !ids.is_empty() {
                    ctx.db.delete_messages_in_thread(&thread, &ids);
                    ctx.db.refresh_conversation_last(&thread);
                }
                continue;
            }
            let mid_opt = (!mid.is_empty()).then_some(mid.as_str());
            let cid_opt = (!cid.is_empty()).then_some(cid.as_str());
            if ctx.db.is_message_deleted(&thread, mid_opt, cid_opt, ts)
                || ctx
                    .db
                    .is_message_trashed_or_hidden(&thread, mid_opt, cid_opt, ts)
            {
                continue;
            }
            if msg_type == "chat.undo" {
                let ids = recalled_ids_from_content(&content);
                let expected_dir = if me { Some("me") } else { Some("them") };
                let expected_uid = if me {
                    (!me_uid.is_empty()).then_some(me_uid)
                } else if !from.is_empty() && from != "0" {
                    Some(from.as_str())
                } else {
                    None
                };
                let can_recall = expected_uid.is_some() || expected_dir == Some("them");
                if !ids.is_empty()
                    && can_recall
                    && ctx
                        .db
                        .recall_messages_in_thread(&thread, &ids, expected_uid, expected_dir)
                        > 0
                {
                    text = "Tin nhắn đã được thu hồi".to_string();
                    conv_last_ops.push(PreloadConvLastEntry {
                        thread_id: thread.clone(),
                        label: text.clone(),
                        msg_type: msg_type.clone(),
                        ts,
                        msg_id: mid,
                        cli_msg_id: cid,
                        hint_oa: false,
                    });
                    if count > 0 {
                        unread.insert(thread.clone());
                    }
                    match last_by_thread.get_mut(&thread) {
                        Some(prev) => {
                            if ts >= prev.1 {
                                prev.0 = text;
                                prev.1 = ts;
                            }
                            prev.2 = prev.2.max(count);
                        }
                        None => {
                            last_by_thread.insert(thread, (text, ts, count));
                        }
                    }
                    continue;
                }
            }
            let preload_sender: String = if me {
                String::new()
            } else if !dname.is_empty() {
                dname.clone()
            } else if !from.is_empty() && from != "0" {
                preload_known_names
                    .get(&from)
                    .filter(|n| !n.trim().is_empty())
                    .cloned()
                    .unwrap_or_else(|| from.clone())
            } else {
                String::new()
            };
            let sender_uid = if me { me_uid.to_string() } else { from.clone() };
            let inserted = ctx.db.cache_message(&zalo_storage::CacheMessage {
                thread_id: &thread,
                direction: if me { "me" } else { "them" },
                sender: &preload_sender,
                sender_uid: &sender_uid,
                text: &text,
                ts,
                msg_id: mid_opt,
                cli_msg_id: cid_opt,
                msg_type: &msg_type,
                content: &content,
            });
            if inserted {
                let cap_id = if !mid.is_empty() {
                    mid.clone()
                } else {
                    cid.clone()
                };
                enqueue_anti_recall_capture(
                    ctx,
                    CaptureJob {
                        thread_id: thread.clone(),
                        msg_id: cap_id,
                        msg_type: msg_type.clone(),
                        content_json: content.clone(),
                        pin_immediately: false,
                    },
                );
            }
            let already_recalled =
                !inserted && ctx.db.is_message_recalled(&thread, mid_opt, cid_opt);
            if already_recalled {
                text = "Tin nhắn đã được thu hồi".to_string();
            }
            if msg_type != "chat.delete" {
                let eff_type = if already_recalled {
                    "chat.undo".to_string()
                } else {
                    msg_type.clone()
                };
                let label: String = if zalo_content::text::is_e2ee_ciphertext(&text) {
                    zalo_content::text::E2EE_PLACEHOLDER_VI.to_string()
                } else {
                    text.chars().take(120).collect()
                };
                let hint_oa = *force_oa || content_hints_oa(&msg_type, &content);
                conv_last_ops.push(PreloadConvLastEntry {
                    thread_id: thread.clone(),
                    label,
                    msg_type: eff_type,
                    ts,
                    msg_id: mid,
                    cli_msg_id: cid,
                    hint_oa,
                });
            }
        }
        if count > 0 {
            unread.insert(thread.clone());
        }
        match last_by_thread.get_mut(&thread) {
            Some(prev) => {
                if ts >= prev.1 {
                    prev.0 = text;
                    prev.1 = ts;
                }
                prev.2 = prev.2.max(count);
            }
            None => {
                last_by_thread.insert(thread, (text, ts, count));
            }
        }
    }

    if !ctx.check_session_guard(guard) {
        return None;
    }
    if !discovered_groups.is_empty() {
        ctx.db.merge_group_ids(&discovered_groups);
    }
    ctx.db
        .batch_persist_preload_updates(&user_ops, &discovered_groups, &conv_last_ops);

    Some((
        unread,
        last_by_thread,
        new_group_gaps,
        group_tip_ts,
        had_new_1v1,
        had_new_oa,
    ))
}

fn extract_group_member_avatars(gr: &Value) -> Vec<String> {
    let mut avs: Vec<String> = Vec::new();
    for key in [
        "avtList",
        "memberAvatars",
        "memList",
        "currentMems",
        "members",
    ] {
        let Some(arr) = gr.get(key).and_then(Value::as_array) else {
            continue;
        };
        for item in arr {
            let raw = match item {
                Value::String(s) => s.as_str(),
                Value::Object(obj) => obj
                    .get("avatar")
                    .or_else(|| obj.get("avt"))
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                _ => "",
            };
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

pub(crate) fn collect_getlg_groups(
    ctx: &EngineContext,
    arr: &[Value],
    out: &mut Vec<Value>,
) -> Vec<String> {
    let mut group_ids = Vec::with_capacity(arr.len());
    let mut mig_pairs: Vec<(String, String, String)> = Vec::new();
    let mut batch_rows: Vec<GroupBatchRow> = Vec::with_capacity(arr.len());

    for gr in arr {
        let id = gr
            .get("groupId")
            .and_then(Value::as_str)
            .map(normalize_group_id)
            .unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        group_ids.push(id.clone());
        let total = gr.get("totalMember").and_then(Value::as_i64).unwrap_or(0);
        let server_name = gr
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty());
        let avatar = clean_media_url(
            gr.get("avt")
                .or_else(|| gr.get("avatar"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        if let Some(ggid) = gr
            .get("globalId")
            .or_else(|| gr.get("global_id"))
            .and_then(Value::as_str)
            .filter(|s| looks_like_global_id(s) && *s != id)
        {
            mig_pairs.push((
                ggid.to_string(),
                id.clone(),
                server_name.unwrap_or("").to_string(),
            ));
        }
        let mem_avs = extract_group_member_avatars(gr);
        let cleaned_avs: Vec<String> = {
            let mut c = Vec::new();
            for raw in &mem_avs {
                let u = raw.trim();
                if !u.is_empty() && !u.ends_with("/default") && !c.iter().any(|x| x == u) {
                    c.push(u.to_string());
                    if c.len() >= 4 {
                        break;
                    }
                }
            }
            c
        };
        let avs_json = (!cleaned_avs.is_empty())
            .then(|| serde_json::to_string(&cleaned_avs).ok())
            .flatten();
        let clean_av = if avatar.trim().ends_with("/default") {
            String::new()
        } else {
            avatar.trim().to_string()
        };
        batch_rows.push(GroupBatchRow {
            id: id.clone(),
            name: server_name.unwrap_or("").trim().to_string(),
            avatar: clean_av,
            total,
            member_avatars_json: avs_json,
        });
        let name = server_name
            .map(str::to_string)
            .unwrap_or_else(|| id.clone());
        out.push(json!({
            "id": id,
            "name": name,
            "last": "",
            "avatar": avatar,
            "memberAvatars": mem_avs,
            "group": true,
            "isFriend": false,
            "member": total,
        }));
    }
    if !mig_pairs.is_empty() {
        ctx.db.migrate_global_ids(&mig_pairs, "");
    }
    ctx.db.batch_persist_groups(&batch_rows);
    group_ids
}

pub(crate) fn missing_group_name_ids(out: &[Value]) -> Vec<String> {
    let mut ids = Vec::new();
    for t in out {
        let id = t.get("id").and_then(Value::as_str).unwrap_or("").trim();
        if id.is_empty() || !t.get("group").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let name = t.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let fallback = name.is_empty()
            || name == id
            || name == format!("Nhóm {id}")
            || name == format!("Người dùng {id}");
        if fallback && !ids.iter().any(|x| x == id) {
            ids.push(id.to_string());
        }
    }
    ids
}

pub(crate) async fn enrich_missing_group_names(ctx: &EngineContext, out: &mut [Value]) {
    let ids: Vec<String> = missing_group_name_ids(out)
        .into_iter()
        .filter(|id| !ctx.group_enrich_cooling(id))
        .collect();
    if ids.is_empty() {
        return;
    }
    for id in &ids {
        ctx.mark_group_enrich(id);
    }
    let infos = group_infos_bulk(ctx, &ids).await;
    let map: HashMap<&str, &zalo_domain::model::group::GroupInfo> = infos
        .iter()
        .filter(|g| !g.id.is_empty())
        .map(|g| (g.id.as_str(), g))
        .collect();
    if map.is_empty() {
        return;
    }
    for t in out.iter_mut() {
        let id = t
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(g) = map.get(id.as_str()) else {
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
            let last = t.get("last").and_then(Value::as_str).unwrap_or("");
            if is_member_count_preview(last) {
                t["last"] = json!("");
            }
        }
    }
}

pub(crate) async fn enrich_missing_user_names(ctx: &EngineContext, out: &mut [Value]) {
    let mut need_uids = Vec::new();
    for t in out.iter() {
        let is_group = t.get("group").and_then(Value::as_bool).unwrap_or(false);
        let is_cloud = t.get("cloud").and_then(Value::as_bool).unwrap_or(false);
        if is_group || is_cloud {
            continue;
        }
        let id = t
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() {
            continue;
        }
        let name = t.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let avatar_empty = t
            .get("avatar")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .is_empty();
        let is_oa = t.get("oa").and_then(Value::as_bool).unwrap_or(false);
        let is_fallback = name.is_empty()
            || name == id
            || name.starts_with("Người dùng ")
            || name.starts_with("Nhóm ")
            || looks_like_global_id(&id);
        if !is_fallback && !(is_oa && avatar_empty) {
            continue;
        }
        if !need_uids.iter().any(|x| x == &id) {
            need_uids.push(id);
        }
    }
    if need_uids.is_empty() {
        return;
    }
    let map = user_profiles_bulk(ctx, &need_uids).await;
    for t in out.iter_mut() {
        let id = t
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let Some(p) = map.get(&id) else {
            if !id.is_empty()
                && t.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .starts_with("Người dùng ")
                && let Some(sname) = ctx.db.latest_sender_name(&id)
            {
                t["name"] = json!(sname);
                ctx.db.remember_conversation(&id, &sname, "", "");
            }
            continue;
        };
        let target_id = if !p.uid.is_empty() {
            p.uid.clone()
        } else {
            id.clone()
        };
        if !p.uid.is_empty() && p.uid != id {
            t["id"] = json!(p.uid);
        }
        if p.cloud {
            let cloud_name = zalo_domain::model::resolve_cloud_display_name(&p.name, &target_id);
            t["cloud"] = json!(true);
            t["name"] = json!(cloud_name);
            t["oa"] = json!(false);
            t["isFriend"] = json!(false);
            if !p.avatar.is_empty()
                && t.get("avatar")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            {
                t["avatar"] = json!(p.avatar);
            }
            ctx.db.set_setting("send2me_id", &target_id);
            ctx.db
                .remember_conversation(&target_id, &cloud_name, &p.avatar, "cloud");
            continue;
        }
        let name = p.name.trim();
        if !name.is_empty() && name != id {
            t["name"] = json!(name);
        }
        if !p.avatar.is_empty()
            && t.get("avatar")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .is_empty()
        {
            t["avatar"] = json!(p.avatar);
            let ctype = if p.oa || t.get("oa").and_then(Value::as_bool).unwrap_or(false) {
                "oa"
            } else {
                ""
            };
            ctx.db
                .remember_conversation(&target_id, name, &p.avatar, ctype);
        }
        if p.oa {
            t["oa"] = json!(true);
        }
    }
}

pub(crate) fn parse_muted_ids(v: &Value, now_sec: i64) -> Vec<String> {
    let root = v.get("data").filter(|d| d.is_object()).unwrap_or(v);
    let parse_i64 = |val: Option<&Value>| -> Option<i64> {
        match val? {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().parse::<i64>().ok(),
            _ => None,
        }
    };
    let to_sec = |t: i64| -> i64 { if t > 10_000_000_000 { t / 1000 } else { t } };
    let normalize_mute_id = |raw: &str| -> String {
        let s = raw
            .trim()
            .strip_prefix("group/")
            .or_else(|| raw.trim().strip_prefix("oneone/"))
            .or_else(|| raw.trim().strip_prefix("oa/"))
            .or_else(|| raw.trim().strip_prefix("page/"))
            .unwrap_or(raw.trim());
        if let Some(rest) = s.strip_prefix('g').or_else(|| s.strip_prefix('u'))
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return rest.to_string();
        }
        s.to_string()
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for key in ["chatEntries", "groupChatEntries", "muteEntries"] {
        let Some(arr) = root.get(key).and_then(Value::as_array) else {
            continue;
        };
        for entry in arr {
            let raw_id = match entry {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                Value::Object(_) => id_text(
                    entry
                        .get("id")
                        .or_else(|| entry.get("uid"))
                        .or_else(|| entry.get("grid"))
                        .or_else(|| entry.get("toid"))
                        .or_else(|| entry.get("threadId"))
                        .or_else(|| entry.get("groupId")),
                ),
                _ => String::new(),
            };
            let id = normalize_mute_id(&raw_id);
            if id.is_empty() || id == "0" {
                continue;
            }
            let active = if let Some(obj) = entry.as_object() {
                let ref_now = parse_i64(obj.get("currentTime"))
                    .map(to_sec)
                    .filter(|&t| t > 0)
                    .unwrap_or(now_sec);
                let end_time = parse_i64(
                    obj.get("endTime")
                        .or_else(|| obj.get("muteEndTime"))
                        .or_else(|| obj.get("expireTime")),
                )
                .map(to_sec)
                .unwrap_or(0);
                if end_time > 0 {
                    end_time > ref_now
                } else if let Some(dur) = parse_i64(obj.get("duration")) {
                    let start = parse_i64(obj.get("startTime").or_else(|| obj.get("start_time")))
                        .map(to_sec)
                        .unwrap_or(0);
                    if dur <= 0 {
                        true
                    } else if start > 0 {
                        start.saturating_add(dur) > ref_now
                    } else if dur > 1_000_000_000 {
                        to_sec(dur) > ref_now
                    } else {
                        dur > 0
                    }
                } else {
                    true
                }
            } else {
                true
            };
            if active && seen.insert(id.clone()) {
                out.push(id);
            }
        }
    }
    out
}
