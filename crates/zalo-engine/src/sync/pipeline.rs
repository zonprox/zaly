//! Multi-session sync pipeline: batch worker, watchdog, chunk dispatch, and round completion.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::mpsc;
use zalo_domain::i18n::t;
use zalo_protocol::sync::{
    self as core_sync,
    proto::{self, Conversation},
};

use crate::context::{EngineContext, SessionGuard};
use crate::social::resolve::{
    decrypt_global_ids, group_infos_bulk, looks_like_global_id, user_profiles_bulk,
};

use super::decrypt::{
    MAX_SYNC_BLOB_BYTES, cap_recent_conversations, decrypt_blob_chunks, normalize_partition,
    record_decode_failed_batch, split_chunk_ranges,
};
use super::manager::{
    Friend, IDLE_TIMEOUT_CONFIRM_SECS, IDLE_TIMEOUT_MOBILE_IDLE_SECS, IDLE_TIMEOUT_PREPARING_SECS,
    IDLE_TIMEOUT_SECS, MAX_DEFERRED_BATCHES, MAX_SYNC_CONVS, MAX_TOTAL_SYNC_CONVS,
    MAX_WAKEUPS_PER_SYNC_ID, SYNC_PEER_IDENTITY_SETTING, SyncManager, WAKEUP_INTERVAL_SECS,
    emit_throttled, slog, slog_error, touch,
};
use super::persist::{PreparedPartition, prepare_partition_batch, resolve_conversation};
use super::pipeline_messages::{
    on_message_session_finished, reprepare_stalled_sessions, start_message_pipeline,
};
use super::ws_controls::{
    complete_synced_so_far_for_run, fail_for_run, try_retry_sync_type_zero_for_run,
};

pub(crate) fn is_run_active(
    ctx: &EngineContext,
    mgr: &SyncManager,
    expected_gen: u64,
    guard: &SessionGuard,
) -> bool {
    !mgr.is_cancelled()
        && ctx.check_session_guard(guard)
        && mgr
            .lock()
            .map(|st| st.running && st.run_gen == expected_gen)
            .unwrap_or(false)
}

pub(crate) fn mark_batch(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    batch: &core_sync::UploadBatch,
    expected_gen: u64,
) {
    if let Ok(mut st) = mgr.lock() {
        if !st.running || st.run_gen != expected_gen {
            return;
        }
        if let Some(sess) = st.sessions.get_mut(&batch.sync_id) {
            sess.round_seen.insert(batch.idx);
            sess.last_activity = Instant::now();
            if batch.is_last {
                sess.round_last = Some(batch.idx);
            }
        } else {
            st.round_seen.insert(batch.idx);
            if batch.is_last {
                st.round_last = Some(batch.idx);
            }
        }
        touch(&mut st);
        emit_throttled(ctx, &mut st);
    }
}

#[cfg(test)]
pub(crate) async fn maybe_finish_round(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    sid: &str,
) -> Result<(), String> {
    let expected_gen = mgr.lock()?.run_gen;
    let guard = ctx.session_guard();
    maybe_finish_round_for_run(ctx, mgr, sid, expected_gen, &guard).await
}

