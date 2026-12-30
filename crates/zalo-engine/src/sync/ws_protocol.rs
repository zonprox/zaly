//! Transfer-sync WS session lifecycle (`start`, `cancel`, `force_stop`, `reset_state`).

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::json;
use tokio::sync::mpsc;
use zalo_domain::i18n::t;
use zalo_domain::model::SyncProgress;
use zalo_protocol::sync::{self as core_sync, zproto::Keypair};

use crate::context::EngineContext;
use crate::social::resolve::fetch_friends_raw;

use super::decrypt::should_fast_skip_incremental;
use super::manager::{
    Friend, Inner, MAX_PENDING_UPLOAD_BATCHES, MAX_SYNC_CONVS, SYNC_PEER_IDENTITY_SETTING,
    collect_unreleased_sids, device_name, emit, load_ik, new_keypair, progress_snapshot, slog,
    touch,
};
use super::pipeline::{is_run_active, watchdog, worker};
use super::ws_controls::{
    add_active_sync_id, clear_active_sync_id, fail_for_run, has_ws_out, release_orphan_sync_id,
    release_sids_list, ws_send_with_reconnect_for_run,
};

pub(crate) use super::ws_controls::handle_ws_event;
#[cfg(test)]
pub(crate) use super::ws_controls::{complete_synced_so_far, fail};

async fn friend_info_map(ctx: &EngineContext) -> HashMap<String, Friend> {
    let mut out = HashMap::new();
    let Ok(arr) = fetch_friends_raw(ctx, false).await else {
        return out;
    };
    for f in &arr {
        let uid = f.get("userId").and_then(|x| x.as_str()).unwrap_or("");
        let gid = f.get("globalId").and_then(|x| x.as_str()).unwrap_or("");
        if uid.is_empty() || gid.is_empty() {
            continue;
        }
        let name = f
            .get("displayName")
            .or_else(|| f.get("zaloName"))
            .and_then(|x| x.as_str())
            .unwrap_or(uid)
            .to_string();
        out.insert(
            gid.to_string(),
            Friend {
                uid: uid.to_string(),
                name,
            },
        );
    }
    out
}

