//! Conversation message history, remote catchup sync, prewarming, and RAM caching.

use std::collections::HashMap;

use serde_json::{Value, json};
use zalo_domain::model::message::{MentionSpan, Message};
use zalo_protocol::context::{PC_API_TYPE, PC_API_VERSION};
use zalo_storage::{
    CacheMessage, ConversationLastUpdate, FriendConvMode, FriendIdentityEntry, StoredHistoryRow,
};

use super::cache::{INITIAL_HISTORY_LIMIT, OLDER_PAGE_LIMIT};
use super::helpers::{
    deleted_ids_from_content, embed_meta_in_content_typed, extract_mentions_from_msg,
    group_history_text, recalled_ids_from_content,
};
use crate::context::EngineContext;
use crate::media::capture_worker::{CaptureJob, enqueue_anti_recall_capture};
use crate::social::resolve::resolve_unknown_senders;
use crate::wire_mappers::message::message_from_history_row;

fn hydrate_recalled_local_paths(ctx: &EngineContext, tid: &str, msgs: &mut [Message]) {
    for m in msgs.iter_mut() {
        if !m.recalled {
            continue;
        }
        let Some(orig) = m.recalled_original.as_deref_mut() else {
            continue;
        };
        if !orig.local_path.is_empty() {
            continue;
        }
        let found = ctx
            .db
            .lookup_local_file_by_msg(tid, &m.id)
            .or_else(|| {
                (!m.cli_id.is_empty() && m.cli_id != m.id)
                    .then(|| ctx.db.lookup_local_file_by_msg(tid, &m.cli_id))
                    .flatten()
            })
            .or_else(|| {
                let att = orig.attachment.as_ref()?;
                for cand in [&att.href, &att.url, &att.thumb] {
                    let u = cand.trim();
                    if u.is_empty() {
                        continue;
                    }
                    let fk = crate::media::media_file_key(u);
                    if let Some(row) = ctx.db.lookup_local_file(&fk) {
                        return Some(row);
                    }
                }
                None
            });
        if let Some(row) = found {
            orig.local_path = row.local_path;
        }
    }
}

fn utf16_to_byte_offset(boundaries: &[(usize, usize)], u16_off: usize) -> Option<usize> {
    let total_u16 = boundaries.last().map(|x| x.0).unwrap_or(0);
    if u16_off > total_u16 {
        return None;
    }
    match boundaries.binary_search_by_key(&u16_off, |&(u, _)| u) {
        Ok(i) => Some(boundaries[i].1),
        Err(i) => boundaries.get(i.saturating_sub(1)).map(|x| x.1),
    }
}

pub(crate) fn apply_aliases_to_mentions(
    text: &mut String,
    mentions: &mut [MentionSpan],
    aliases: &HashMap<String, String>,
) -> Vec<(String, String)> {
    if text.is_empty() || mentions.is_empty() || aliases.is_empty() {
        return Vec::new();
    }
    let mut boundaries: Vec<(usize, usize)> = Vec::with_capacity(text.chars().count() + 1);
    let mut u16_pos = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        boundaries.push((u16_pos, byte_idx));
        u16_pos += ch.len_utf16();
    }
    boundaries.push((u16_pos, text.len()));

    let mut order: Vec<(usize, usize, usize)> = Vec::with_capacity(mentions.len());
    for (idx, sp) in mentions.iter().enumerate() {
        if sp.len == 0 {
            continue;
        }
        let Some(start_b) = utf16_to_byte_offset(&boundaries, sp.pos) else {
            continue;
        };
        let end_u16 = sp.pos.saturating_add(sp.len).min(u16_pos);
        let Some(end_b) = utf16_to_byte_offset(&boundaries, end_u16) else {
            continue;
        };
        if start_b < end_b && end_b <= text.len() {
            order.push((start_b, end_b, idx));
        }
    }
    if order.is_empty() {
        return Vec::new();
    }
    order.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

    let has_any_alias = order.iter().any(|(_, _, idx)| {
        let uid = mentions[*idx].uid.trim();
        uid != "-1" && aliases.get(uid).is_some_and(|a| !a.trim().is_empty())
    });
    if !has_any_alias {
        return Vec::new();
    }

    let mut out = String::with_capacity(text.len());
    let mut replacements = Vec::new();
    let mut cursor = 0usize;
    let mut out_u16 = 0usize;
    for (start_b, end_b, idx) in order {
        if start_b < cursor {
            continue;
        }
        if start_b > cursor {
            let prefix = &text[cursor..start_b];
            out.push_str(prefix);
            out_u16 += prefix.encode_utf16().count();
        }
        let uid = mentions[idx].uid.trim().to_string();
        let alias = (uid != "-1")
            .then(|| {
                aliases
                    .get(&uid)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
            })
            .flatten();
        if let Some(al) = alias {
            let original = &text[start_b..end_b];
            let replaced = format!("@{al}");
            if original != replaced {
                replacements.push((original.to_string(), replaced.clone()));
            }
            let rep_u16 = replaced.encode_utf16().count();
            mentions[idx].pos = out_u16;
            mentions[idx].len = rep_u16;
            out.push_str(&replaced);
            out_u16 += rep_u16;
        } else {
            let slice = &text[start_b..end_b];
            let slice_u16 = slice.encode_utf16().count();
            mentions[idx].pos = out_u16;
            mentions[idx].len = slice_u16;
            out.push_str(slice);
            out_u16 += slice_u16;
        }
        cursor = end_b;
    }
    if cursor < text.len() {
        out.push_str(&text[cursor..]);
    }
    *text = out;
    replacements
}