pub(crate) async fn maybe_finish_round_for_run(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    sid: &str,
    expected_gen: u64,
    guard: &SessionGuard,
) -> Result<(), String> {
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return Ok(());
    }
    let (phase, ready, conv_sid) = {
        let st = mgr.lock()?;
        if !st.running || st.run_gen != expected_gen {
            return Ok(());
        }
        if st.phase == "conversation" {
            let ready = st
                .round_last
                .map(|last| (0..=last).all(|i| st.round_seen.contains(&i)))
                .unwrap_or(false);
            (st.phase.clone(), ready, st.sync_id.clone())
        } else if st.phase == "message" {
            let ready = st
                .sessions
                .get(sid)
                .map(|s| {
                    !s.done
                        && s.round_last
                            .map(|last| (0..=last).all(|i| s.round_seen.contains(&i)))
                            .unwrap_or(false)
                })
                .unwrap_or(false);
            (st.phase.clone(), ready, sid.to_string())
        } else {
            (st.phase.clone(), false, String::new())
        }
    };
    if !ready {
        return Ok(());
    }
    if phase == "conversation" {
        if !is_run_active(ctx, mgr, expected_gen, guard) {
            return Ok(());
        }
        let body = core_sync::release_body(&conv_sid, "req_sync_conv_done");
        if ctx
            .ws_send(core_sync::CMD_SYNC_RELEASE, 0, &body.to_string())
            .is_ok()
        {
            super::ws_controls::remove_active_sync_id(ctx, &conv_sid);
        }
        let (raw_len, capped_len, full_mode) = {
            let mut st = mgr.lock()?;
            if !st.running || st.run_gen != expected_gen {
                return Ok(());
            }
            let before = st.convs.len();
            let fm = st.full_mode;
            cap_recent_conversations(&mut st.convs, MAX_SYNC_CONVS, fm);
            (before, st.convs.len(), fm)
        };
        slog(
            ctx,
            format!("CONVERSATION DONE convs={raw_len} capped={capped_len} full_mode={full_mode}"),
        );
        start_message_pipeline(ctx, mgr, expected_gen, guard).await?;
    } else if phase == "message" {
        on_message_session_finished(ctx, mgr, sid, expected_gen, guard).await?;
    }
    Ok(())
}

pub(crate) fn is_active_sync_id(st: &super::manager::Inner, sid: &str) -> bool {
    if sid.is_empty() {
        return false;
    }
    if st.phase == "conversation" {
        st.sync_id == sid
    } else {
        st.sessions.get(sid).is_some_and(|s| !s.done)
    }
}

pub(crate) fn has_record_for(st: &super::manager::Inner, sid: &str) -> bool {
    if let Some(sess) = st.sessions.get(sid) {
        sess.record.is_some()
    } else {
        st.record.is_some()
    }
}

pub(crate) fn already_seen_for(st: &super::manager::Inner, sid: &str, idx: i64) -> bool {
    if let Some(sess) = st.sessions.get(sid) {
        sess.round_seen.contains(&idx)
    } else {
        st.round_seen.contains(&idx)
    }
}

