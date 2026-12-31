//! WebSocket connection lifecycle, keepalive heartbeats, S3 sleep detection, and reconnect loop.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use zalo_domain::events::DomainEvent;
use zalo_protocol::context::{PC_API_TYPE, PC_API_VERSION, PC_USER_AGENT};
use zalo_protocol::ws::{WsConnection, WsPoll};
use zalo_rtc::RtcHost;

use super::dispatcher::dispatch_chat;
use super::queue::{QueueReq, next_queue_page, open_queues, register_pending_queue};
use crate::context::{EngineContext, GuardedRtcHost, SessionGuard};
use crate::session::SessionService;

const MIN_BACKOFF_SECS: u64 = 2;
const MAX_BACKOFF_SECS: u64 = 30;
const GEN_POLL: Duration = Duration::from_millis(500);
const ZALO_HEARTBEAT_SECS: u64 = 90;
const WS_PING_IDLE_SECS: u64 = 30;
const WS_DEAD_TIMEOUT_SECS: u64 = 75;
const SLEEP_WAKE_JUMP_SECS: u64 = 15;
const MAX_CONSECUTIVE_WS_FAILURES_BEFORE_VALIDATE: u32 = 3;
const SESSION_EXPIRED_CODE: i64 = 600;
const WS_LAST_ALIVE_KEY: &str = "ws_last_alive_ms";
const WS_ALIVE_PERSIST_INTERVAL: Duration = Duration::from_secs(60);
const WS_OFFLINE_GAP_THRESHOLD_MS: i64 = 3 * 60 * 1000;
const WS_GAP_LOOKBACK_MS: i64 = 5 * 60 * 1000;

pub(crate) fn start(ctx: Arc<EngineContext>) {
    let Some(generation) = ctx.begin_live() else {
        return;
    };
    let guard = ctx.session_guard();
    let handle = match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle,
        Err(_) => {
            ctx.end_live(generation);
            return;
        }
    };
    handle.spawn(async move {
        run(ctx.clone(), generation, guard).await;
        ctx.end_live(generation);
    });
}

struct LiveSession {
    uid: String,
    cookies: String,
    zpw_ws: Vec<String>,
}

fn session_snapshot(ctx: &EngineContext) -> Option<LiveSession> {
    let parts = ctx.session_parts().ok()?;
    if parts.cookies.is_empty() {
        return None;
    }
    let zpw_ws = EngineContext::lock(&ctx.zpw_ws).ok()?.clone();
    if zpw_ws.is_empty() {
        return None;
    }
    Some(LiveSession {
        uid: parts.ctx.uid.unwrap_or_default(),
        cookies: parts.cookies,
        zpw_ws,
    })
}

pub(crate) fn build_urls(zpw_ws: &[String]) -> Vec<String> {
    let t = now_ms();
    zpw_ws
        .iter()
        .map(|s| s.trim())
        .filter(|s| {
            url::Url::parse(s).is_ok_and(|u| {
                u.scheme() == "wss"
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.host_str().is_some_and(crate::media::is_zalo_cookie_host)
            })
        })
        .map(|s| {
            format!(
                "{}/?zpw_ver={}&zpw_type={}&t={}",
                s.trim_end_matches('/'),
                PC_API_VERSION,
                PC_API_TYPE,
                t
            )
        })
        .collect()
}

