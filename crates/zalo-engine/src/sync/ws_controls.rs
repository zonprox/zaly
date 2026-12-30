//! Transfer-sync WebSocket send/reconnect helpers, failure/completion transitions, and control dispatch.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::{Lang, t};
use zalo_protocol::sync as core_sync;

use crate::context::{EngineContext, SessionGuard};
use crate::social::resolve::resolve_unknown_senders;

use super::manager::{
    ACTIVE_SYNC_ID_SETTING, SyncManager, collect_unreleased_sids, device_name, emit, new_keypair,
    slog, slog_error, touch,
};
use super::pipeline::{already_seen_for, is_run_active};

pub(crate) fn has_ws_out(ctx: &EngineContext) -> bool {
    EngineContext::lock(&ctx.ws_out)
        .map(|g| g.is_some())
        .unwrap_or(false)
}

pub(crate) async fn ws_send_with_reconnect_for_run(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    expected_gen: u64,
    guard: &SessionGuard,
    cmd: u16,
    sub: u8,
    body: &str,
) -> Result<(), String> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut logged_wait = false;
    loop {
        if !is_run_active(ctx, mgr, expected_gen, guard) {
            return Err("sync cancelled or session changed".into());
        }
        match ctx.ws_send(cmd, sub, body) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if !is_run_active(ctx, mgr, expected_gen, guard) || Instant::now() >= deadline {
                    return Err(e);
                }
                if !logged_wait {
                    logged_wait = true;
                    slog(
                        ctx,
                        format!("WS reconnect wait before cmd=0x{cmd:04x}: {e}"),
                    );
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }
    }
}

pub(crate) struct SyncRpcArgs<'a> {
    pub(crate) req_id: &'a str,
    pub(crate) cmd: u16,
    pub(crate) sub: u8,
    pub(crate) body: &'a str,
}