pub(crate) async fn worker(
    ctx: EngineContext,
    mgr: Arc<SyncManager>,
    mut rx: mpsc::Receiver<core_sync::UploadBatch>,
    expected_gen: u64,
    guard: SessionGuard,
) {
    let mut deferred: Vec<(core_sync::UploadBatch, Instant)> = Vec::new();
    loop {
        if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
            return;
        }
        let ready_idx = mgr.lock().ok().and_then(|st| {
            if !st.running || st.run_gen != expected_gen {
                return None;
            }
            deferred.retain(|(b, _)| is_active_sync_id(&st, &b.sync_id));
            deferred
                .iter()
                .position(|(b, _)| has_record_for(&st, &b.sync_id))
        });
        if let Some(pos) = ready_idx {
            let batch = deferred.remove(pos).0;
            slog(
                &ctx,
                format!(
                    "RETRY deferred batch sid={} idx={}",
                    batch.sync_id, batch.idx
                ),
            );
            if let Err(e) = process_batch(&ctx, &mgr, batch.clone(), expected_gen, &guard).await {
                if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
                    return;
                }
                if try_retry_sync_type_zero_for_run(
                    &ctx,
                    expected_gen,
                    &guard,
                    &format!("deferred_batch_err: {e}"),
                ) {
                    continue;
                }
                fail_for_run(&ctx, expected_gen, &guard, &e);
                return;
            }
            if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
                return;
            }
            mark_batch(&ctx, &mgr, &batch, expected_gen);
            if let Err(e) =
                maybe_finish_round_for_run(&ctx, &mgr, &batch.sync_id, expected_gen, &guard).await
            {
                fail_for_run(&ctx, expected_gen, &guard, &e);
                return;
            }
            continue;
        }
        match tokio::time::timeout(Duration::from_secs(2), rx.recv()).await {
            Ok(Some(batch)) => {
                if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
                    return;
                }
                let (valid, seen, have_record) = mgr
                    .lock()
                    .map(|s| {
                        if !s.running || s.run_gen != expected_gen {
                            return (false, false, false);
                        }
                        (
                            is_active_sync_id(&s, &batch.sync_id),
                            already_seen_for(&s, &batch.sync_id, batch.idx),
                            has_record_for(&s, &batch.sync_id),
                        )
                    })
                    .unwrap_or((false, false, false));
                if !valid {
                    slog(&ctx, format!("SKIP stale batch sync_id={}", batch.sync_id));
                    continue;
                }
                if seen {
                    slog(
                        &ctx,
                        format!(
                            "SKIP duplicate batch sid={} idx={}",
                            batch.sync_id, batch.idx
                        ),
                    );
                    continue;
                }
                let need_record = batch.batch_type == core_sync::BATCH_MESSAGE && !have_record;
                if need_record {
                    if deferred
                        .iter()
                        .any(|(b, _)| b.sync_id == batch.sync_id && b.idx == batch.idx)
                    {
                        continue;
                    }
                    if deferred.len() >= MAX_DEFERRED_BATCHES {
                        fail_for_run(
                            &ctx,
                            expected_gen,
                            &guard,
                            t(
                                ctx.lang(),
                                "Quá nhiều gói tin nhắn chờ metadata — thử lại.",
                                "Too many message batches waiting for metadata — please retry.",
                            ),
                        );
                        return;
                    }
                    slog(
                        &ctx,
                        format!(
                            "DEFER message batch sid={} idx={} (missing metadata)",
                            batch.sync_id, batch.idx
                        ),
                    );
                    deferred.push((batch, Instant::now()));
                } else {
                    if let Err(e) =
                        process_batch(&ctx, &mgr, batch.clone(), expected_gen, &guard).await
                    {
                        if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
                            return;
                        }
                        if try_retry_sync_type_zero_for_run(
                            &ctx,
                            expected_gen,
                            &guard,
                            &format!("batch_err: {e}"),
                        ) {
                            continue;
                        }
                        fail_for_run(&ctx, expected_gen, &guard, &e);
                        return;
                    }
                    if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
                        return;
                    }
                    mark_batch(&ctx, &mgr, &batch, expected_gen);
                    if let Err(e) =
                        maybe_finish_round_for_run(&ctx, &mgr, &batch.sync_id, expected_gen, &guard)
                            .await
                    {
                        fail_for_run(&ctx, expected_gen, &guard, &e);
                        return;
                    }
                }
            }
            Ok(None) => return,
            Err(_) => {}
        }
        if let Some((_, queued_at)) = deferred.first()
            && queued_at.elapsed() > Duration::from_secs(30)
        {
            fail_for_run(
                &ctx,
                expected_gen,
                &guard,
                t(
                    ctx.lang(),
                    "Không nhận được metadata của phiên đồng bộ — thử lại.",
                    "Did not receive sync session metadata — please retry.",
                ),
            );
            return;
        }
        if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
            return;
        }
    }
}