async fn run(ctx: Arc<EngineContext>, generation: u64, guard: SessionGuard) {
    let mut backoff = MIN_BACKOFF_SECS;
    let mut had_prior_disconnect = false;
    let mut consecutive_failures: u32 = 0;
    loop {
        if ctx.current_live_generation() != generation || !ctx.check_session_guard(&guard) {
            return;
        }
        let Some(session) = session_snapshot(&ctx) else {
            tracing::debug!("[live] missing session/cookies/zpw_ws; stopping listener");
            return;
        };
        let urls = build_urls(&session.zpw_ws);
        if urls.is_empty() {
            return;
        }

        let mut connected_in_round = false;
        for url in urls {
            if ctx.current_live_generation() != generation || !ctx.check_session_guard(&guard) {
                return;
            }
            match WsConnection::connect(&url, &session.cookies, PC_USER_AGENT).await {
                Ok(mut conn) => {
                    if ctx.current_live_generation() != generation
                        || !ctx.check_session_guard(&guard)
                    {
                        return;
                    }
                    connected_in_round = true;
                    tracing::info!("[live] WS connected");
                    let ctx_uid = ctx.clone();
                    let guard_uid = guard.clone();
                    tokio::spawn(async move {
                        if ctx_uid.current_live_generation() != generation
                            || !ctx_uid.check_session_guard(&guard_uid)
                        {
                            return;
                        }
                        let guarded_host = GuardedRtcHost {
                            ctx: ctx_uid,
                            guard: guard_uid,
                        };
                        let _ = zalo_rtc::host::resolve_own_short_uid(&guarded_host).await;
                    });
                    let is_reconnect = had_prior_disconnect || consecutive_failures > 0;
                    let outcome = session_loop(
                        &ctx,
                        &mut conn,
                        &session.uid,
                        generation,
                        &guard,
                        is_reconnect,
                    )
                    .await;
                    match outcome {
                        Outcome::Stopped | Outcome::Expired => return,
                        Outcome::Closed { received } => {
                            had_prior_disconnect = true;
                            if received {
                                backoff = MIN_BACKOFF_SECS;
                                consecutive_failures = 0;
                            } else {
                                consecutive_failures = consecutive_failures.saturating_add(1);
                            }
                        }
                    }
                    break;
                }
                Err(e) => {
                    tracing::warn!("[live] WS connect error: {e}");
                }
            }
        }
        if !connected_in_round {
            had_prior_disconnect = true;
            consecutive_failures = consecutive_failures.saturating_add(1);
        }

        if consecutive_failures >= MAX_CONSECUTIVE_WS_FAILURES_BEFORE_VALIDATE {
            if ctx.current_live_generation() != generation || !ctx.check_session_guard(&guard) {
                return;
            }
            let sess_svc = SessionService::new(ctx.clone());
            if matches!(
                sess_svc.validate_session_for_guard(&guard).await,
                Some(false)
            ) {
                if ctx.current_live_generation() != generation || !ctx.check_session_guard(&guard) {
                    return;
                }
                tracing::warn!(
                    "[live] session expired (401/403/600) after {consecutive_failures} WS failures -> force_logout"
                );
                sess_svc.force_logout_if_guard(&guard);
                return;
            }
            consecutive_failures = 0;
        }

        if !sleep_backoff(&ctx, generation, &guard, backoff).await {
            return;
        }
        backoff = (backoff * 2).min(MAX_BACKOFF_SECS);
    }
}

pub(crate) enum Outcome {
    Stopped,
    Expired,
    Closed { received: bool },
}

pub(crate) fn wall_clock_jumped_from_sleep(
    prev_wall: SystemTime,
    now_wall: SystemTime,
    mono_elapsed: Duration,
) -> bool {
    now_wall
        .duration_since(prev_wall)
        .ok()
        .is_some_and(|wall_elapsed| {
            wall_elapsed > mono_elapsed + Duration::from_secs(SLEEP_WAKE_JUMP_SECS)
        })
}