pub(crate) async fn ws_send_sync_rpc_for_run(
    ctx: &EngineContext,
    mgr: &Arc<SyncManager>,
    expected_gen: u64,
    guard: &SessionGuard,
    rpc: SyncRpcArgs<'_>,
) -> Result<(), String> {
    #[cfg(test)]
    let ack_timeout = Duration::from_millis(5);
    #[cfg(not(test))]
    let ack_timeout = Duration::from_millis(1800);

    for attempt in 0..2 {
        if !is_run_active(ctx, mgr, expected_gen, guard) {
            return Err("sync cancelled or session changed".into());
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Ok(mut w) = mgr.rpc_ack_waiters.lock() {
            w.insert(rpc.req_id.to_string(), tx);
        }
        if let Err(e) = ws_send_with_reconnect_for_run(
            ctx,
            mgr,
            expected_gen,
            guard,
            rpc.cmd,
            rpc.sub,
            rpc.body,
        )
        .await
        {
            if let Ok(mut w) = mgr.rpc_ack_waiters.lock() {
                w.remove(rpc.req_id);
            }
            return Err(e);
        }
        match tokio::time::timeout(ack_timeout, rx).await {
            Ok(Ok((_err, _msg))) => return Ok(()),
            Ok(Err(_)) | Err(_) => {
                if let Ok(mut w) = mgr.rpc_ack_waiters.lock() {
                    w.remove(rpc.req_id);
                }
                if !is_run_active(ctx, mgr, expected_gen, guard) {
                    return Err("sync cancelled or session changed".into());
                }
                if attempt == 0 && !has_ws_out(ctx) {
                    slog(
                        ctx,
                        format!("RPC {} missed during WS reconnect -> retry", rpc.req_id),
                    );
                    continue;
                }
                return Ok(());
            }
        }
    }
    Ok(())
}

pub(crate) fn set_status(ctx: &EngineContext, status: &str) {
    let mgr = ctx.sync.clone();
    if let Ok(mut st) = mgr.lock() {
        st.status = status.to_string();
        touch(&mut st);
        emit(ctx, &st);
    };
}

fn parse_active_sync_ids(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(',') {
        let s = part.trim();
        if !s.is_empty() && !out.iter().any(|existing| existing == s) {
            out.push(s.to_string());
        }
    }
    out
}

pub(crate) fn persist_active_sync_id(ctx: &EngineContext, sync_id: &str) {
    let sid = sync_id.trim();
    if !sid.is_empty() {
        ctx.db.set_setting(ACTIVE_SYNC_ID_SETTING, sid);
    }
}

pub(crate) fn add_active_sync_id(ctx: &EngineContext, sync_id: &str) {
    let sid = sync_id.trim();
    if sid.is_empty() {
        return;
    }
    let mut ids = ctx
        .db
        .setting(ACTIVE_SYNC_ID_SETTING)
        .map(|s| parse_active_sync_ids(&s))
        .unwrap_or_default();
    if !ids.iter().any(|existing| existing == sid) {
        ids.push(sid.to_string());
        ctx.db.set_setting(ACTIVE_SYNC_ID_SETTING, &ids.join(","));
    }
}

pub(crate) fn remove_active_sync_id(ctx: &EngineContext, sync_id: &str) {
    let sid = sync_id.trim();
    if sid.is_empty() {
        return;
    }
    let Some(raw) = ctx.db.setting(ACTIVE_SYNC_ID_SETTING) else {
        return;
    };
    let mut ids = parse_active_sync_ids(&raw);
    let before = ids.len();
    ids.retain(|existing| existing != sid);
    if ids.len() != before {
        ctx.db.set_setting(ACTIVE_SYNC_ID_SETTING, &ids.join(","));
    }
}

pub(crate) fn clear_active_sync_id(ctx: &EngineContext) {
    ctx.db.set_setting(ACTIVE_SYNC_ID_SETTING, "");
}

/// Release any orphaned `syncId`s persisted in SQLCipher `settings` before a crash/restart
/// so the linked phone does not remain stuck in an active transfer-sync state.
/// Returns `true` when all orphaned IDs were released (or none existed).
pub(crate) fn release_orphan_sync_id(ctx: &EngineContext) -> bool {
    let Some(raw) = ctx.db.setting(ACTIVE_SYNC_ID_SETTING) else {
        return true;
    };
    let sids = parse_active_sync_ids(&raw);
    if sids.is_empty() {
        return true;
    }
    let mut remaining = Vec::new();
    let mut all_released = true;
    for (idx, sid) in sids.into_iter().enumerate() {
        let is_currently_active = ctx
            .sync
            .lock()
            .map(|st| st.running && (st.sync_id == sid || st.sessions.contains_key(&sid)))
            .unwrap_or(false);
        if is_currently_active {
            remaining.push(sid);
            continue;
        }
        let req_id = if idx == 0 {
            "req_sync_orphan_rel".to_string()
        } else {
            format!("req_sync_orphan_rel_{idx}")
        };
        let body =
            core_sync::release_body_with_reason(&sid, core_sync::RELEASE_USER_CANCEL, &req_id);
        if ctx
            .ws_send(core_sync::CMD_SYNC_RELEASE, 0, &body.to_string())
            .is_ok()
        {
            slog(ctx, format!("RELEASE orphan sid={sid}"));
        } else {
            all_released = false;
            remaining.push(sid);
        }
    }
    ctx.db
        .set_setting(ACTIVE_SYNC_ID_SETTING, &remaining.join(","));
    all_released
}

pub(crate) fn release_sids_list_for_guard(
    ctx: &EngineContext,
    guard: &SessionGuard,
    sids: Vec<String>,
    final_reason: u8,
    req_prefix: &str,
) -> bool {
    if !ctx.check_session_guard(guard) {
        return false;
    }
    release_sids_list(ctx, sids, final_reason, req_prefix)
}

pub(crate) fn release_sids_list(
    ctx: &EngineContext,
    sids: Vec<String>,
    final_reason: u8,
    req_prefix: &str,
) -> bool {
    let len = sids.len();
    let mut all_sent = true;
    for (i, sid) in sids.into_iter().enumerate() {
        if sid.is_empty() {
            continue;
        }
        let reason = if i + 1 == len {
            final_reason
        } else {
            core_sync::RELEASE_OUTDATED
        };
        let req_id = if i + 1 == len {
            req_prefix.to_string()
        } else {
            format!("{req_prefix}_old_{i}")
        };
        let body = core_sync::release_body_with_reason(&sid, reason, &req_id);
        if ctx
            .ws_send(core_sync::CMD_SYNC_RELEASE, 0, &body.to_string())
            .is_ok()
        {
            remove_active_sync_id(ctx, &sid);
        } else {
            add_active_sync_id(ctx, &sid);
            all_sent = false;
        }
    }
    all_sent
}

pub(crate) fn fail_for_run(
    ctx: &EngineContext,
    expected_gen: u64,
    guard: &SessionGuard,
    msg: &str,
) {
    let mgr = ctx.sync.clone();
    let matches_run = mgr
        .lock()
        .map(|st| st.running && st.run_gen == expected_gen)
        .unwrap_or(false);
    if !matches_run || !ctx.check_session_guard(guard) {
        return;
    }
    fail(ctx, msg);
}

pub(crate) fn fail(ctx: &EngineContext, msg: &str) {
    let lang = ctx.lang();
    let mgr = ctx.sync.clone();
    let sids = {
        let Ok(mut st) = mgr.lock() else { return };
        st.error = Some(msg.to_string());
        st.status = match lang {
            Lang::Vi => format!("Lỗi: {msg}"),
            Lang::En => format!("Error: {msg}"),
        };
        st.running = false;
        st.done = true;
        st.run_gen = mgr.bump_run_gen();
        let sids = collect_unreleased_sids(&mut st);
        st.phase.clear();
        st.clear_runtime_buffers();
        emit(ctx, &st);
        sids
    };
    slog(ctx, format!("FAIL {msg}"));
    slog_error(ctx, format!("FAIL {msg}"));
    if release_sids_list(ctx, sids, core_sync::RELEASE_ERROR, "req_sync_err") {
        clear_active_sync_id(ctx);
    }
    if let Ok(mut q) = mgr.queue.lock() {
        *q = None;
    };
    ctx.db.shrink_memory();
}

pub(crate) fn complete_synced_so_far_for_run(
    ctx: &EngineContext,
    expected_gen: u64,
    guard: &SessionGuard,
    reason: &str,
) {
    let mgr = ctx.sync.clone();
    let matches_run = mgr
        .lock()
        .map(|st| st.running && st.run_gen == expected_gen)
        .unwrap_or(false);
    if !matches_run || !ctx.check_session_guard(guard) {
        return;
    }
    complete_synced_so_far(ctx, reason);
}

pub(crate) fn complete_synced_so_far(ctx: &EngineContext, reason: &str) {
    let guard = ctx.session_guard();
    let mgr = ctx.sync.clone();
    let (fin, msgs, sids, had_decode_failures) = {
        let Ok(mut st) = mgr.lock() else { return };
        if !st.running {
            return;
        }
        let had_decode_failures = !st.decode_failed_partitions.is_empty();
        let fin = st.finished.len();
        let msgs = st.messages;
        st.running = false;
        st.done = true;
        st.error = None;
        st.run_gen = mgr.bump_run_gen();
        let sids = collect_unreleased_sids(&mut st);
        st.phase.clear();
        st.status = match ctx.lang() {
            Lang::Vi => format!("Đồng bộ hoàn tất: {msgs} tin nhắn ({fin} hội thoại)"),
            Lang::En => format!("Sync complete: {msgs} messages ({fin} conversations)"),
        };
        st.last_emit = Some(Instant::now());
        st.clear_runtime_buffers();
        emit(ctx, &st);
        (fin, msgs, sids, had_decode_failures)
    };
    slog(
        ctx,
        format!("ALL DONE (partial={reason}) finished={fin} msgs={msgs}"),
    );
    if release_sids_list(ctx, sids, core_sync::RELEASE_SUCCESS, "req_sync_msg_done") {
        clear_active_sync_id(ctx);
    }
    if let Ok(mut q) = mgr.queue.lock() {
        *q = None;
    }
    if !ctx.check_session_guard(&guard) {
        return;
    }
    ctx.db.set_setting("initial_sync_done", "1");
    if !had_decode_failures {
        ctx.db.clear_sync_gaps();
    }
    let ctx_res = ctx.clone();
    tokio::spawn(async move {
        if !ctx_res.check_session_guard(&guard) {
            return;
        }
        let db_rep = ctx_res.db.clone();
        let ctx_chk = ctx_res.clone();
        let guard_chk = guard.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if ctx_chk.check_session_guard(&guard_chk) {
                let _ = db_rep.repair_synced_message_labels();
                db_rep.run_pragma_optimize();
                db_rep.shrink_memory();
            }
        })
        .await;
        if !ctx_res.check_session_guard(&guard) {
            return;
        }
        let n = resolve_unknown_senders(&ctx_res, None, 1000).await;
        if n > 0 {
            slog(&ctx_res, format!("RESOLVED {n} unknown group member names"));
        }
        if ctx_res.check_session_guard(&guard) {
            ctx_res.emit(DomainEvent::SyncPostprocessDone);
        }
    });
}