fn apply_replacements_to_rtf(
    rtf: &mut zalo_domain::model::RtfDocument,
    replacements: &[(String, String)],
) {
    if replacements.is_empty() {
        return;
    }
    let mut line_idx = 0usize;
    let mut run_idx = 0usize;
    for (old_label, new_label) in replacements {
        'search: while line_idx < rtf.lines.len() {
            let runs = &mut rtf.lines[line_idx].runs;
            while run_idx < runs.len() {
                if runs[run_idx].text.contains(old_label.as_str()) {
                    runs[run_idx].text = runs[run_idx].text.replacen(old_label, new_label, 1);
                    break 'search;
                }
                run_idx += 1;
            }
            line_idx += 1;
            run_idx = 0;
        }
    }
}

pub(super) fn apply_aliases_to_messages(ctx: &EngineContext, msgs: &mut [Message]) {
    let aliases = ctx.cached_aliases();
    if aliases.is_empty() {
        return;
    }
    for m in msgs.iter_mut() {
        if !m.mine {
            let suid = m.sender_uid.trim();
            if !suid.is_empty()
                && let Some(al) = aliases
                    .get(suid)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
            {
                m.sender = al.to_string();
            }
        }
        let replacements = apply_aliases_to_mentions(&mut m.text, &mut m.mentions, &aliases);
        if let Some(ref mut rtf) = m.rtf {
            apply_replacements_to_rtf(rtf, &replacements);
        }
        if let Some(ref mut q) = m.quote {
            let qid = q.owner_id.trim();
            if !qid.is_empty()
                && let Some(al) = aliases.get(qid).map(|s| s.trim()).filter(|s| !s.is_empty())
            {
                q.owner = al.to_string();
            }
        }
        if let Some(ref mut orig) = m.recalled_original {
            if let Some(ref mut rtf) = orig.rtf {
                apply_replacements_to_rtf(rtf, &replacements);
            }
            if let Some(ref mut q) = orig.quote {
                let qid = q.owner_id.trim();
                if !qid.is_empty()
                    && let Some(al) = aliases.get(qid).map(|s| s.trim()).filter(|s| !s.is_empty())
                {
                    q.owner = al.to_string();
                }
            }
        }
    }
}

pub(crate) fn history_instant(ctx: &EngineContext, tid: &str) -> Result<Vec<Message>, String> {
    if let Some(hit) = ctx.msg_caches.get_thread_msg_cache(tid) {
        return Ok(hit);
    }
    let vals = history_local(ctx, tid, None, None, INITIAL_HISTORY_LIMIT)?;
    let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
    hydrate_recalled_local_paths(ctx, tid, &mut out);
    apply_aliases_to_messages(ctx, &mut out);
    out.sort_by_key(|m| m.ts);
    ctx.msg_caches.update_thread_msg_cache(tid, &out);
    Ok(out)
}

pub(crate) fn history_local_fresh(ctx: &EngineContext, tid: &str) -> Result<Vec<Message>, String> {
    let vals = history_local(ctx, tid, None, None, INITIAL_HISTORY_LIMIT)?;
    let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
    hydrate_recalled_local_paths(ctx, tid, &mut out);
    apply_aliases_to_messages(ctx, &mut out);
    out.sort_by_key(|m| m.ts);
    ctx.msg_caches.update_thread_msg_cache(tid, &out);
    Ok(out)
}