pub(crate) async fn session_loop(
    ctx: &Arc<EngineContext>,
    conn: &mut WsConnection,
    me_uid: &str,
    generation: u64,
    guard: &SessionGuard,
    is_reconnect: bool,
) -> Outcome {
    let mut opened = false;
    let mut nreq = 0u32;
    let mut pending_queues: HashMap<String, QueueReq> = HashMap::new();
    let mut received = false;
    let mut last_rx = Instant::now();
    let mut last_hb_sent = Instant::now();
    let mut last_ping_sent: Option<Instant> = None;
    let mut last_wall = SystemTime::now();
    let mut last_tick = Instant::now();
    let mut last_alive_persisted = Instant::now();
    let mut hb_interval = Duration::from_secs(ZALO_HEARTBEAT_SECS);
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut live_rx = ctx.subscribe_live_gen();
    if ctx.current_live_generation() != generation || !ctx.check_session_guard(guard) {
        return Outcome::Stopped;
    }
    ctx.set_ws_out(cmd_tx);
    if !ctx.sync.lock().map(|st| st.running).unwrap_or(false) {
        crate::sync::ws_controls::release_orphan_sync_id(ctx);
    }
    let host: Arc<dyn RtcHost> = Arc::new(GuardedRtcHost {
        ctx: ctx.clone(),
        guard: guard.clone(),
    });

    let outcome = loop {
        if ctx.current_live_generation() != generation || !ctx.check_session_guard(guard) {
            break Outcome::Stopped;
        }
        let gen_poll = tokio::time::sleep(GEN_POLL);
        tokio::pin!(gen_poll);
        tokio::select! {
            biased;
            changed = live_rx.changed() => {
                if changed.is_err()
                    || ctx.current_live_generation() != generation
                    || !ctx.check_session_guard(guard)
                {
                    break Outcome::Stopped;
                }
            }
            cmd = cmd_rx.recv() => {
                match cmd {
                    Some((cmd, sub, body)) => {
                        if ctx.current_live_generation() != generation
                            || !ctx.check_session_guard(guard)
                        {
                            break Outcome::Stopped;
                        }
                        register_pending_queue(&mut pending_queues, cmd, sub, &body);
                        if let Err(e) = conn.send_cmd(cmd, sub, &body).await {
                            tracing::warn!("[live] command cmd={cmd} sub={sub} send failed: {e}");
                            break Outcome::Closed { received };
                        }
                    }
                    // `stop_live()` clears `ws_out`, closing `cmd_tx`; exit immediately so
                    // high-cadence frames never keep a revoked socket alive.
                    None => break Outcome::Stopped,
                }
            }
            _ = &mut gen_poll => {
                if ctx.current_live_generation() != generation || !ctx.check_session_guard(guard) {
                    break Outcome::Stopped;
                }
                let now_wall = SystemTime::now();
                let now_tick = Instant::now();
                let mono_elapsed = now_tick.saturating_duration_since(last_tick);
                let woke_from_sleep =
                    wall_clock_jumped_from_sleep(last_wall, now_wall, mono_elapsed);
                last_wall = now_wall;
                last_tick = now_tick;
                if woke_from_sleep {
                    tracing::info!(
                        "[live] detected wall-clock jump > {}s (woke from S3 sleep) -> reconnecting",
                        SLEEP_WAKE_JUMP_SECS
                    );
                    break Outcome::Closed { received };
                }
                let idle = last_rx.elapsed();
                if idle >= Duration::from_secs(WS_DEAD_TIMEOUT_SECS) {
                    tracing::warn!(
                        "[live] WS idle for > {}s (stalled/half-open socket) -> reconnecting",
                        idle.as_secs()
                    );
                    break Outcome::Closed { received };
                }
                if opened && last_hb_sent.elapsed() >= hb_interval {
                    let hb_body = json!({ "eventId": now_ms() }).to_string();
                    if let Err(e) = conn.send_cmd(2, 1, &hb_body).await {
                        tracing::warn!("[live] heartbeat cmd=2 sub=1 send failed: {e} -> reconnecting");
                        break Outcome::Closed { received };
                    }
                    last_hb_sent = Instant::now();
                }
                if idle >= Duration::from_secs(WS_PING_IDLE_SECS)
                    && last_ping_sent
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(WS_PING_IDLE_SECS))
                {
                    if let Err(e) = conn.send_ping().await {
                        tracing::warn!("[live] WS Ping send failed: {e} -> reconnecting");
                        break Outcome::Closed { received };
                    }
                    last_ping_sent = Some(Instant::now());
                }
                if opened && last_alive_persisted.elapsed() >= WS_ALIVE_PERSIST_INTERVAL {
                    ctx.db.set_setting(WS_LAST_ALIVE_KEY, &now_ms().to_string());
                    last_alive_persisted = Instant::now();
                }
            }
            next = conn.next_poll() => {
                if ctx.current_live_generation() != generation || !ctx.check_session_guard(guard) {
                    break Outcome::Stopped;
                }
                last_wall = SystemTime::now();
                last_tick = Instant::now();
                match next {
                    Ok(WsPoll::Alive) => {
                        last_rx = Instant::now();
                        last_ping_sent = None;
                        if opened && last_alive_persisted.elapsed() >= WS_ALIVE_PERSIST_INTERVAL {
                            ctx.db.set_setting(WS_LAST_ALIVE_KEY, &now_ms().to_string());
                            last_alive_persisted = Instant::now();
                        }
                    }
                    Ok(WsPoll::Event(v)) => {
                        last_rx = Instant::now();
                        last_ping_sent = None;
                        received = true;
                        if is_session_expired(&v) {
                            if ctx.current_live_generation() != generation
                                || !ctx.check_session_guard(guard)
                            {
                                break Outcome::Stopped;
                            }
                            tracing::warn!("[live] WS reported session expired");
                            SessionService::new(ctx.clone()).force_logout_if_guard(guard);
                            break Outcome::Expired;
                        }
                        if !opened && v.pointer("/data/qCmds").is_some() {
                            opened = true;
                            record_ws_open_gap_and_alive(ctx, now_ms());
                            last_alive_persisted = Instant::now();
                            if let Some(secs) = server_heartbeat_secs(&v) {
                                hb_interval = Duration::from_secs(secs);
                            }
                            last_hb_sent = Instant::now();
                            if let Err(e) = open_queues(
                                ctx,
                                conn,
                                &v,
                                &mut nreq,
                                &mut pending_queues,
                                is_reconnect,
                            )
                            .await
                            {
                                tracing::warn!(
                                    "[live] failed to open queues on handshake: {e} -> reconnecting"
                                );
                                break Outcome::Closed { received };
                            }
                            if ctx.current_live_generation() != generation
                                || !ctx.check_session_guard(guard)
                            {
                                break Outcome::Stopped;
                            }
                            if is_reconnect {
                                ctx.emit(DomainEvent::WsReconnected);
                            }
                        }
                        if ctx.current_live_generation() != generation
                            || !ctx.check_session_guard(guard)
                        {
                            break Outcome::Stopped;
                        }
                        dispatch_chat(ctx, me_uid, &v);
                        crate::sync::handle_ws_event(ctx, &v);
                        zalo_rtc::one_to_one::handle_ws_event(&host, &ctx.call, &v);
                        zalo_rtc::group::handle_ws_event(&*host, &ctx.group, &v);
                        if let Some((qcmd, qsub, qbody)) =
                            next_queue_page(&mut pending_queues, &v, &mut nreq)
                            && let Err(e) = conn.send_cmd(qcmd, qsub, &qbody).await
                        {
                            tracing::warn!(
                                "[live] failed to pull next queue page cmd={qcmd} sub={qsub}: {e} -> reconnecting"
                            );
                            break Outcome::Closed { received };
                        }
                    }
                    Ok(WsPoll::Closed(info)) => {
                        let diag = match info {
                            Some(ref close_info) => {
                                if close_info.code == 1000 {
                                    tracing::info!(
                                        "[live] WS connection closed code={} reason={:?} -> reconnecting",
                                        close_info.code,
                                        close_info.reason
                                    );
                                } else {
                                    tracing::warn!(
                                        "[live] WS connection closed code={} reason={:?} -> reconnecting",
                                        close_info.code,
                                        close_info.reason
                                    );
                                }
                                crate::context::WsCloseDiagnostic {
                                    code: close_info.code,
                                    reason: close_info.reason.clone(),
                                    at_ms: now_ms(),
                                }
                            }
                            None => {
                                tracing::info!(
                                    "[live] WS connection closed (no close frame) -> reconnecting"
                                );
                                crate::context::WsCloseDiagnostic {
                                    code: 1006,
                                    reason: String::new(),
                                    at_ms: now_ms(),
                                }
                            }
                        };
                        ctx.set_last_ws_close(diag);
                        break Outcome::Closed { received };
                    }
                    Err(e) => {
                        tracing::warn!("[live] WS read error: {e} -> reconnecting");
                        break Outcome::Closed { received };
                    }
                }
            }
        }
    };
    if ctx.current_live_generation() == generation {
        ctx.clear_ws_out();
    }
    outcome
}