pub(crate) fn try_retry_sync_type_zero_for_run(
    ctx: &EngineContext,
    expected_gen: u64,
    guard: &SessionGuard,
    reason: &str,
) -> bool {
    let mgr = ctx.sync.clone();
    if mgr.is_cancelled() || !ctx.check_session_guard(guard) {
        return false;
    }
    let (ik, old_sid) = {
        let Ok(mut st) = mgr.lock() else {
            return false;
        };
        if !st.running
            || st.run_gen != expected_gen
            || st.sync_type != 1
            || st.phase != "conversation"
            || st.batches != 0
            || st.retried_manual_fallback
        {
            return false;
        }
        let Some(ik) = st.ik.clone() else {
            return false;
        };
        st.retried_manual_fallback = true;
        (ik, st.sync_id.clone())
    };

    let new_ek = match new_keypair() {
        Ok(kp) => kp,
        Err(e) => {
            slog(ctx, format!("RETRY sync_type=0 keypair err: {e}"));
            return false;
        }
    };
    if !is_run_active(ctx, &mgr, expected_gen, guard) {
        return false;
    }

    if !old_sid.is_empty() {
        let rel = core_sync::release_body_with_reason(
            &old_sid,
            core_sync::RELEASE_ERROR,
            "req_sync_retry_rel",
        );
        let _ = ctx.ws_send(core_sync::CMD_SYNC_RELEASE, 0, &rel.to_string());
    }

    let new_sid = core_sync::random_sync_id();
    let ussidx = {
        let Ok(mut st) = mgr.lock() else {
            return false;
        };
        if !st.running || st.run_gen != expected_gen {
            return true;
        }
        st.sync_type = 0;
        st.temp_key.clear();
        st.sync_id = new_sid.clone();
        st.ek = Some(new_ek.clone());
        st.record = None;
        st.status_code = 0;
        st.round_last = None;
        st.round_seen.clear();
        st.status = t(
            ctx.lang(),
            "Đang thử lại đồng bộ (chờ xác nhận trên điện thoại)…",
            "Retrying sync (waiting for confirmation on phone)…",
        )
        .into();
        st.ussidx += 1;
        touch(&mut st);
        emit(ctx, &st);
        st.ussidx - 1
    };

    slog(
        ctx,
        format!("RETRY sync_type=0 fallback (reason={reason}) old_sid={old_sid} new_sid={new_sid}"),
    );
    let body = core_sync::request_body_full(&core_sync::SyncRequestParams {
        sync_id: &new_sid,
        ek: &new_ek.public_key,
        ik: &ik.public_key,
        device_name: &device_name(),
        req_type: "conversation",
        priority: 0,
        queries: &[core_sync::SyncQuery {
            partition: String::new(),
            from: 0,
            to: 9_007_199_254_740_991,
            limit: 2_147_483_647,
        }],
        ussidx,
        req_id: "req_sync_retry0",
        sync_type: 0,
        temp_key: "",
    });
    persist_active_sync_id(ctx, &new_sid);
    if let Err(e) = ctx.ws_send(core_sync::CMD_SYNC_REQUEST, 0, &body.to_string()) {
        slog(ctx, format!("RETRY sync_type=0 ws_send err: {e}"));
        return false;
    }
    true
}