pub(crate) async fn history_local_fresh_async(
    ctx: &EngineContext,
    tid: &str,
) -> Result<Vec<Message>, String> {
    let guard = ctx.session_guard();
    let ctx_bg = ctx.clone();
    let guard_bg = guard.clone();
    let tid = tid.to_string();
    tokio::task::spawn_blocking(move || {
        if !ctx_bg.check_session_guard(&guard_bg) {
            return Err("session changed".into());
        }
        history_local_fresh(&ctx_bg, &tid)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) async fn sync_history_remote_and_load(
    ctx: &EngineContext,
    tid: &str,
) -> Result<Option<Vec<Message>>, String> {
    let guard = ctx.session_guard();
    let touched = sync_history_remote(ctx, tid, INITIAL_HISTORY_LIMIT).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let resolved = resolve_unknown_senders(ctx, Some(tid), 80).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if !touched && resolved == 0 {
        return Ok(None);
    }
    let fresh = history_local_fresh_async(ctx, tid).await?;
    Ok(Some(fresh))
}

pub(crate) async fn history(ctx: &EngineContext, thread_id: &str) -> Result<Vec<Message>, String> {
    let guard = ctx.session_guard();
    let limit = INITIAL_HISTORY_LIMIT.clamp(1, 200);
    let _ = sync_history_remote(ctx, thread_id, limit).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let _ = resolve_unknown_senders(ctx, Some(thread_id), 80).await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let vals = history_local(ctx, thread_id, None, None, limit)?;
    let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
    hydrate_recalled_local_paths(ctx, thread_id, &mut out);
    apply_aliases_to_messages(ctx, &mut out);
    out.sort_by_key(|m| m.ts);
    ctx.msg_caches.update_thread_msg_cache(thread_id, &out);
    Ok(out)
}

pub(crate) async fn history_before(
    ctx: &EngineContext,
    tid: &str,
    before_ts: i64,
) -> Result<Vec<Message>, String> {
    let guard = ctx.session_guard();
    if before_ts > 0 {
        let cached = ctx
            .msg_caches
            .older_page_cache
            .lock()
            .ok()
            .and_then(|mut map| map.remove(&(tid.to_string(), before_ts)));
        if let Some(hit) = cached {
            if let Some(next_oldest) = hit
                .first()
                .map(|m| m.ts)
                .filter(|&t| t > 0 && t < before_ts)
            {
                prewarm_older(ctx, tid.to_string(), next_oldest);
            }
            return Ok(hit);
        }
    }
    let ctx_bg = ctx.clone();
    let guard_bg = guard.clone();
    let tid_s = tid.to_string();
    let tid_pw = tid_s.clone();
    let out = tokio::task::spawn_blocking(move || {
        if !ctx_bg.check_session_guard(&guard_bg) {
            return Err("session changed".into());
        }
        let vals = history_local(
            &ctx_bg,
            &tid_s,
            if before_ts > 0 { Some(before_ts) } else { None },
            None,
            OLDER_PAGE_LIMIT as u32,
        )?;
        let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
        hydrate_recalled_local_paths(&ctx_bg, &tid_s, &mut out);
        apply_aliases_to_messages(&ctx_bg, &mut out);
        out.sort_by_key(|m| m.ts);
        Ok::<Vec<Message>, String>(out)
    })
    .await
    .map_err(|e| e.to_string())??;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if let Some(next_oldest) = out
        .first()
        .map(|m| m.ts)
        .filter(|&t| t > 0 && (before_ts <= 0 || t < before_ts))
    {
        prewarm_older(ctx, tid_pw, next_oldest);
    }
    Ok(out)
}

pub(crate) async fn history_newer(
    ctx: &EngineContext,
    tid: &str,
    after_ts: i64,
) -> Result<Vec<Message>, String> {
    let guard = ctx.session_guard();
    let ctx_bg = ctx.clone();
    let guard_bg = guard.clone();
    let tid_s = tid.to_string();
    tokio::task::spawn_blocking(move || {
        if !ctx_bg.check_session_guard(&guard_bg) {
            return Err("session changed".into());
        }
        let vals = history_local(
            &ctx_bg,
            &tid_s,
            None,
            if after_ts > 0 { Some(after_ts) } else { None },
            OLDER_PAGE_LIMIT as u32,
        )?;
        let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
        hydrate_recalled_local_paths(&ctx_bg, &tid_s, &mut out);
        apply_aliases_to_messages(&ctx_bg, &mut out);
        out.sort_by_key(|m| m.ts);
        Ok::<Vec<Message>, String>(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) async fn history_around(
    ctx: &EngineContext,
    tid: &str,
    target_ts: i64,
    before: usize,
    after: usize,
) -> Result<(Vec<Message>, bool, bool), String> {
    let guard = ctx.session_guard();
    let ctx_bg = ctx.clone();
    let tid_s = tid.to_string();
    tokio::task::spawn_blocking(move || {
        if !ctx_bg.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        let (vals, has_older, has_newer) =
            ctx_bg.db.history_around(&tid_s, target_ts, before, after)?;
        let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
        hydrate_recalled_local_paths(&ctx_bg, &tid_s, &mut out);
        apply_aliases_to_messages(&ctx_bg, &mut out);
        out.sort_by_key(|m| m.ts);
        Ok::<(Vec<Message>, bool, bool), String>((out, has_older, has_newer))
    })
    .await
    .map_err(|e| e.to_string())?
}

pub(crate) fn prewarm_older(ctx: &EngineContext, tid: String, before_ts: i64) {
    if tid.is_empty() || before_ts <= 0 {
        return;
    }
    if ctx
        .msg_caches
        .get_older_page_cache(&tid, before_ts)
        .is_some()
    {
        return;
    }
    let guard = ctx.session_guard();
    let ctx_bg = ctx.clone();
    tokio::task::spawn_blocking(move || {
        if !ctx_bg.check_session_guard(&guard) {
            return;
        }
        let Ok(vals) = history_local(
            &ctx_bg,
            &tid,
            Some(before_ts),
            None,
            OLDER_PAGE_LIMIT as u32,
        ) else {
            return;
        };
        if !ctx_bg.check_session_guard(&guard) {
            return;
        }
        let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
        hydrate_recalled_local_paths(&ctx_bg, &tid, &mut out);
        apply_aliases_to_messages(&ctx_bg, &mut out);
        out.sort_by_key(|m| m.ts);
        ctx_bg.msg_caches.put_older_page_cache(&tid, before_ts, out);
    });
}

pub(crate) fn prewarm_top_threads(ctx: &EngineContext, tids: Vec<String>) {
    if tids.is_empty() {
        return;
    }
    let guard = ctx.session_guard();
    let ctx_bg = ctx.clone();
    tokio::task::spawn_blocking(move || {
        for tid in tids.into_iter().take(6) {
            if !ctx_bg.check_session_guard(&guard) {
                return;
            }
            if tid.is_empty() || ctx_bg.msg_caches.get_thread_msg_cache(&tid).is_some() {
                continue;
            }
            if let Ok(vals) = history_local(&ctx_bg, &tid, None, None, INITIAL_HISTORY_LIMIT) {
                if !ctx_bg.check_session_guard(&guard) {
                    return;
                }
                let mut out: Vec<Message> = vals.iter().map(message_from_history_row).collect();
                hydrate_recalled_local_paths(&ctx_bg, &tid, &mut out);
                apply_aliases_to_messages(&ctx_bg, &mut out);
                out.sort_by_key(|m| m.ts);
                ctx_bg.msg_caches.update_thread_msg_cache(&tid, &out);
            }
        }
    });
}

pub(crate) fn history_local(
    ctx: &EngineContext,
    thread_id: &str,
    before_ts: Option<i64>,
    after_ts: Option<i64>,
    limit: u32,
) -> Result<Vec<StoredHistoryRow>, String> {
    let limit = limit.clamp(1, 200);
    ctx.db.history(thread_id, before_ts, after_ts, limit)
}

pub(crate) fn latest_msg_id(ctx: &EngineContext, thread_id: &str) -> Option<String> {
    serde_json::from_str::<HashMap<String, String>>(&ctx.db.local_msg_map())
        .ok()
        .and_then(|m| m.get(thread_id).cloned())
}

pub(crate) async fn sync_history_remote(
    ctx: &EngineContext,
    thread_id: &str,
    limit: u32,
) -> Result<bool, String> {
    let is_group = ctx.is_group(thread_id);
    if let Err(e) = ctx.request_old_reactions(thread_id) {
        tracing::warn!(thread_id, error = %e, "request_old_reactions failed");
    }
    if let Err(e) = ctx.request_old_messages(is_group) {
        tracing::warn!(thread_id, error = %e, "request_old_messages failed");
    }
    if !is_group {
        let is_oa_thread = ctx
            .db
            .conversations()
            .into_iter()
            .any(|c| c.id == thread_id && c.conv_type == "oa");
        if is_oa_thread {
            let _ = ctx.request_old_oa_messages();
        }
        return Ok(false);
    }
    sync_group_history_once(ctx, thread_id, limit).await
}

pub(crate) async fn sync_group_history_once(
    ctx: &EngineContext,
    thread_id: &str,
    limit: u32,
) -> Result<bool, String> {
    let _ = ctx.session_parts()?;
    Ok(sync_group_history_catchup(ctx, thread_id, limit)
        .await
        .unwrap_or(false))
}

pub(crate) async fn sync_group_history_catchup(
    ctx: &EngineContext,
    thread_id: &str,
    limit: u32,
) -> Option<bool> {
    let limit = limit.clamp(1, 200);
    let parts = ctx.session_parts().ok()?;
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let mut proto_ctx = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let secret = parts.secret;
    let cookies = parts.cookies;

    let fetch_count = limit.clamp(40, 100);
    let group_host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        &group_host,
        "/api/group/history",
        &json!({"grid": thread_id, "count": fetch_count}),
        Some(&cookies),
    )
    .await
    .ok()?;
    if !ctx.check_session_guard(&guard) {
        return None;
    }
    let msgs_arr = v
        .pointer("/data/groupMsgs")
        .or_else(|| v.get("groupMsgs"))
        .or_else(|| v.pointer("/data/msgs"))
        .or_else(|| v.get("msgs"))
        .and_then(|x| x.as_array())?
        .clone();

    let ctx_bg = ctx.clone();
    let guard_bg = guard.clone();
    let tid_bg = thread_id.to_string();
    let my_uid = proto_ctx.uid.clone().unwrap_or_default();
    let (touched_init, had_unresolved_sender) = tokio::task::spawn_blocking(move || {
        ingest_group_history_blocking(&ctx_bg, &guard_bg, &tid_bg, &my_uid, &msgs_arr)
    })
    .await
    .ok()
    .flatten()?;

    let mut touched = touched_init;
    if had_unresolved_sender
        && ctx.check_session_guard(&guard)
        && resolve_unknown_senders(ctx, Some(thread_id), 80).await > 0
    {
        touched = true;
    }
    ctx.check_session_guard(&guard).then_some(touched)
}

pub(crate) fn ingest_group_history_blocking(
    ctx_bg: &EngineContext,
    guard_bg: &crate::context::SessionGuard,
    tid_bg: &str,
    my_uid: &str,
    msgs_arr: &[Value],
) -> Option<(bool, bool)> {
    if !ctx_bg.check_session_guard(guard_bg) {
        return None;
    }
    let known_names = ctx_bg.db.user_names();
    let val_id = |obj: &Value, key: &str| -> String {
        match obj.get(key) {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        }
    };
    let mut touched = false;
    let mut had_unresolved = false;
    let mut newest: Option<(i64, String, String, String, String)> = None;
    let mut user_ops: Vec<FriendIdentityEntry> = Vec::new();
    for m in msgs_arr {
        if !ctx_bg.check_session_guard(guard_bg) {
            return None;
        }
        let ts = m
            .get("ts")
            .and_then(|x| x.as_str())
            .and_then(|s| s.parse::<i64>().ok())
            .or_else(|| m.get("ts").and_then(|x| x.as_i64()))
            .unwrap_or(0);
        if ts <= 0 {
            continue;
        }
        let uid_from = val_id(m, "uidFrom");
        let mine = uid_from == "0" || (!uid_from.is_empty() && uid_from == my_uid);
        let mtype = m.get("msgType").and_then(|x| x.as_str()).unwrap_or("");
        let content_value = m.get("content").cloned().unwrap_or(Value::Null);
        let mentions_val = extract_mentions_from_msg(m);
        let content = embed_meta_in_content_typed(
            mtype,
            m.get("content"),
            m.get("quote"),
            m.get("propertyExt"),
            mentions_val.as_ref(),
        );
        let text = match group_history_text(mtype, &content_value) {
            Some(text) => text,
            None => {
                let ids = deleted_ids_from_content(&content);
                if !ids.is_empty() {
                    ctx_bg.db.delete_messages_in_thread(tid_bg, &ids);
                    touched = true;
                }
                continue;
            }
        };
        let raw_sender = m.get("dName").and_then(|x| x.as_str()).unwrap_or("");
        if !raw_sender.is_empty() && !uid_from.is_empty() && uid_from != "0" {
            user_ops.push(FriendIdentityEntry {
                uid: uid_from.clone(),
                name: raw_sender.to_string(),
                avatar: String::new(),
                mode: FriendConvMode::None,
            });
        }
        let sender = if mine {
            String::new()
        } else if !raw_sender.is_empty() {
            raw_sender.to_string()
        } else if let Some(known) = known_names.get(&uid_from).filter(|s| !s.trim().is_empty()) {
            known.clone()
        } else if !uid_from.is_empty() && uid_from != "0" {
            had_unresolved = true;
            uid_from.clone()
        } else {
            String::new()
        };
        let mid = val_id(m, "msgId");
        let cid = val_id(m, "cliMsgId");
        let mid_opt = (!mid.is_empty()).then_some(mid.as_str());
        let cid_opt = (!cid.is_empty()).then_some(cid.as_str());
        if ctx_bg.db.is_message_deleted(tid_bg, mid_opt, cid_opt, ts)
            || ctx_bg
                .db
                .is_message_trashed_or_hidden(tid_bg, mid_opt, cid_opt, ts)
        {
            continue;
        }
        if mtype == "chat.undo" {
            let ids = recalled_ids_from_content(&content);
            let expected_dir = if mine { Some("me") } else { Some("them") };
            let expected_uid = if mine {
                (!my_uid.is_empty()).then_some(my_uid)
            } else if !uid_from.is_empty() && uid_from != "0" {
                Some(uid_from.as_str())
            } else {
                None
            };
            let can_recall = expected_uid.is_some() || expected_dir == Some("them");
            if !ids.is_empty()
                && can_recall
                && ctx_bg
                    .db
                    .recall_messages_in_thread(tid_bg, &ids, expected_uid, expected_dir)
                    > 0
            {
                touched = true;
                if newest.as_ref().map(|n| ts > n.0).unwrap_or(true) {
                    newest = Some((
                        ts,
                        "Tin nhắn đã được thu hồi".to_string(),
                        "chat.undo".to_string(),
                        mid,
                        cid,
                    ));
                }
                continue;
            }
        }
        let sender_uid = if mine {
            my_uid.to_string()
        } else {
            uid_from.clone()
        };
        let inserted = ctx_bg.db.cache_message(&CacheMessage {
            thread_id: tid_bg,
            direction: if mine { "me" } else { "them" },
            sender: &sender,
            sender_uid: &sender_uid,
            text: &text,
            ts,
            msg_id: mid_opt,
            cli_msg_id: cid_opt,
            msg_type: mtype,
            content: &content,
        });
        if inserted {
            touched = true;
            let cap_id = if !mid.is_empty() {
                mid.clone()
            } else {
                cid.clone()
            };
            enqueue_anti_recall_capture(
                ctx_bg,
                CaptureJob {
                    thread_id: tid_bg.to_string(),
                    msg_id: cap_id,
                    msg_type: mtype.to_string(),
                    content_json: content.clone(),
                    pin_immediately: false,
                },
            );
        }
        if mtype != "chat.delete" && newest.as_ref().map(|n| ts > n.0).unwrap_or(true) {
            let already_recalled =
                !inserted && ctx_bg.db.is_message_recalled(tid_bg, mid_opt, cid_opt);
            let (eff_label, eff_type) = if already_recalled {
                (
                    "Tin nhắn đã được thu hồi".to_string(),
                    "chat.undo".to_string(),
                )
            } else if zalo_content::text::is_e2ee_ciphertext(&text) {
                (
                    zalo_content::text::E2EE_PLACEHOLDER_VI.to_string(),
                    mtype.to_string(),
                )
            } else {
                (text.chars().take(120).collect(), mtype.to_string())
            };
            newest = Some((ts, eff_label, eff_type, mid, cid));
        }
    }
    if !user_ops.is_empty() && ctx_bg.check_session_guard(guard_bg) {
        ctx_bg.db.batch_persist_friend_identities(None, &user_ops);
    }
    if let Some((ts, label, mtype, mid, cid)) = newest
        && ctx_bg.check_session_guard(guard_bg)
    {
        ctx_bg.db.update_conversation_last(ConversationLastUpdate {
            id: tid_bg,
            conv_type: "group",
            text: &label,
            msg_type: &mtype,
            ts,
            msg_id: &mid,
            cli_msg_id: &cid,
        });
    }
    Some((touched, had_unresolved))
}
