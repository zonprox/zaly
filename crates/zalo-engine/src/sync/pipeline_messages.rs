//! Message phase orchestration: chunk scheduling, stall re-preparation, and session completion.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::Lang;
use zalo_protocol::sync as core_sync;

use super::decrypt::{
    MessageRequestSpec, build_capped_message_request, build_queries_with_recovery,
    mark_round_finished, normalize_partition,
};
use super::manager::{
    FIRST_CHUNK_CONVS, FIRST_CHUNK_PRIORITY, MAX_OPEN_MESSAGE_SIDS, MAX_SYNC_CONVS,
    MAX_SYNC_REQ_BYTES, MsgSession, SINGLE_MESSAGE_ROUND, SyncManager, collect_unreleased_sids,
    device_name, emit, new_keypair, slog, touch,
};
use super::pipeline::is_run_active;
use super::ws_controls::{
    SyncRpcArgs, add_active_sync_id, clear_active_sync_id, complete_synced_so_far_for_run,
    release_sids_list_for_guard, remove_active_sync_id, ws_send_sync_rpc_for_run,
    ws_send_with_reconnect_for_run,
};
use crate::context::{EngineContext, SessionGuard};
use crate::social::resolve::resolve_unknown_senders;

pub(crate) async fn start_message_pipeline(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    expected_gen: u64,
    guard: &SessionGuard,
) -> Result<(), String> {
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return Ok(());
    }
    let (chunks, skipped_cnt, delta_cnt, full_cnt, total_convs) = {
        let mut st = mgr.lock()?;
        if !st.running || st.run_gen != expected_gen {
            return Ok(());
        }
        let cap = if SINGLE_MESSAGE_ROUND {
            FIRST_CHUNK_CONVS
        } else if st.full_mode {
            usize::MAX
        } else {
            MAX_SYNC_CONVS
        };
        let (all, skipped_keys, delta_cnt) = build_queries_with_recovery(
            &st.convs,
            &st.oldest,
            &st.finished,
            &st.watermarks,
            &st.sync_gaps,
            &st.failed_partitions,
            cap,
        );
        let skipped_cnt = skipped_keys.len();
        for k in skipped_keys {
            st.finished.insert(k);
        }
        let full_cnt = all.len().saturating_sub(delta_cnt);
        let step = FIRST_CHUNK_CONVS.max(1);
        let chunks: Vec<Vec<core_sync::SyncQuery>> = all.chunks(step).map(|c| c.to_vec()).collect();
        let total_convs = st.convs.len();
        st.phase = "message".into();
        st.sessions.clear();
        st.session_order.clear();
        st.pending_chunks = VecDeque::from(chunks.clone());
        st.total_chunks = chunks.len() as u32;
        st.done_chunks = 0;
        st.chunk_index = 0;
        st.status_code = 5;
        (chunks, skipped_cnt, delta_cnt, full_cnt, total_convs)
    };
    slog(
        ctx,
        format!(
            "DIFF PLAN total={total_convs} skipped_up_to_date={skipped_cnt} delta={delta_cnt} full={full_cnt} chunks={}",
            chunks.len()
        ),
    );
    if chunks.is_empty() {
        let mut release_all = Vec::new();
        let mut had_decode_failures = false;
        if let Ok(mut st) = mgr.lock() {
            if !st.running || st.run_gen != expected_gen {
                return Ok(());
            }
            had_decode_failures = !st.decode_failed_partitions.is_empty();
            st.running = false;
            st.done = true;
            release_all = collect_unreleased_sids(&mut st);
            st.phase.clear();
            st.status = if skipped_cnt > 0 {
                match ctx.lang() {
                    Lang::Vi => {
                        format!("Dữ liệu đã mới nhất ({skipped_cnt}/{total_convs} hội thoại đã đủ)")
                    }
                    Lang::En => format!(
                        "Already up to date ({skipped_cnt}/{total_convs} conversations synced)"
                    ),
                }
            } else {
                match ctx.lang() {
                    Lang::Vi => format!("Đồng bộ xong: {} tin nhắn", st.messages),
                    Lang::En => format!("Sync finished: {} messages", st.messages),
                }
            };
            st.clear_runtime_buffers();
            emit(ctx, &st);
        }
        if release_sids_list_for_guard(
            ctx,
            guard,
            release_all,
            core_sync::RELEASE_SUCCESS,
            "req_sync_msg_done",
        ) && super::ws_controls::release_orphan_sync_id(ctx)
        {
            clear_active_sync_id(ctx);
        }
        if let Ok(mut q) = mgr.queue.lock() {
            *q = None;
        }
        if ctx.check_session_guard(guard) {
            ctx.db.set_setting("initial_sync_done", "1");
            if !had_decode_failures {
                ctx.db.clear_sync_gaps();
            }
            ctx.db.run_pragma_optimize();
            ctx.db.shrink_memory();
        }
        slog(ctx, "ALL DONE (no queries / up-to-date)");
        return Ok(());
    }
    dispatch_pending_message_chunks(ctx, mgr, expected_gen, guard).await
}