pub(crate) fn handle_ws_event(ctx: &EngineContext, v: &Value) {
    let req_id = v
        .pointer("/data/reqId")
        .or_else(|| v.get("reqId"))
        .and_then(|x| x.as_str())
        .unwrap_or("");
    if req_id.starts_with("req_sync_") {
        let err = v.get("error_code").and_then(|x| x.as_i64()).unwrap_or(0);
        let msg = v
            .get("error_message")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        slog(ctx, format!("RPC {req_id} err={err} msg={msg}"));
        if let Ok(mut w) = ctx.sync.rpc_ack_waiters.lock()
            && let Some(tx) = w.remove(req_id)
        {
            let _ = tx.send((err, msg.to_string()));
        }
        if err != 0 && req_id.starts_with("req_sync_msg_") {
            let already_synced_bulk = ctx
                .sync
                .lock()
                .map(|st| {
                    st.running && st.chunk_index > 0 && st.messages > 0 && st.finished.len() >= 100
                })
                .unwrap_or(false);
            if already_synced_bulk {
                complete_synced_so_far(ctx, &format!("rpc_err_{err}"));
                return;
            }
        }
    }
    let Some(controls) = v.pointer("/data/controls").and_then(|x| x.as_array()) else {
        return;
    };
    let guard = ctx.session_guard();
    let mgr = ctx.sync.clone();
    for control in controls {
        let Some((act, data)) = core_sync::parse_transfer_control(control) else {
            continue;
        };
        match act.as_str() {
            "transfer_status" => {
                let sid = data
                    .get("syncId")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim();
                let status = data.get("status").and_then(|x| x.as_i64()).unwrap_or(0);
                let (matched, has_bulk_progress, run_gen) = {
                    let Ok(mut st) = mgr.lock() else { return };
                    let is_known = !sid.is_empty()
                        && st.running
                        && (st.sync_id == sid || st.sessions.get(sid).is_some_and(|s| !s.done));
                    if !is_known {
                        (false, false, 0)
                    } else {
                        st.status_code = status;
                        if let Some(sess) = st.sessions.get_mut(sid) {
                            sess.status_code = status;
                            if status == 4 {
                                sess.last_activity = Instant::now();
                            }
                        }
                        touch(&mut st);
                        let bulk = st.phase == "message"
                            && st.messages > 0
                            && (st.done_chunks > 0 || st.finished.len() >= 25);
                        (true, bulk, st.run_gen)
                    }
                };
                if !matched {
                    continue;
                }
                slog(ctx, format!("STATUS sid={sid} status={status}"));
                let lang = ctx.lang();
                match status {
                    1 => set_status(ctx, t(lang, "Điện thoại đang hoạt động", "Phone is active")),
                    2 => set_status(ctx, t(lang, "Điện thoại đang rảnh", "Phone is idle")),
                    3 => set_status(
                        ctx,
                        t(
                            lang,
                            "Chờ xác nhận trên điện thoại…",
                            "Waiting for confirmation on phone…",
                        ),
                    ),
                    4 => set_status(
                        ctx,
                        t(
                            lang,
                            "Điện thoại đã đồng ý, đang chuẩn bị dữ liệu…",
                            "Phone accepted, preparing data…",
                        ),
                    ),
                    5 => set_status(ctx, t(lang, "Đang nhận dữ liệu…", "Receiving data…")),
                    6 => {
                        if has_bulk_progress {
                            complete_synced_so_far_for_run(
                                ctx,
                                run_gen,
                                &guard,
                                "status_6_after_bulk",
                            );
                        } else if !try_retry_sync_type_zero_for_run(
                            ctx, run_gen, &guard, "status=6",
                        ) {
                            fail_for_run(
                                ctx,
                                run_gen,
                                &guard,
                                t(lang, "Điện thoại từ chối đồng bộ", "Phone declined sync"),
                            );
                        }
                    }
                    7 => {
                        if has_bulk_progress {
                            complete_synced_so_far_for_run(
                                ctx,
                                run_gen,
                                &guard,
                                "status_7_after_bulk",
                            );
                        } else {
                            fail_for_run(
                                ctx,
                                run_gen,
                                &guard,
                                t(lang, "Đã huỷ trên điện thoại", "Cancelled on phone"),
                            );
                        }
                    }
                    8 => {
                        if has_bulk_progress {
                            complete_synced_so_far_for_run(
                                ctx,
                                run_gen,
                                &guard,
                                "status_8_after_bulk",
                            );
                        } else {
                            fail_for_run(
                                ctx,
                                run_gen,
                                &guard,
                                t(lang, "Điện thoại đang bận", "Phone is busy"),
                            );
                        }
                    }
                    9 => fail_for_run(
                        ctx,
                        run_gen,
                        &guard,
                        t(lang, "Điện thoại hết dung lượng", "Phone storage is full"),
                    ),
                    10 => fail_for_run(
                        ctx,
                        run_gen,
                        &guard,
                        t(lang, "Điện thoại đã đăng xuất", "Phone has logged out"),
                    ),
                    other => {
                        slog(ctx, format!("STATUS sid={sid} unknown status={other}"));
                    }
                }
            }
            "upload_batch" => {
                let sid = data
                    .get("syncId")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .trim();
                let batch = core_sync::parse_upload_batch(&data);
                if batch.scopes.len() > 1024
                    || (!batch.msg_url.is_empty()
                        && !zalo_protocol::http::endpoints::is_trusted_zalo_service_host(
                            &batch.msg_url,
                        ))
                {
                    slog(ctx, format!("REJECT invalid upload_batch sid={sid}"));
                    continue;
                }
                {
                    let Ok(st) = mgr.lock() else { return };
                    let is_known = !sid.is_empty()
                        && st.running
                        && (st.sync_id == sid || st.sessions.get(sid).is_some_and(|s| !s.done));
                    if !is_known || already_seen_for(&st, sid, batch.idx) {
                        continue;
                    }
                }
                slog(
                    ctx,
                    format!(
                        "BATCH sid={sid} type={} idx={} last={} err={} url={}",
                        batch.batch_type,
                        batch.idx,
                        batch.is_last,
                        batch.err,
                        if batch.msg_url.is_empty() {
                            "no"
                        } else {
                            "yes"
                        }
                    ),
                );
                if let Ok(q) = mgr.queue.lock()
                    && let Some(tx) = q.as_ref()
                    && let Err(e) = tx.try_send(batch)
                {
                    slog(ctx, format!("DROP upload_batch sid={sid}: {e}"));
                }
            }
            other => {
                let running = mgr.lock().map(|s| s.running).unwrap_or(false);
                if !running {
                    slog(ctx, format!("WS transfer_sync2 idle act={other}"));
                }
            }
        }
    }
}