pub(crate) fn server_heartbeat_secs(v: &Value) -> Option<u64> {
    let raw = v
        .pointer("/data/pingInterval")
        .or_else(|| v.pointer("/data/keepAlive"))
        .or_else(|| v.pointer("/data/ping_interval"))
        .and_then(|x| x.as_u64())?;
    let secs = if raw >= 1000 { raw / 1000 } else { raw };
    if secs == 0 {
        return None;
    }
    Some(secs.clamp(30, 150))
}

pub(crate) fn is_session_expired(v: &Value) -> bool {
    v.get("error_code").and_then(|x| x.as_i64()) == Some(SESSION_EXPIRED_CODE)
}

async fn sleep_backoff(
    ctx: &EngineContext,
    generation: u64,
    guard: &SessionGuard,
    secs: u64,
) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let mut live_rx = ctx.subscribe_live_gen();
    loop {
        if ctx.current_live_generation() != generation || !ctx.check_session_guard(guard) {
            return false;
        }
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        let step = (deadline - now).min(GEN_POLL);
        tokio::select! {
            _ = tokio::time::sleep(step) => {}
            _ = live_rx.changed() => {}
        }
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn record_ws_open_gap_and_alive(ctx: &EngineContext, now: i64) {
    if now <= 0 {
        return;
    }
    let initial_sync_done = ctx.db.setting("initial_sync_done").as_deref() == Some("1");
    if initial_sync_done
        && let Some(last_alive) = ctx
            .db
            .setting(WS_LAST_ALIVE_KEY)
            .and_then(|s| s.trim().parse::<i64>().ok())
        && last_alive > 0
        && now.saturating_sub(last_alive) > WS_OFFLINE_GAP_THRESHOLD_MS
    {
        let gap_from = last_alive.saturating_sub(WS_GAP_LOOKBACK_MS).max(0);
        ctx.db.record_and_merge_sync_gap(gap_from, now);
    }
    ctx.db.set_setting(WS_LAST_ALIVE_KEY, &now.to_string());
}