async fn dispatch_pending_message_chunks(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    expected_gen: u64,
    guard: &SessionGuard,
) -> Result<(), String> {
    let mut dispatched = 0usize;
    loop {
        if !is_run_active(ctx, mgr, expected_gen, guard) {
            return Ok(());
        }
        let next_item = {
            let mut st = mgr.lock()?;
            if !st.running || st.run_gen != expected_gen || st.phase != "message" {
                None
            } else {
                let open_unreleased = st.sessions.values().filter(|s| !s.released).count();
                if open_unreleased >= MAX_OPEN_MESSAGE_SIDS {
                    None
                } else if let Some(queries) = st.pending_chunks.pop_front() {
                    let ik = st.ik.clone().ok_or("missing ik")?;
                    let chunk_idx = st.chunk_index;
                    st.chunk_index += 1;
                    st.page += 1;
                    st.ussidx += 1;
                    let tk = if chunk_idx == 0 {
                        st.temp_key.clone()
                    } else {
                        String::new()
                    };
                    Some((ik, chunk_idx, st.ussidx - 1, tk, queries))
                } else {
                    None
                }
            }
        };
        let Some((ik, chunk_idx, ussidx, req_temp_key, raw_queries)) = next_item else {
            break;
        };
        let ek = tokio::task::spawn_blocking(new_keypair)
            .await
            .map_err(|e| e.to_string())??;
        if !is_run_active(ctx, mgr, expected_gen, guard) {
            return Ok(());
        }
        let sync_id = core_sync::random_sync_id();
        let req_id = format!("req_sync_msg_{chunk_idx}");
        let orig_len = raw_queries.len();
        let (queries, body_str) = build_capped_message_request(MessageRequestSpec {
            sync_id: &sync_id,
            ek_pub: &ek.public_key,
            ik_pub: &ik.public_key,
            device: &device_name(),
            priority: FIRST_CHUNK_PRIORITY,
            queries: raw_queries.clone(),
            ussidx,
            req_id: &req_id,
            sync_type: 0,
            temp_key: &req_temp_key,
            max_bytes: MAX_SYNC_REQ_BYTES,
        });
        let overflow: Vec<core_sync::SyncQuery> = if queries.len() < orig_len {
            raw_queries[queries.len()..].to_vec()
        } else {
            Vec::new()
        };
        let mut round_to = HashMap::with_capacity(queries.len());
        for q in &queries {
            round_to.insert(normalize_partition(&q.partition), q.to);
        }
        {
            let mut st = mgr.lock()?;
            if !st.running || st.run_gen != expected_gen {
                return Ok(());
            }
            if !overflow.is_empty() {
                st.pending_chunks.push_front(overflow);
                st.total_chunks += 1;
            }
            st.sync_id = sync_id.clone();
            st.sessions.insert(
                sync_id.clone(),
                MsgSession {
                    chunk_idx,
                    ek,
                    record: None,
                    queries: queries.clone(),
                    round_to,
                    counts: HashMap::new(),
                    newest_ts: HashMap::new(),
                    round_last: None,
                    round_seen: HashSet::new(),
                    done: false,
                    released: false,
                    reprepared: false,
                    status_code: 5,
                    last_activity: Instant::now(),
                },
            );
            st.session_order.push(sync_id.clone());
            st.status = if st.done_chunks == 0 {
                match ctx.lang() {
                    Lang::Vi => format!(
                        "Đang đồng bộ liên tục {} hội thoại (đã gửi {} gói)…",
                        st.convs.len(),
                        st.session_order.len()
                    ),
                    Lang::En => format!(
                        "Syncing {} conversations ({} batches sent)…",
                        st.convs.len(),
                        st.session_order.len()
                    ),
                }
            } else {
                match ctx.lang() {
                    Lang::Vi => format!(
                        "Đang đồng bộ ({}/{} hội thoại · {} tin nhắn)…",
                        st.finished.len(),
                        st.convs.len(),
                        st.messages
                    ),
                    Lang::En => format!(
                        "Syncing ({}/{} conversations · {} messages)…",
                        st.finished.len(),
                        st.convs.len(),
                        st.messages
                    ),
                }
            };
            touch(&mut st);
            emit(ctx, &st);
        }
        slog(
            ctx,
            format!(
                "CHUNK {chunk_idx} PREPARE convs={} bytes={} prio={FIRST_CHUNK_PRIORITY} ussidx={ussidx} sid={sync_id}",
                queries.len(),
                body_str.len()
            ),
        );
        add_active_sync_id(ctx, &sync_id);
        ws_send_sync_rpc_for_run(
            ctx,
            mgr,
            expected_gen,
            guard,
            SyncRpcArgs {
                req_id: &req_id,
                cmd: core_sync::CMD_SYNC_REQUEST,
                sub: 0,
                body: &body_str,
            },
        )
        .await?;
        dispatched += 1;
        if dispatched < MAX_OPEN_MESSAGE_SIDS {
            let has_more = mgr
                .lock()
                .map(|s| s.running && s.run_gen == expected_gen && !s.pending_chunks.is_empty())
                .unwrap_or(false);
            if has_more {
                tokio::time::sleep(Duration::from_millis(60)).await;
            }
        }
    }
    Ok(())
}