pub(crate) async fn watchdog(
    ctx: EngineContext,
    mgr: Arc<SyncManager>,
    expected_gen: u64,
    guard: SessionGuard,
) {
    let mut tracked_sid = String::new();
    let mut tracked_batches: u64 = 0;
    let mut wakeup_count: u32 = 0;
    let mut last_wakeup: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;
        if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
            return;
        }
        let (running, status_code, idle, sid, batches, can_finish_partial) = {
            let Ok(st) = mgr.lock() else { return };
            if !st.running || st.run_gen != expected_gen {
                return;
            }
            let idle = st.last_activity.map(|t| t.elapsed()).unwrap_or_default();
            let active_sid = if st.phase == "message" {
                st.session_order
                    .iter()
                    .find(|s| st.sessions.get(*s).map(|x| !x.done).unwrap_or(false))
                    .cloned()
                    .unwrap_or_else(|| st.sync_id.clone())
            } else {
                st.sync_id.clone()
            };
            (
                st.running,
                st.status_code,
                idle,
                active_sid,
                st.batches,
                st.phase == "message"
                    && st.messages > 0
                    && (st.done_chunks > 0 || st.finished.len() >= 25),
            )
        };
        if !running {
            return;
        }
        if reprepare_stalled_sessions(&ctx, &mgr, expected_gen, &guard).await {
            tracked_sid.clear();
            wakeup_count = 0;
            last_wakeup = None;
            continue;
        }
        if !is_run_active(&ctx, &mgr, expected_gen, &guard) {
            return;
        }
        if can_finish_partial && idle.as_secs() >= 75 {
            complete_synced_so_far_for_run(&ctx, expected_gen, &guard, "tail_chunk_idle");
            return;
        }
        if sid != tracked_sid || batches != tracked_batches {
            tracked_sid = sid.clone();
            tracked_batches = batches;
            wakeup_count = 0;
            last_wakeup = None;
        }
        let wakeup_due = last_wakeup
            .map(|t| t.elapsed() >= Duration::from_secs(WAKEUP_INTERVAL_SECS))
            .unwrap_or(true);
        if (status_code == 2 || idle.as_secs() >= WAKEUP_INTERVAL_SECS)
            && status_code != 3
            && !sid.is_empty()
            && wakeup_count < MAX_WAKEUPS_PER_SYNC_ID
            && wakeup_due
        {
            wakeup_count += 1;
            last_wakeup = Some(Instant::now());
            let req_id = format!("req_sync_wakeup_{wakeup_count}");
            let body = core_sync::wakeup_body(&sid, &req_id);
            let _ = ctx.ws_send(core_sync::CMD_SYNC_WAKEUP, 0, &body.to_string());
            slog(
                &ctx,
                format!(
                    "SEND mobile wakeup (0x0250) #{wakeup_count}/{MAX_WAKEUPS_PER_SYNC_ID} sid={sid} idle={}s status={status_code}",
                    idle.as_secs()
                ),
            );
        }
        let limit = match status_code {
            3 => IDLE_TIMEOUT_CONFIRM_SECS,
            4 => IDLE_TIMEOUT_PREPARING_SECS,
            2 => IDLE_TIMEOUT_MOBILE_IDLE_SECS,
            _ => IDLE_TIMEOUT_SECS,
        };
        if idle.as_secs() > limit {
            if try_retry_sync_type_zero_for_run(&ctx, expected_gen, &guard, "timeout") {
                tracked_sid.clear();
                wakeup_count = 0;
                last_wakeup = None;
                continue;
            }
            persist_unfinished_partitions_on_timeout(&ctx, &mgr, expected_gen, limit);
            fail_for_run(
                &ctx,
                expected_gen,
                &guard,
                t(
                    ctx.lang(),
                    "Điện thoại không phản hồi (ứng dụng Zalo trên điện thoại có thể đã bị đóng). Thử lại.",
                    "Phone did not respond (Zalo app on phone may have been closed). Please retry.",
                ),
            );
            return;
        }
    }
}

fn persist_unfinished_partitions_on_timeout(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    expected_gen: u64,
    limit_secs: u64,
) {
    let unfinished: Vec<(String, i64)> = {
        let Ok(mut st) = mgr.lock() else {
            return;
        };
        if !st.running || st.run_gen != expected_gen || st.phase != "message" {
            return;
        }
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for sid in &st.session_order {
            if let Some(sess) = st.sessions.get(sid)
                && !sess.done
            {
                for q in &sess.queries {
                    let key = normalize_partition(&q.partition);
                    if !key.is_empty()
                        && key != "0"
                        && !st.finished.contains(&key)
                        && seen.insert(key.clone())
                    {
                        out.push((key, q.from));
                    }
                }
            }
        }
        for chunk in &st.pending_chunks {
            for q in chunk {
                let key = normalize_partition(&q.partition);
                if !key.is_empty()
                    && key != "0"
                    && !st.finished.contains(&key)
                    && seen.insert(key.clone())
                {
                    out.push((key, q.from));
                }
            }
        }
        for (key, _) in &out {
            st.decode_failed_partitions.insert(key.clone());
        }
        out
    };
    for (key, from_ts) in unfinished {
        ctx.db.upsert_sync_failed_partition(&key, from_ts, -1);
        slog_error(
            ctx,
            format!("TIMEOUT after {limit_secs}s partition={key} from_ts={from_ts}"),
        );
    }
}