async fn my_global_id(ctx: &EngineContext) -> String {
    let Ok(parts) = ctx.session_parts() else {
        return String::new();
    };
    let payload = json!({"avatar_size": 240, "imei": parts.imei});
    let Ok(v) = zalo_protocol::http::pc_get_with_cookies(
        &parts.ctx,
        &parts.secret,
        "https://tt-profile-wpa.chat.zalo.me",
        "/api/social/profile/me-v2",
        &payload,
        Some(&parts.cookies),
    )
    .await
    else {
        return String::new();
    };
    v.pointer("/data/profile/globalId")
        .or_else(|| v.pointer("/data/globalId"))
        .or_else(|| v.pointer("/profile/globalId"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn abort_start(ctx: &EngineContext, expected_gen: u64, msg: &str) {
    if let Ok(mut st) = ctx.sync.lock()
        && st.run_gen == expected_gen
    {
        st.running = false;
        st.phase.clear();
        st.status = msg.to_string();
        st.run_gen = ctx.sync.bump_run_gen();
        st.clear_runtime_buffers();
    }
    ctx.db.shrink_memory();
    slog(ctx, format!("START ABORT {msg}"));
}

pub fn reset_state(ctx: &EngineContext) {
    ctx.sync.request_cancel();
    force_stop(ctx);
    release_orphan_sync_id(ctx);
    clear_active_sync_id(ctx);
    let next_gen = ctx.sync.bump_run_gen();
    if let Ok(mut st) = ctx.sync.lock() {
        *st = Inner::default();
        st.run_gen = next_gen;
    }
    if let Ok(mut q) = ctx.sync.queue.lock() {
        *q = None;
    }
}

pub fn spawn_initial_sync(
    ctx: Arc<EngineContext>,
    expected_uid: String,
    sync_type: i32,
    temp_key: Option<String>,
) {
    let guard = ctx.session_guard();
    tokio::spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if !ctx.check_session_guard(&guard)
                || ctx.current_uid().as_deref() != Some(expected_uid.as_str())
            {
                return;
            }
            if ctx.ws_ready() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if !ctx.check_session_guard(&guard)
            || ctx.current_uid().as_deref() != Some(expected_uid.as_str())
        {
            return;
        }
        if !ctx.ws_ready() {
            slog(&ctx, "AUTO-START aborted: WS not ready after 15s");
            return;
        }
        tokio::time::sleep(Duration::from_millis(800)).await;
        if !ctx.check_session_guard(&guard)
            || ctx.current_uid().as_deref() != Some(expected_uid.as_str())
        {
            return;
        }
        let already_running = ctx.sync.lock().map(|s| s.running).unwrap_or(false);
        if already_running {
            return;
        }
        slog(
            &ctx,
            format!("AUTO-START initial sync after QR login (sync_type={sync_type})"),
        );
        if let Err(e) = start_with_options(&ctx, sync_type, temp_key).await {
            slog(&ctx, format!("AUTO-START err: {e}"));
        }
    });
}

pub async fn start(ctx: &EngineContext) -> Result<SyncProgress, String> {
    start_with_options(ctx, 0, None).await
}

pub async fn start_full(ctx: &EngineContext) -> Result<SyncProgress, String> {
    ctx.db.clear_sync_watermarks();
    start_with_mode(ctx, 0, None, true).await
}

pub async fn start_with_temp_key(
    ctx: &EngineContext,
    temp_key: Option<String>,
) -> Result<SyncProgress, String> {
    start_with_options(ctx, 0, temp_key).await
}

pub async fn start_with_options(
    ctx: &EngineContext,
    sync_type: i32,
    temp_key: Option<String>,
) -> Result<SyncProgress, String> {
    start_with_mode(ctx, sync_type, temp_key, false).await
}

async fn start_with_mode(
    ctx: &EngineContext,
    sync_type: i32,
    temp_key: Option<String>,
    full_mode: bool,
) -> Result<SyncProgress, String> {
    let initial_sync_done = ctx.db.setting("initial_sync_done").as_deref() == Some("1");
    let watermarks = ctx.db.get_sync_watermarks();
    let sync_gaps = if full_mode {
        Vec::new()
    } else {
        ctx.db.get_sync_gaps()
    };
    let failed_partitions: HashMap<String, i64> = if full_mode {
        HashMap::new()
    } else {
        ctx.db
            .get_sync_failed_partitions()
            .into_iter()
            .map(|(k, from_ts, _, _)| (k, from_ts))
            .collect()
    };
    let recent_convs: Vec<(String, i64)> = {
        let mut rows = ctx.db.conversations();
        rows.retain(|c| c.last_ts > 0 && !c.id.trim().is_empty() && c.id.trim() != "0");
        rows.sort_by(|a, b| b.last_ts.cmp(&a.last_ts).then_with(|| a.id.cmp(&b.id)));
        rows.into_iter()
            .take(MAX_SYNC_CONVS)
            .map(|c| (c.id, c.last_ts))
            .collect()
    };

    let guard = ctx.session_guard();
    let mgr = ctx.sync.clone();
    let run_gen = {
        let mut st = mgr.lock()?;
        if st.running {
            return Err("sync is already running".into());
        }
        if should_fast_skip_incremental(
            initial_sync_done,
            full_mode,
            &recent_convs,
            &watermarks,
            &sync_gaps,
            &failed_partitions,
        ) {
            let g = mgr.bump_run_gen();
            st.run_gen = g;
            st.running = false;
            st.done = true;
            st.error = None;
            st.phase.clear();
            st.status = t(
                ctx.lang(),
                "Dữ liệu đã mới nhất (không có khoảng trống đồng bộ)",
                "Already up to date (no sync gaps)",
            )
            .into();
            emit(ctx, &st);
            slog(
                ctx,
                "FAST-SKIP incremental sync without waking phone (up-to-date, zero gaps/failures)",
            );
            return Ok(progress_snapshot(&st));
        }
        let g = mgr.bump_run_gen();
        mgr.clear_cancel();
        st.running = true;
        st.run_gen = g;
        st.done = false;
        st.error = None;
        st.phase = "conversation".into();
        st.status = t(ctx.lang(), "Đang chuẩn bị đồng bộ…", "Preparing sync…").into();
        touch(&mut st);
        g
    };
    {
        let wait_until = Instant::now() + Duration::from_secs(5);
        while !has_ws_out(ctx) && Instant::now() < wait_until {
            if !is_run_active(ctx, &mgr, run_gen, &guard) {
                abort_start(ctx, run_gen, "sync cancelled");
                return Err("sync cancelled or session changed".into());
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        if !is_run_active(ctx, &mgr, run_gen, &guard) {
            abort_start(ctx, run_gen, "sync cancelled");
            return Err("sync cancelled or session changed".into());
        }
        if !has_ws_out(ctx) {
            abort_start(
                ctx,
                run_gen,
                t(
                    ctx.lang(),
                    "Chưa kết nối realtime, thử lại sau vài giây",
                    "Realtime connection not ready; retry in a few seconds",
                ),
            );
            return Err("realtime connection not ready; retry in a few seconds".into());
        }
    }
    release_orphan_sync_id(ctx);
    let ik = match load_ik(ctx) {
        Ok(v) => v,
        Err(e) => {
            abort_start(ctx, run_gen, &e);
            return Err(e);
        }
    };
    let ek: Keypair = match tokio::task::spawn_blocking(new_keypair).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            abort_start(ctx, run_gen, &e);
            return Err(e);
        }
        Err(e) => {
            let e = e.to_string();
            abort_start(ctx, run_gen, &e);
            return Err(e);
        }
    };

    let sync_id = core_sync::random_sync_id();
    let mut gmap = friend_info_map(ctx).await;
    let me_global = my_global_id(ctx).await;
    if mgr.is_cancelled() || !ctx.check_session_guard(&guard) {
        abort_start(
            ctx,
            run_gen,
            t(ctx.lang(), "Đã huỷ đồng bộ", "Sync cancelled"),
        );
        return Err("sync cancelled or session changed".into());
    }
    if !me_global.is_empty() {
        ctx.db.set_setting("me_global", &me_global);
    }
    let me_uid = ctx.current_uid().unwrap_or_default();
    if !me_global.is_empty() && !me_uid.is_empty() {
        gmap.entry(me_global.clone()).or_insert(Friend {
            uid: me_uid,
            name: String::new(),
        });
    }
    if !gmap.is_empty() {
        let pairs: Vec<(String, String, String)> = gmap
            .iter()
            .map(|(gid, f)| (gid.clone(), f.uid.clone(), f.name.clone()))
            .collect();
        ctx.db.migrate_global_ids(&pairs, &me_global);
    }

    let temp_key_str = temp_key.unwrap_or_default();
    let pinned_peer_identity = if !full_mode && temp_key_str.trim().is_empty() {
        ctx.db
            .setting(SYNC_PEER_IDENTITY_SETTING)
            .and_then(|s| {
                base64::engine::general_purpose::STANDARD
                    .decode(s.trim())
                    .ok()
            })
            .filter(|b| b.len() == 33)
    } else {
        None
    };

    let (tx, rx) = mpsc::channel::<core_sync::UploadBatch>(MAX_PENDING_UPLOAD_BATCHES);
    let ussidx = {
        let mut st = mgr.lock()?;
        if !st.running
            || st.run_gen != run_gen
            || mgr.is_cancelled()
            || !ctx.check_session_guard(&guard)
        {
            return Err("sync cancelled or session changed".into());
        }
        st.phase = "conversation".into();
        st.status = t(ctx.lang(), "Đang yêu cầu đồng bộ…", "Requesting sync…").into();
        st.sync_id = sync_id.clone();
        st.ik = Some(ik.clone());
        st.ek = Some(ek.clone());
        st.record = None;
        st.peer_identity = pinned_peer_identity;
        st.convs.clear();
        st.conv_ids_seen.clear();
        st.batches = 0;
        st.messages = 0;
        st.page = 0;
        st.status_code = 0;
        st.done = false;
        st.error = None;
        st.oldest.clear();
        st.counts.clear();
        st.finished.clear();
        st.round_to.clear();
        st.gmap = gmap;
        st.me_global = me_global;
        st.round_last = None;
        st.round_seen.clear();
        st.sync_type = sync_type;
        st.temp_key = temp_key_str.clone();
        st.chunk_index = 0;
        st.last_chunk_done = None;
        st.sessions.clear();
        st.session_order.clear();
        st.pending_chunks.clear();
        st.total_chunks = 0;
        st.done_chunks = 0;
        st.reprepare_attempts = 0;
        st.watermarks = watermarks;
        st.sync_gaps = sync_gaps;
        st.failed_partitions = failed_partitions;
        st.full_mode = full_mode;
        st.decode_failed_partitions.clear();
        st.final_convs_count = 0;
        st.final_finished_count = 0;
        st.last_emit = Some(Instant::now());
        st.retried_manual_fallback = false;
        st.ussidx += 1;
        touch(&mut st);
        emit(ctx, &st);
        st.ussidx - 1
    };
    slog(
        ctx,
        format!(
            "START ik={} ek={} sid={sync_id} sync_type={sync_type}",
            ik.public_key.len(),
            ek.public_key.len()
        ),
    );
    if let Ok(mut q) = mgr.queue.lock() {
        *q = Some(tx);
    }

    {
        let ctx2 = ctx.clone();
        let mgr2 = mgr.clone();
        let guard2 = guard.clone();
        tokio::spawn(async move {
            worker(ctx2, mgr2, rx, run_gen, guard2).await;
        });
        let ctx3 = ctx.clone();
        let mgr3 = mgr.clone();
        let guard3 = guard.clone();
        tokio::spawn(async move {
            watchdog(ctx3, mgr3, run_gen, guard3).await;
        });
    }

    let body = core_sync::request_body_full(&core_sync::SyncRequestParams {
        sync_id: &sync_id,
        ek: &ek.public_key,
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
        req_id: "req_sync_0",
        sync_type,
        temp_key: &temp_key_str,
    });
    add_active_sync_id(ctx, &sync_id);
    if let Err(e) = ws_send_with_reconnect_for_run(
        ctx,
        &mgr,
        run_gen,
        &guard,
        core_sync::CMD_SYNC_REQUEST,
        0,
        &body.to_string(),
    )
    .await
    {
        fail_for_run(ctx, run_gen, &guard, &e);
        return Err(e);
    }
    let st = mgr.lock()?;
    Ok(progress_snapshot(&st))
}

pub async fn cancel(ctx: &EngineContext) -> Result<(), String> {
    ctx.sync.request_cancel();
    if ctx.db.setting("initial_sync_done").is_none() {
        ctx.db.set_setting("initial_sync_done", "skipped");
    }
    let mgr = ctx.sync.clone();
    if let Ok(mut q) = mgr.queue.lock() {
        *q = None;
    }
    let (sids, running) = {
        let mut st = mgr.lock()?;
        if !st.running {
            if release_orphan_sync_id(ctx) {
                clear_active_sync_id(ctx);
            }
            return Ok(());
        }
        let sids = collect_unreleased_sids(&mut st);
        st.running = false;
        st.done = true;
        st.run_gen = mgr.bump_run_gen();
        st.phase.clear();
        st.status = t(ctx.lang(), "Đã huỷ đồng bộ", "Sync cancelled").into();
        st.clear_runtime_buffers();
        emit(ctx, &st);
        (sids, true)
    };
    if !running {
        return Ok(());
    }
    let released_live =
        release_sids_list(ctx, sids, core_sync::RELEASE_USER_CANCEL, "req_sync_cancel");
    let released_orphan = release_orphan_sync_id(ctx);
    if released_live && released_orphan {
        clear_active_sync_id(ctx);
    }
    slog(ctx, "CANCELLED");
    ctx.db.shrink_memory();
    Ok(())
}

pub fn force_stop(ctx: &EngineContext) {
    ctx.sync.request_cancel();
    let mgr = ctx.sync.clone();
    if let Ok(mut q) = mgr.queue.lock() {
        *q = None;
    }
    let sids = {
        let Ok(mut st) = mgr.lock() else { return };
        if !st.running {
            if release_orphan_sync_id(ctx) {
                clear_active_sync_id(ctx);
            }
            return;
        }
        let sids = collect_unreleased_sids(&mut st);
        st.running = false;
        st.done = true;
        st.run_gen = mgr.bump_run_gen();
        st.phase.clear();
        st.status = t(ctx.lang(), "Đã dừng đồng bộ", "Sync stopped").into();
        st.clear_runtime_buffers();
        emit(ctx, &st);
        sids
    };
    let released_live =
        release_sids_list(ctx, sids, core_sync::RELEASE_USER_CANCEL, "req_sync_logout");
    let released_orphan = release_orphan_sync_id(ctx);
    if released_live && released_orphan {
        clear_active_sync_id(ctx);
    }
    slog(ctx, "FORCE STOP");
    ctx.db.shrink_memory();
}