pub(crate) async fn reprepare_stalled_sessions(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    expected_gen: u64,
    guard: &SessionGuard,
) -> bool {
    type StalledSession = (String, u32, usize, Vec<core_sync::SyncQuery>, bool);
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return false;
    }
    let (stalled, should_finish_all): (Vec<StalledSession>, bool) = {
        let Ok(mut st) = mgr.lock() else {
            return false;
        };
        if !st.running || st.run_gen != expected_gen || st.phase != "message" {
            return false;
        }
        // Do not evict queued sessions while another open session is actively streaming batches
        // from the phone; phones serialize chunk uploads across concurrent sync IDs.
        if st
            .last_activity
            .is_some_and(|t| t.elapsed() < Duration::from_secs(35))
        {
            return false;
        }
        let finished = st.finished.clone();
        let order = st.session_order.clone();
        let mut out = Vec::new();
        for sid in &order {
            let can_retry_more = st.reprepare_attempts < 4;
            if let Some(sess) = st.sessions.get_mut(sid) {
                if sess.done {
                    continue;
                }
                let stall_secs = if sess.status_code == 4 { 120 } else { 60 };
                if sess.last_activity.elapsed() < Duration::from_secs(stall_secs) {
                    continue;
                }
                let seen_cnt = sess.round_seen.len();
                let chunk_idx = sess.chunk_idx;
                let do_retry = !sess.reprepared && can_retry_more;
                sess.reprepared = true;
                sess.done = true;
                sess.released = true;

                let remaining: Vec<core_sync::SyncQuery> = if do_retry {
                    sess.queries
                        .iter()
                        .filter(|q| {
                            let key = normalize_partition(&q.partition);
                            !finished.contains(&key)
                                && sess.counts.get(&key).copied().unwrap_or(0) == 0
                        })
                        .cloned()
                        .collect()
                } else {
                    Vec::new()
                };
                out.push((sid.clone(), chunk_idx, seen_cnt, remaining, do_retry));
                if do_retry {
                    st.reprepare_attempts += 1;
                }
            }
        }
        if out.is_empty() {
            return false;
        }
        for (sid, _, _, qs, do_retry) in &out {
            if let Some(sess) = st.sessions.get(sid) {
                let round_to = sess.round_to.clone();
                let counts = sess.counts.clone();
                let oldest = st.oldest.clone();
                for k in round_to.keys() {
                    if counts.get(k).copied().unwrap_or(0) > 0 || oldest.contains_key(k) {
                        st.finished.insert(k.clone());
                    }
                }
            }
            if *do_retry && !qs.is_empty() {
                st.pending_chunks.push_back(qs.clone());
            } else {
                st.done_chunks += 1;
            }
        }
        touch(&mut st);
        let all_done_now = st.pending_chunks.is_empty() && st.sessions.values().all(|s| s.done);
        emit(ctx, &st);
        (out, all_done_now)
    };

    for (sid, cidx, seen_cnt, qs, do_retry) in stalled {
        if !is_run_active(ctx, mgr, expected_gen, guard) {
            return true;
        }
        slog(
            ctx,
            format!(
                "RECOVER stalled CHUNK {cidx} sid={sid} (seen={seen_cnt} batches, retry={do_retry}) -> requeue {} convs",
                qs.len()
            ),
        );
        let rel = core_sync::release_body_with_reason(
            &sid,
            core_sync::RELEASE_OUTDATED,
            "req_sync_reprepare_rel",
        );
        if ws_send_with_reconnect_for_run(
            ctx,
            mgr,
            expected_gen,
            guard,
            core_sync::CMD_SYNC_RELEASE,
            0,
            &rel.to_string(),
        )
        .await
        .is_ok()
        {
            remove_active_sync_id(ctx, &sid);
        }
    }
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return true;
    }
    if should_finish_all {
        complete_synced_so_far_for_run(ctx, expected_gen, guard, "stalled_chunks_recovered");
    } else {
        let _ = dispatch_pending_message_chunks(ctx, mgr, expected_gen, guard).await;
    }
    true
}