async fn process_batch(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    batch: core_sync::UploadBatch,
    expected_gen: u64,
    guard: &SessionGuard,
) -> Result<(), String> {
    if batch.err != 0 {
        return Err(format!("server error {}", batch.err));
    }
    if batch.msg_url.is_empty() {
        return Ok(());
    }
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return Ok(());
    }
    if !zalo_protocol::http::endpoints::is_trusted_zalo_service_host(&batch.msg_url) {
        return Err("sync download: blocked untrusted or non-HTTPS msgUrl".into());
    }
    let uid_0 = guard.uid.clone().unwrap_or_default();

    let blob = core_sync::download(&batch.msg_url)
        .await
        .map_err(|e| e.to_string())?;
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return Ok(());
    }
    if blob.len() > MAX_SYNC_BLOB_BYTES {
        return Err(format!(
            "sync blob exceeds 64 MiB safety limit ({} B)",
            blob.len()
        ));
    }
    let chunk_ranges = split_chunk_ranges(&blob);
    slog(
        ctx,
        format!(
            "DOWNLOAD bytes={} chunks={}",
            blob.len(),
            chunk_ranges.len()
        ),
    );

    let (phase, ik, ek, record, expected_peer_identity, gmap, me_global) = {
        let st = mgr.lock()?;
        if !st.running || st.run_gen != expected_gen {
            return Ok(());
        }
        let (ek_opt, rec_opt) = if let Some(sess) = st.sessions.get(&batch.sync_id) {
            (Some(sess.ek.clone()), sess.record.clone())
        } else {
            (st.ek.clone(), st.record.clone())
        };
        (
            st.phase.clone(),
            st.ik.clone().ok_or("missing ik")?,
            ek_opt.ok_or("missing ek")?,
            rec_opt,
            st.peer_identity.clone(),
            st.gmap.clone(),
            st.me_global.clone(),
        )
    };

    let ik_pub = ik.public_key.clone();
    let ik_priv = ik.private_key.clone();
    let ek_priv = ek.private_key.clone();
    let batch_type = batch.batch_type;
    let dec = tokio::task::spawn_blocking(move || {
        decrypt_blob_chunks(
            blob,
            &chunk_ranges,
            batch_type,
            &ik_pub,
            &ik_priv,
            &ek_priv,
            record,
            expected_peer_identity.as_deref(),
        )
    })
    .await
    .map_err(|e| e.to_string())?;

    let super::decrypt::DecryptedBlobChunks {
        record: new_record,
        peer_identity: verified_peer_identity,
        plains,
    } = match dec {
        Ok(chunk_res) => chunk_res,
        Err(e) => {
            if phase == "message" && is_run_active(ctx, mgr, expected_gen, guard) {
                record_decode_failed_batch(ctx, mgr, &batch, -2, &e);
            }
            return Err(e);
        }
    };
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return Ok(());
    }
    if let Some(peer_pk) = verified_peer_identity {
        let mut persist_pin = false;
        if let Ok(mut st) = mgr.lock() {
            if !st.running || st.run_gen != expected_gen {
                return Ok(());
            }
            if let Some(ref existing) = st.peer_identity {
                if existing.as_slice() != peer_pk.as_slice() {
                    return Err("sync peer identity mismatch: unexpected linked device key".into());
                }
            } else {
                st.peer_identity = Some(peer_pk.clone());
                persist_pin = true;
            }
        }
        if persist_pin && ctx.check_session_guard(guard) {
            ctx.db
                .set_setting(SYNC_PEER_IDENTITY_SETTING, &core_sync::b64(&peer_pk));
        }
    }
    if let Some(rec) = new_record
        && let Ok(mut st) = mgr.lock()
    {
        if !st.running || st.run_gen != expected_gen {
            return Ok(());
        }
        if let Some(sess) = st.sessions.get_mut(&batch.sync_id) {
            sess.record = Some(rec);
        } else {
            st.record = Some(rec);
        }
    }

    let mut saved: u64 = 0;
    let mut new_convs: Vec<Conversation> = Vec::new();
    let me_uid = uid_0;
    if phase == "conversation" {
        for plain in &plains {
            if let Ok(chunk) = proto::parse_conversation_chunk(plain) {
                for c in chunk.conversations {
                    if !c.conv_id.is_empty() {
                        new_convs.push(c);
                    }
                }
            }
        }
    } else {
        let mut prepared: Vec<PreparedPartition> = Vec::new();
        let mut had_proto_decode_error = false;
        for plain in &plains {
            match proto::parse_message_chunk(plain) {
                Ok(chunk) => {
                    for part in chunk.partitions {
                        let msg_len = part.messages.len();
                        let min_ts = part.messages.iter().map(|m| m.timestamp as i64).min();
                        let max_ts = part.messages.iter().map(|m| m.timestamp as i64).max();
                        if let Some((thread, rows, conv_upd)) =
                            prepare_partition_batch(&part, &gmap, &me_global, &me_uid)
                        {
                            prepared
                                .push((part.id, thread, msg_len, min_ts, max_ts, rows, conv_upd));
                        }
                    }
                }
                Err(e) => {
                    had_proto_decode_error = true;
                    slog(
                        ctx,
                        format!(
                            "PROTO DECODE ERR sid={} idx={}: {e}",
                            batch.sync_id, batch.idx
                        ),
                    );
                }
            }
        }
        if had_proto_decode_error && is_run_active(ctx, mgr, expected_gen, guard) {
            record_decode_failed_batch(ctx, mgr, &batch, -3, "proto_parse_error");
        }
        if !prepared.is_empty() {
            let db = ctx.db.clone();
            let ctx_chk = ctx.clone();
            let guard_chk = guard.clone();
            let mgr_chk = Arc::clone(mgr);
            let results = tokio::task::spawn_blocking(move || {
                let mut out = Vec::with_capacity(prepared.len());
                for (part_id, thread, msg_len, min_ts, max_ts, rows, conv_upd) in prepared {
                    if !is_run_active(&ctx_chk, &mgr_chk, expected_gen, &guard_chk) {
                        break;
                    }
                    let n = db.save_sync_partition_batch_for_gen(
                        &thread,
                        &rows,
                        conv_upd.as_ref(),
                        guard_chk.db_gen,
                    );
                    let pkey = normalize_partition(&part_id);
                    db.upsert_sync_watermark_for_gen(
                        &pkey,
                        &thread,
                        min_ts.unwrap_or(0),
                        max_ts.unwrap_or(0),
                        false,
                        guard_chk.db_gen,
                    );
                    out.push((part_id, msg_len, min_ts, max_ts, n));
                }
                out
            })
            .await
            .map_err(|e| e.to_string())?;

            if !is_run_active(ctx, mgr, expected_gen, guard) {
                return Ok(());
            }

            let mut stats_updates = Vec::with_capacity(results.len());
            for (part_id, msg_len, min_ts, max_ts, n) in results {
                saved += n;
                let key = normalize_partition(&part_id);
                stats_updates.push((key, msg_len as u64, min_ts, max_ts));
                slog(
                    ctx,
                    format!("PART partition={part_id} msgs={msg_len} saved={n}"),
                );
            }
            if let Ok(mut st) = mgr.lock() {
                if !st.running || st.run_gen != expected_gen {
                    return Ok(());
                }
                for (key, cnt, min_ts, max_ts) in stats_updates {
                    if let Some(first) = min_ts {
                        let cur = st.oldest.get(&key).copied().unwrap_or(i64::MAX);
                        st.oldest.insert(key.clone(), cur.min(first));
                    }
                    if let Some(sess) = st.sessions.get_mut(&batch.sync_id) {
                        if let Some(last) = max_ts {
                            let cur = sess.newest_ts.get(&key).copied().unwrap_or(0);
                            sess.newest_ts.insert(key.clone(), cur.max(last));
                        }
                        let c = sess.counts.entry(key).or_insert(0);
                        *c += cnt;
                    } else {
                        let c = st.counts.entry(key).or_insert(0);
                        *c += cnt;
                    }
                }
            }
        }
    }

    let mut gmap = gmap;
    if phase == "conversation" && !new_convs.is_empty() {
        let mut unknown_user_gids: Vec<String> = Vec::new();
        let mut unknown_group_gids: Vec<String> = Vec::new();
        let mut unknown_user_seen = std::collections::HashSet::new();
        let mut unknown_group_seen = std::collections::HashSet::new();
        for c in &new_convs {
            let raw = c.conv_id.trim();
            let is_group_conv = raw.starts_with("group/") || c.conv_type == 2;
            let gid = normalize_partition(raw);
            if !looks_like_global_id(&gid) || gid == me_global || gmap.contains_key(&gid) {
                continue;
            }
            if is_group_conv {
                if unknown_group_seen.insert(gid.clone()) {
                    unknown_group_gids.push(gid);
                }
            } else if unknown_user_seen.insert(gid.clone()) {
                unknown_user_gids.push(gid);
            }
        }
        if !unknown_group_gids.is_empty() {
            let dec = decrypt_global_ids(ctx, &unknown_group_gids).await;
            if !is_run_active(ctx, mgr, expected_gen, guard) {
                return Ok(());
            }
            if !dec.is_empty() {
                let grids: Vec<String> = dec.values().cloned().collect();
                ctx.db.merge_group_ids(&grids);
                let infos = group_infos_bulk(ctx, &grids).await;
                if !is_run_active(ctx, mgr, expected_gen, guard) {
                    return Ok(());
                }
                let info_map: HashMap<String, String> =
                    infos.into_iter().map(|g| (g.id, g.name)).collect();
                let mut added_pairs = Vec::new();
                for (gid, grid) in dec {
                    let name = info_map.get(&grid).cloned().unwrap_or_default();
                    added_pairs.push((gid.clone(), grid.clone(), name.clone()));
                    gmap.insert(gid, Friend { uid: grid, name });
                }
                if let Ok(mut st) = mgr.lock() {
                    if !st.running || st.run_gen != expected_gen {
                        return Ok(());
                    }
                    for (gid, grid, name) in &added_pairs {
                        st.gmap.insert(
                            gid.clone(),
                            Friend {
                                uid: grid.clone(),
                                name: name.clone(),
                            },
                        );
                    }
                }
                ctx.db.migrate_global_ids(&added_pairs, &me_global);
            }
        }
        if !unknown_user_gids.is_empty() {
            let dec = decrypt_global_ids(ctx, &unknown_user_gids).await;
            if !is_run_active(ctx, mgr, expected_gen, guard) {
                return Ok(());
            }
            if !dec.is_empty() {
                let uids: Vec<String> =
                    dec.values().filter(|u| !ctx.is_group(u)).cloned().collect();
                let profs = user_profiles_bulk(ctx, &uids).await;
                if !is_run_active(ctx, mgr, expected_gen, guard) {
                    return Ok(());
                }
                let mut added_pairs = Vec::new();
                for (gid, uid) in dec {
                    let (name, is_oa, avatar) = profs
                        .get(&uid)
                        .map(|p| (p.name.clone(), p.oa, p.avatar.clone()))
                        .unwrap_or_default();
                    if is_oa && !ctx.is_group(&uid) {
                        ctx.db.remember_conversation(&uid, &name, &avatar, "oa");
                    }
                    added_pairs.push((gid.clone(), uid.clone(), name.clone()));
                    gmap.insert(gid, Friend { uid, name });
                }
                if let Ok(mut st) = mgr.lock() {
                    if !st.running || st.run_gen != expected_gen {
                        return Ok(());
                    }
                    for (gid, uid, name) in &added_pairs {
                        st.gmap.insert(
                            gid.clone(),
                            Friend {
                                uid: uid.clone(),
                                name: name.clone(),
                            },
                        );
                    }
                }
                ctx.db.migrate_global_ids(&added_pairs, &me_global);
            }
        }
        if !is_run_active(ctx, mgr, expected_gen, guard) {
            return Ok(());
        }
        for c in &new_convs {
            let (id, ctype, name) =
                resolve_conversation(&c.conv_id, c.conv_type, &gmap, &me_global, &me_uid);
            if id.is_empty() || id == "0" {
                continue;
            }
            if !name.is_empty() {
                ctx.db.remember_user(&id, &name);
            }
            if ctype == "group" && !looks_like_global_id(&id) {
                ctx.db.merge_group_ids(std::slice::from_ref(&id));
            }
        }
    }
    {
        let mut st = mgr.lock()?;
        if !st.running || st.run_gen != expected_gen {
            return Ok(());
        }
        for c in new_convs {
            if st.convs.len() >= MAX_TOTAL_SYNC_CONVS {
                break;
            }
            if st.conv_ids_seen.insert(c.conv_id.clone()) {
                st.convs.push(c);
            }
        }
        st.batches += 1;
        st.messages += saved;
        touch(&mut st);
        emit_throttled(ctx, &mut st);
    }

    Ok(())
}