pub(crate) async fn on_message_session_finished(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    sid: &str,
    expected_gen: u64,
    guard: &SessionGuard,
) -> Result<(), String> {
    if !is_run_active(ctx, mgr, expected_gen, guard) {
        return Ok(());
    }
    let (
        all_done,
        has_pending,
        chunk_idx,
        finished_len,
        total_convs,
        total_msgs,
        release_all,
        finished_marks,
        had_decode_failures,
    ) = {
        let mut st = mgr.lock()?;
        if !st.running || st.run_gen != expected_gen {
            return Ok(());
        }
        let Some(sess) = st.sessions.get_mut(sid) else {
            return Ok(());
        };
        if sess.done {
            return Ok(());
        }
        sess.done = true;
        let cidx = sess.chunk_idx;
        let round_to = sess.round_to.clone();
        let counts = sess.counts.clone();
        let newest_ts = sess.newest_ts.clone();
        let oldest = st.oldest.clone();
        mark_round_finished(&round_to, &counts, &oldest, &mut st.finished);
        // Only persist full_synced watermarks for partitions that actually delivered at least
        // one message in this round so stalled/empty server responses never poison future syncs.
        let finished_marks: Vec<(String, i64)> = round_to
            .iter()
            .filter(|(k, _)| {
                st.finished.contains(*k)
                    && !st.decode_failed_partitions.contains(*k)
                    && counts.get(*k).copied().unwrap_or(0) > 0
            })
            .map(|(k, v)| {
                let actual_max = newest_ts.get(k).copied().filter(|&t| t > 0).unwrap_or(*v);
                (k.clone(), actual_max)
            })
            .collect();
        st.done_chunks += 1;
        st.last_chunk_done = Some(cidx);
        let fin = st.finished.len();
        let tot = st.convs.len();
        let msgs = st.messages;
        let has_pending = !st.pending_chunks.is_empty();
        let all_sessions_done = st.sessions.values().all(|s| s.done);
        if !has_pending && all_sessions_done {
            let had_decode_failures = !st.decode_failed_partitions.is_empty();
            st.running = false;
            st.done = true;
            let sids = collect_unreleased_sids(&mut st);
            st.phase.clear();
            st.status = match ctx.lang() {
                Lang::Vi => format!(
                    "Đồng bộ hoàn tất: {} tin nhắn ({} hội thoại)",
                    st.messages, fin
                ),
                Lang::En => format!(
                    "Sync complete: {} messages ({} conversations)",
                    st.messages, fin
                ),
            };
            st.last_emit = Some(Instant::now());
            st.clear_runtime_buffers();
            emit(ctx, &st);
            (
                true,
                false,
                cidx,
                fin,
                tot,
                msgs,
                sids,
                finished_marks,
                had_decode_failures,
            )
        } else {
            if has_pending && let Some(s) = st.sessions.get_mut(sid) {
                s.released = true;
            }
            st.status = match ctx.lang() {
                Lang::Vi => format!(
                    "Đã nhận {} tin nhắn ({}/{} hội thoại)…",
                    st.messages, fin, tot
                ),
                Lang::En => format!(
                    "Received {} messages ({}/{} conversations)…",
                    st.messages, fin, tot
                ),
            };
            st.last_emit = Some(Instant::now());
            emit(ctx, &st);
            (
                false,
                has_pending,
                cidx,
                fin,
                tot,
                msgs,
                Vec::new(),
                finished_marks,
                false,
            )
        }
    };
    if !finished_marks.is_empty() && ctx.check_session_guard(guard) {
        let db = ctx.db.clone();
        let ctx_chk = ctx.clone();
        let guard_chk = guard.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for (k, max_ts) in finished_marks {
                if !ctx_chk.check_session_guard(&guard_chk) {
                    break;
                }
                db.upsert_sync_watermark_for_gen(&k, "", 0, max_ts, true, guard_chk.db_gen);
                db.clear_sync_failed_partition(&k);
            }
        })
        .await;
    }
    slog(
        ctx,
        format!(
            "CHUNK {chunk_idx} DONE sid={sid} finished={finished_len}/{total_convs} msgs={total_msgs}"
        ),
    );
    if all_done {
        if release_sids_list_for_guard(
            ctx,
            guard,
            release_all,
            core_sync::RELEASE_SUCCESS,
            "req_sync_msg_done",
        ) && super::ws_controls::release_orphan_sync_id(ctx)
        {
            clear_active_sync_id(ctx);
        }
        slog(ctx, "ALL DONE");
        if let Ok(mut q) = mgr.queue.lock() {
            *q = None;
        }
        if !ctx.check_session_guard(guard) {
            return Ok(());
        }
        ctx.db.set_setting("initial_sync_done", "1");
        if !had_decode_failures {
            ctx.db.clear_sync_gaps();
        }
        let ctx_res = ctx.clone();
        let guard_res = guard.clone();
        tokio::spawn(async move {
            if !ctx_res.check_session_guard(&guard_res) {
                return;
            }
            let db_rep = ctx_res.db.clone();
            let ctx_chk = ctx_res.clone();
            let guard_chk = guard_res.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if ctx_chk.check_session_guard(&guard_chk) {
                    let _ = db_rep.repair_synced_message_labels();
                    db_rep.run_pragma_optimize();
                    db_rep.shrink_memory();
                }
            })
            .await;
            if !ctx_res.check_session_guard(&guard_res) {
                return;
            }
            let n = resolve_unknown_senders(&ctx_res, None, 1000).await;
            if n > 0 {
                slog(&ctx_res, format!("RESOLVED {n} unknown group member names"));
            }
            if ctx_res.check_session_guard(&guard_res) {
                ctx_res.emit(DomainEvent::SyncPostprocessDone);
            }
        });
        return Ok(());
    }
    if has_pending && is_run_active(ctx, mgr, expected_gen, guard) {
        let rel = core_sync::release_body_with_reason(
            sid,
            core_sync::RELEASE_OUTDATED,
            "req_sync_msg_outdated",
        );
        slog(
            ctx,
            format!("RETIRE completed sid={sid} (OutDated) -> pump next"),
        );
        if ws_send_with_reconnect_for_run(
            ctx,
            mgr,
            expected_gen,
            guard,
            core_sync::CMD_SYNC_RELEASE,
            0,
            &rel.to_string(),
        )
        .await
        .is_ok()
        {
            remove_active_sync_id(ctx, sid);
        }
        dispatch_pending_message_chunks(ctx, mgr, expected_gen, guard).await?;
    }
    Ok(())
}
