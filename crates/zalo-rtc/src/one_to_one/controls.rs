//! 1-on-1 call user controls and WebSocket VoIP event dispatch.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rand::RngExt as _;
use serde_json::Value;
use tokio::sync::mpsc;
use zalo_domain::model::call::{CallSnapshot, CallState, IncomingCallInfo, VideoEffectsConfig};
use zalo_media::screen::ScreenCapturer;
use zalo_protocol::context::{PC_USER_AGENT, create_pc_context};
use zalo_protocol::voip::events::{VoipEvent, parse_voip_events};
use zalo_protocol::voip::signalling::{AnswerCallParams, LogEndCallParams, Signalling};

use crate::devices;
use crate::host::{RtcHost, cached_short_uid, resolve_own_short_uid};
use crate::one_to_one::incoming::{CalleeCallParams, run_callee};
use crate::one_to_one::manager::{
    ActiveCall, CODEC_OPUS, CallManager, Cmd, IncomingCall, collect_p2p_candidates, collect_relays,
    emit, event_is_video, extract_short_uid_recursive, extract_str_field, find_str_deep_val,
    find_u64_rec, log, parse_relay_str, short_key, voip_event_sender_allowed,
};
use crate::one_to_one::outgoing::{OutgoingCallParams, run_outgoing};

/// Returns `true` when a VoIP signalling event originated from our own account
/// (`uid_from == "0"`, `uid_n == own_uid`, `uid_from == own_uid`, or `uid_from == own_short`).
pub(crate) fn is_self_call_event(ev: &VoipEvent, own_uid: &str, own_short: u32) -> bool {
    let uf = ev.uid_from.trim();
    let un = ev.uid_n.trim();
    let me = own_uid.trim();
    let short_str = (own_short != 0).then(|| own_short.to_string());
    uf == "0"
        || (!me.is_empty() && (un == me || uf == me))
        || short_str.as_deref().is_some_and(|s| uf == s)
}

/// Forward realtime VoIP WebSocket events to the active 1-on-1 call and manage `IncomingCall`.
pub fn handle_ws_event(host: &Arc<dyn RtcHost>, mgr: &Arc<CallManager>, v: &Value) {
    let events = parse_voip_events(v);
    if events.is_empty() {
        return;
    }
    if let Some(tx) = mgr.event_tx.lock().ok().and_then(|g| g.clone()) {
        let _ = tx.send(v.clone());
    }
    let Ok(snap) = host.session_snapshot() else {
        return;
    };
    let core_cfg = host.core_config();
    for ev in events {
        log(
            host.as_ref(),
            format!(
                "ws voip act={} call={:?} from={} n={}",
                ev.act, ev.call_id, ev.uid_from, ev.uid_n
            ),
        );
        let Some(cid) = ev.call_id.as_deref().and_then(|s| s.parse::<u64>().ok()) else {
            continue;
        };
        if mgr.call_id() == Some(cid) {
            continue;
        }
        match ev.act.as_str() {
            "end_call" | "cancel" => {
                if let Some(inc) = mgr.incoming().filter(|i| i.call_id == cid)
                    && (voip_event_sender_allowed(
                        &ev,
                        &inc.peer_uid,
                        &inc.peer_uid,
                        inc.peer_short,
                        &snap.uid,
                        inc.our_short,
                        true,
                    ) || is_self_call_event(&ev, &snap.uid, inc.our_short))
                {
                    mgr.clear_incoming(cid);
                    emit(
                        host.as_ref(),
                        CallSnapshot {
                            call_id: cid,
                            state: CallState::IncomingEnded,
                            ..CallSnapshot::default()
                        },
                    );
                }
            }
            "answer" => {
                if let Some(inc) = mgr.incoming().filter(|i| i.call_id == cid)
                    && mgr.call_id() != Some(cid)
                {
                    let our_short_str = (inc.our_short != 0).then(|| inc.our_short.to_string());
                    let un = ev.uid_n.trim();
                    let from_self = is_self_call_event(&ev, &snap.uid, inc.our_short)
                        || our_short_str.as_deref().is_some_and(|s| un == s);
                    if from_self {
                        mgr.clear_incoming(cid);
                        emit(
                            host.as_ref(),
                            CallSnapshot {
                                call_id: cid,
                                state: CallState::IncomingEnded,
                                reason: Some("answered_elsewhere".into()),
                                ..CallSnapshot::default()
                            },
                        );
                    }
                }
            }
            "ring_ring" => {
                // Outbound/callee ringback notifications never initiate an incoming call,
                // never trigger busy auto-decline, and never overwrite `our_short`.
                continue;
            }
            "request" => {
                let already = mgr.incoming().filter(|i| i.call_id == cid);
                let own_short_known = already
                    .as_ref()
                    .map(|i| i.our_short)
                    .filter(|&v| v != 0)
                    .or_else(|| cached_short_uid(host.as_ref()))
                    .unwrap_or(0);
                if is_self_call_event(&ev, &snap.uid, own_short_known) {
                    continue;
                }
                if let Some(prev) = already.as_ref()
                    && !voip_event_sender_allowed(
                        &ev,
                        &prev.peer_uid,
                        &prev.peer_uid,
                        prev.peer_short,
                        &snap.uid,
                        prev.our_short,
                        false,
                    )
                {
                    continue;
                }
                let busy_other = mgr.call_id().is_some()
                    || host.is_group_active()
                    || mgr.incoming().is_some_and(|i| i.call_id != cid);
                if busy_other {
                    let peer_uid = if !ev.uid_n.is_empty() {
                        ev.uid_n.clone()
                    } else {
                        ev.uid_from.clone()
                    };
                    let peer_short = ev.uid_from.parse::<u32>().unwrap_or_else(|_| {
                        extract_short_uid_recursive(&ev.data, &["uidFrom", "callerId", "fromId"])
                    });
                    let session = ev
                        .data
                        .get("session")
                        .and_then(|v| v.as_str())
                        .or_else(|| ev.str_param("session"))
                        .or_else(|| ev.str_param("sessId"))
                        .unwrap_or_default()
                        .to_string();
                    if !peer_uid.is_empty()
                        && let Ok(sig) = Signalling::new(&snap.service_map)
                    {
                        let snap2 = snap.clone();
                        let host2 = host.clone();
                        tokio::spawn(async move {
                            let mut ctx = create_pc_context(None);
                            ctx.uid = Some(snap2.uid.clone());
                            ctx.secret_key = Some(snap2.secret_key.clone());
                            ctx.imei = Some(snap2.imei.clone());
                            ctx.user_agent = Some(PC_USER_AGENT.into());
                            let r = sig
                                .answer(
                                    &ctx,
                                    &snap2.secret_key,
                                    &snap2.cookies,
                                    &AnswerCallParams {
                                        caller_id: &peer_uid,
                                        peer_short,
                                        call_id: cid,
                                        status: 2,
                                        codec: CODEC_OPUS,
                                        rtp: "",
                                        rtcp: "",
                                        session_id: &session,
                                        extend_data: None,
                                    },
                                )
                                .await;
                            log(
                                host2.as_ref(),
                                format!("callee busy auto-decline {cid} -> {:?}", r.is_ok()),
                            );
                        });
                    }
                    continue;
                }
                let was_ringing = already.is_some();
                // Never silently upgrade an already-ringing audio call to video without user consent.
                let video = if let Some(prev) = already.as_ref() {
                    prev.video
                } else {
                    event_is_video(&ev.params) || event_is_video(&ev.data)
                };
                let mut servers: Vec<String> = Vec::new();
                let mut add = |ip: &str| {
                    if !ip.is_empty() && !servers.iter().any(|s| s == ip) {
                        servers.push(ip.to_string());
                    }
                };
                for a in collect_relays(&ev.params)
                    .into_iter()
                    .chain(collect_relays(&ev.data))
                {
                    add(&a.to_string());
                }
                if let Some(prev) = &already {
                    for s in &prev.servers {
                        add(s);
                    }
                }
                for ip in &core_cfg.fallback_relays {
                    if let Some(addr) = parse_relay_str(ip) {
                        add(&addr.to_string());
                    }
                }
                let mut p2p: Vec<std::net::SocketAddr> =
                    already.as_ref().map(|i| i.p2p.clone()).unwrap_or_default();
                for a in collect_p2p_candidates(&ev.params)
                    .into_iter()
                    .chain(collect_p2p_candidates(&ev.data))
                {
                    if p2p.len() >= 16 {
                        break;
                    }
                    if !p2p.contains(&a) {
                        p2p.push(a);
                    }
                }
                let peer_short = ev.uid_from.parse::<u32>().unwrap_or_else(|_| {
                    extract_short_uid_recursive(&ev.data, &["uidFrom", "callerId", "fromId"])
                });
                let peer_short = if peer_short != 0 {
                    peer_short
                } else {
                    already.as_ref().map(|i| i.peer_short).unwrap_or(0)
                };
                let mut our_short = extract_short_uid_recursive(
                    &ev.data,
                    &["uidTo", "receiverId", "calleeId", "toId"],
                );
                if our_short == 0 {
                    our_short = already
                        .as_ref()
                        .map(|i| i.our_short)
                        .filter(|&v| v != 0)
                        .or_else(|| cached_short_uid(host.as_ref()))
                        .unwrap_or(0);
                }
                let caller_name =
                    extract_str_field(&ev.data, &["Dname", "dName", "callerName", "displayName"]);
                let caller_avatar = extract_str_field(&ev.data, &["avatar", "callerAvatar", "avt"]);
                let new_session = ev
                    .data
                    .get("session")
                    .and_then(|v| v.as_str())
                    .or_else(|| ev.str_param("session"))
                    .or_else(|| ev.str_param("sessId"))
                    .unwrap_or_default()
                    .to_string();
                let session = match already.as_ref() {
                    Some(prev) if prev.session.len() > new_session.len() => prev.session.clone(),
                    _ => new_session,
                };
                let new_srtp_key = {
                    let k1 = find_str_deep_val(&ev.params, &["srtpKey", "srtp_key", "mediaKey"]);
                    if !k1.is_empty() {
                        k1
                    } else {
                        find_str_deep_val(&ev.data, &["srtpKey", "srtp_key", "mediaKey"])
                    }
                };
                let srtp_key = if !new_srtp_key.is_empty() {
                    new_srtp_key
                } else {
                    already
                        .as_ref()
                        .map(|i| i.srtp_key.clone())
                        .unwrap_or_default()
                };
                let peer_srtp_mode = find_u64_rec(&ev.params, &["srtpMode"])
                    .or_else(|| find_u64_rec(&ev.data, &["srtpMode"]))
                    .map(|n| n as i64)
                    .unwrap_or_else(|| already.as_ref().map(|i| i.peer_srtp_mode).unwrap_or(-1));
                let peer_srtcp = find_u64_rec(&ev.params, &["srtcp"])
                    .or_else(|| find_u64_rec(&ev.data, &["srtcp"]))
                    .map(|n| n as i64)
                    .unwrap_or(-1);
                let peer_pkt_mode = find_u64_rec(&ev.params, &["packetMode"])
                    .or_else(|| find_u64_rec(&ev.data, &["packetMode"]))
                    .map(|n| n as i64)
                    .unwrap_or(-1);
                let sess_param_len = ev
                    .str_param("sessId")
                    .or_else(|| ev.str_param("session"))
                    .map(|s| s.len())
                    .unwrap_or(0);
                let sess_param_diff = ev
                    .str_param("sessId")
                    .or_else(|| ev.str_param("session"))
                    .is_some_and(|s| !s.is_empty() && s != session);
                let preview_relays: Vec<&str> =
                    servers.iter().take(3).map(String::as_str).collect();
                log(
                    host.as_ref(),
                    format!(
                        "callee incoming cid={cid} our_short={our_short} peer_short={peer_short} video={video} session={} srtp={} sess_param_len={} sess_diff={} srtp_mode={peer_srtp_mode} srtcp={peer_srtcp} pkt_mode={peer_pkt_mode} relays={preview_relays:?} p2p={}",
                        short_key(&session),
                        short_key(&srtp_key),
                        sess_param_len,
                        sess_param_diff,
                        p2p.len()
                    ),
                );
                let peer_uid = if !ev.uid_n.is_empty() {
                    ev.uid_n.clone()
                } else if let Some(prev) = already.as_ref().filter(|p| !p.peer_uid.is_empty()) {
                    prev.peer_uid.clone()
                } else {
                    ev.uid_from.clone()
                };
                let inc = IncomingCall {
                    call_id: cid,
                    peer_uid,
                    peer_short,
                    our_short,
                    video,
                    servers,
                    p2p,
                    session,
                    srtp_key,
                    peer_srtp_mode,
                };
                let installed = if let Ok(mut slot) = mgr.incoming.lock() {
                    if let Some(cur) = slot.as_ref()
                        && cur.call_id != cid
                    {
                        false
                    } else {
                        *slot = Some(inc.clone());
                        true
                    }
                } else {
                    false
                };
                if !installed {
                    continue;
                }
                if !was_ringing {
                    let snap = snap.clone();
                    let caller_long = inc.peer_uid.clone();
                    let host2 = host.clone();
                    let mgr2 = mgr.clone();
                    tokio::spawn(async move {
                        let resolved = resolve_own_short_uid(host2.as_ref()).await;
                        if resolved != 0
                            && let Ok(mut slot) = mgr2.incoming.lock()
                            && let Some(ref mut cur) = *slot
                            && cur.call_id == cid
                            && cur.our_short == 0
                        {
                            cur.our_short = resolved;
                        }
                        let mut ctx = create_pc_context(None);
                        ctx.uid = Some(snap.uid.clone());
                        ctx.secret_key = Some(snap.secret_key.clone());
                        ctx.imei = Some(snap.imei.clone());
                        ctx.user_agent = Some(PC_USER_AGENT.into());
                        match Signalling::new(&snap.service_map) {
                            Ok(sig) => {
                                let r = sig
                                    .ring_ring(
                                        &ctx,
                                        &snap.secret_key,
                                        &snap.cookies,
                                        &caller_long,
                                        cid,
                                    )
                                    .await;
                                log(
                                    host2.as_ref(),
                                    format!(
                                        "callee ringring {cid} -> {:?}",
                                        r.map(|v| v
                                            .get("error_code")
                                            .cloned()
                                            .unwrap_or(Value::Null))
                                    ),
                                );
                            }
                            Err(e) => log(host2.as_ref(), format!("callee ringring error: {e}")),
                        }
                    });
                    emit(
                        host.as_ref(),
                        CallSnapshot {
                            call_id: cid,
                            peer_uid: inc.peer_uid,
                            name: caller_name,
                            avatar: caller_avatar,
                            state: CallState::Incoming,
                            video: inc.video,
                            ..CallSnapshot::default()
                        },
                    );
                } else {
                    log(
                        host.as_ref(),
                        format!("callee updated session for call {cid} (request refresh)"),
                    );
                }
            }
            _ => {}
        }
    }
}

/// Start an outgoing 1-on-1 call. Returns `call_id`; subsequent state updates arrive via events.
pub fn invite(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<CallManager>,
    peer_uid: &str,
    video: bool,
) -> Result<u64, String> {
    if host.is_group_active() {
        return Err("another call is already active".into());
    }
    let call_id: u64 = rand::rng().random_range(1_000_000_000u64..2_000_000_000u64);
    let (tx, rx) = mpsc::unbounded_channel::<Cmd>();
    let muted = Arc::new(AtomicBool::new(false));
    let cam_on = Arc::new(AtomicBool::new(video));
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut cur = mgr.current.lock().map_err(|e| e.to_string())?;
        if cur.is_some() {
            return Err("another call is already active".into());
        }
        *cur = Some(ActiveCall {
            call_id,
            peer_uid: peer_uid.to_string(),
            cmd: tx,
            muted: muted.clone(),
            cam_on: cam_on.clone(),
            cancel: cancel.clone(),
        });
    }
    let snap = match host.session_snapshot() {
        Ok(s) => s,
        Err(e) => {
            if let Ok(mut cur) = mgr.current.lock() {
                *cur = None;
            }
            return Err(e);
        }
    };
    let (wtx, wrx) = mpsc::unbounded_channel::<Value>();
    if let Ok(mut slot) = mgr.event_tx.lock() {
        *slot = Some(wtx);
    }
    let host2 = host.clone();
    let peer = peer_uid.to_string();
    let mgr2 = mgr.clone();
    tokio::spawn(async move {
        let res = run_outgoing(OutgoingCallParams {
            host: host2.clone(),
            frames: mgr2.frames.clone(),
            snap,
            peer: peer.clone(),
            call_id,
            video,
            rx,
            muted,
            cam_on,
            cancel,
            ws_rx: wrx,
        })
        .await;
        let mut ours = false;
        if let Ok(mut cur) = mgr2.current.lock()
            && cur.as_ref().map(|c| c.call_id) == Some(call_id)
        {
            *cur = None;
            ours = true;
        }
        if ours && let Ok(mut slot) = mgr2.event_tx.lock() {
            *slot = None;
        }
        emit(
            host2.as_ref(),
            CallSnapshot {
                call_id,
                peer_uid: peer,
                state: CallState::Ended,
                error: res.err().map(|e| e.to_string()).unwrap_or_default(),
                ..CallSnapshot::default()
            },
        );
    });
    Ok(call_id)
}

pub fn accept(host: &Arc<dyn RtcHost>, mgr: &Arc<CallManager>, call_id: u64) -> Result<(), String> {
    accept_with_options(host, mgr, call_id, false)
}

pub fn accept_with_options(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<CallManager>,
    call_id: u64,
    cam_start_off: bool,
) -> Result<(), String> {
    if host.is_group_active() {
        return Err("another call is already active".into());
    }
    let inc = mgr
        .take_incoming(call_id)
        .ok_or("call is no longer ringing")?;
    let snap = match host.session_snapshot() {
        Ok(s) => s,
        Err(e) => {
            if let Ok(mut slot) = mgr.incoming.lock() {
                *slot = Some(inc);
            }
            return Err(e);
        }
    };
    let (tx, rx) = mpsc::unbounded_channel::<Cmd>();
    let muted = Arc::new(AtomicBool::new(false));
    let cam_on = Arc::new(AtomicBool::new(inc.video && !cam_start_off));
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut cur = mgr.current.lock().map_err(|e| e.to_string())?;
        if cur.is_some() {
            if let Ok(mut slot) = mgr.incoming.lock() {
                *slot = Some(inc);
            }
            return Err("another call is already active".into());
        }
        *cur = Some(ActiveCall {
            call_id,
            peer_uid: inc.peer_uid.clone(),
            cmd: tx,
            muted: muted.clone(),
            cam_on: cam_on.clone(),
            cancel: cancel.clone(),
        });
    }
    let (wtx, wrx) = mpsc::unbounded_channel::<Value>();
    if let Ok(mut slot) = mgr.event_tx.lock() {
        *slot = Some(wtx);
    }
    let host2 = host.clone();
    let mgr2 = mgr.clone();
    tokio::spawn(async move {
        let peer = inc.peer_uid.clone();
        let res = run_callee(CalleeCallParams {
            host: host2.clone(),
            frames: mgr2.frames.clone(),
            snap,
            inc,
            rx,
            muted,
            cam_on,
            cancel,
            ws_rx: wrx,
            cam_start_off,
        })
        .await;
        let mut ours = false;
        if let Ok(mut cur) = mgr2.current.lock()
            && cur.as_ref().map(|c| c.call_id) == Some(call_id)
        {
            *cur = None;
            ours = true;
        }
        if ours && let Ok(mut slot) = mgr2.event_tx.lock() {
            *slot = None;
        }
        emit(
            host2.as_ref(),
            CallSnapshot {
                call_id,
                peer_uid: peer,
                state: CallState::Ended,
                error: res.err().map(|e| e.to_string()).unwrap_or_default(),
                ..CallSnapshot::default()
            },
        );
    });
    Ok(())
}

/// Reject an incoming call (`402 answer` with `status = 3` plus `logendcall` `status = 160`).
pub fn decline(host: &Arc<dyn RtcHost>, mgr: &Arc<CallManager>, call_id: u64) {
    let Some(inc) = mgr.take_incoming(call_id) else {
        return;
    };
    let Ok(snap) = host.session_snapshot() else {
        return;
    };
    let Ok(sig) = Signalling::new(&snap.service_map) else {
        return;
    };
    let mut ctx = create_pc_context(None);
    ctx.uid = Some(snap.uid.clone());
    ctx.secret_key = Some(snap.secret_key.clone());
    ctx.imei = Some(snap.imei.clone());
    ctx.user_agent = Some(PC_USER_AGENT.into());
    let snap2 = snap.clone();
    let host2 = host.clone();
    tokio::spawn(async move {
        let peer_long = inc.peer_uid;
        let peer_short = inc.peer_short;
        let session = inc.session;
        if !peer_long.is_empty() {
            let r_ans = sig
                .answer(
                    &ctx,
                    &snap2.secret_key,
                    &snap2.cookies,
                    &AnswerCallParams {
                        caller_id: &peer_long,
                        peer_short,
                        call_id,
                        status: 3,
                        codec: CODEC_OPUS,
                        rtp: "",
                        rtcp: "",
                        session_id: &session,
                        extend_data: None,
                    },
                )
                .await;
            log(
                host2.as_ref(),
                format!("callee decline 402(status=3) -> {:?}", r_ans.is_ok()),
            );
            let _ = sig
                .log_end_call(
                    &ctx,
                    &snap2.secret_key,
                    &snap2.cookies,
                    &LogEndCallParams {
                        call_id,
                        partner_id: &peer_long,
                        status: 160,
                        logdata: "{}",
                        duration: 0,
                        role: 0,
                    },
                )
                .await;
        }
        emit(
            host2.as_ref(),
            CallSnapshot {
                call_id,
                state: CallState::IncomingEnded,
                ..CallSnapshot::default()
            },
        );
    });
}

pub fn hangup(mgr: &CallManager) -> bool {
    mgr.hangup()
}

pub fn mute(mgr: &CallManager, _call_id: u64, muted: bool) -> bool {
    mgr.set_mute(muted)
}

pub fn set_speaker_off(mgr: &CallManager, off: bool) -> bool {
    mgr.set_speaker_off(off)
}

pub fn set_camera(mgr: &CallManager, on: bool) -> bool {
    mgr.set_camera(on)
}

/// Toggle screen sharing in an active 1-on-1 call. Returns the new `sharing_screen` state.
pub async fn set_screen_share(mgr: &Arc<CallManager>, on: bool) -> Result<bool, String> {
    struct PendingGuard {
        mgr: Arc<CallManager>,
        armed: bool,
    }
    impl Drop for PendingGuard {
        fn drop(&mut self) {
            if self.armed {
                self.mgr.screen_share_pending.store(false, Ordering::SeqCst);
            }
        }
    }

    if !on {
        if mgr.stop_screen_share() {
            return Ok(false);
        }
        return Err("no active 1:1 call".into());
    }

    let Some(call_id) = mgr.call_id() else {
        return Err("no active 1:1 call".into());
    };
    if mgr
        .screen_share_pending
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("screen share picker is already open".into());
    }
    let mut guard = PendingGuard {
        mgr: mgr.clone(),
        armed: true,
    };

    let sess = ScreenCapturer::native()
        .start(1280, 15)
        .await
        .map_err(|e| format!("failed to start screen capture: {e}"))?;
    guard.armed = false;
    mgr.screen_share_pending.store(false, Ordering::SeqCst);

    match mgr.start_screen_share_cmd(call_id, sess.capture, sess.portal) {
        Ok(()) => Ok(true),
        Err((cap, portal)) => {
            cap.stop();
            if let Some(p) = portal {
                p.close().await;
            }
            Err("1:1 call has already ended".into())
        }
    }
}

pub fn set_audio_device(
    host: &dyn RtcHost,
    mgr: &CallManager,
    input: Option<String>,
    output: Option<String>,
) -> bool {
    devices::save_audio_device_pref(host.data_dir(), input.as_deref(), output.as_deref());
    mgr.set_audio_device(input, output)
}

pub fn set_noise_suppression(mgr: &CallManager, enabled: bool) -> bool {
    mgr.set_noise_suppression(enabled)
}

pub fn set_video_effects(mgr: &CallManager, effects: VideoEffectsConfig) -> bool {
    mgr.set_video_effects(effects)
}

pub fn incoming(mgr: &CallManager) -> Option<IncomingCallInfo> {
    mgr.incoming_info()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use serde_json::{Value, json};
    use zalo_domain::config::ZaloCoreConfig;
    use zalo_domain::events::DomainEvent;
    use zalo_domain::model::call::CallState;
    use zalo_protocol::voip::events::VoipEvent;

    use super::{handle_ws_event, is_self_call_event};
    use crate::host::{CallHistoryMsg, RtcHost, SessionSnapshot};
    use crate::one_to_one::manager::CallManager;

    struct CountingHost {
        dir: PathBuf,
        snap_calls: AtomicUsize,
        cfg_calls: AtomicUsize,
        short_uid: Mutex<Option<String>>,
        events: Mutex<Vec<DomainEvent>>,
    }

    impl RtcHost for CountingHost {
        fn data_dir(&self) -> &Path {
            &self.dir
        }
        fn session_snapshot(&self) -> Result<SessionSnapshot, String> {
            self.snap_calls.fetch_add(1, Ordering::SeqCst);
            Ok(SessionSnapshot {
                uid: "own_uid_100".into(),
                secret_key: "secret".into(),
                imei: "imei".into(),
                cookies: "zpw_sek=abc".into(),
                service_map: json!({}),
                zpw_ws: vec![],
            })
        }
        fn get_setting(&self, key: &str) -> Option<String> {
            (key == "short_uid")
                .then(|| self.short_uid.lock().unwrap().clone())
                .flatten()
        }
        fn set_setting(&self, key: &str, value: &str) {
            if key == "short_uid" {
                *self.short_uid.lock().unwrap() = Some(value.to_string());
            }
        }
        fn emit_event(&self, event: DomainEvent) {
            self.events.lock().unwrap().push(event);
        }
        fn record_group_call_log(&self, _msg: &CallHistoryMsg) -> bool {
            false
        }
        fn is_one_to_one_active(&self) -> bool {
            false
        }
        fn is_group_active(&self) -> bool {
            false
        }
        fn core_config(&self) -> ZaloCoreConfig {
            self.cfg_calls.fetch_add(1, Ordering::SeqCst);
            ZaloCoreConfig::default()
        }
    }

    #[tokio::test]
    async fn early_exit_self_filter_ring_ring_and_incoming_lifecycle() {
        for (uf, un, short, expect) in [
            ("0", "peer_1", 0u32, true),
            ("555", "own_uid_100", 0, true),
            ("own_uid_100", "peer_1", 0, true),
            ("444333", "peer_1", 444333, true),
            ("999", "peer_1", 0, false),
        ] {
            let ev = VoipEvent {
                act: "request".into(),
                call_id: Some("123".into()),
                uid_from: uf.into(),
                uid_n: un.into(),
                data: json!({}),
                params: json!({}),
            };
            assert_eq!(is_self_call_event(&ev, "own_uid_100", short), expect);
        }

        let dir = std::env::temp_dir().join(format!("zalo-rtc-ctrl-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let host = Arc::new(CountingHost {
            dir: dir.clone(),
            snap_calls: AtomicUsize::new(0),
            cfg_calls: AtomicUsize::new(0),
            short_uid: Mutex::new(Some("444333".into())),
            events: Mutex::new(Vec::new()),
        });
        let host_dyn: Arc<dyn RtcHost> = host.clone();
        let mgr = Arc::new(CallManager::default());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        *mgr.event_tx.lock().unwrap() = Some(tx);

        let send = |act: &str, uf: &str, un: &str, mut data: Value| {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("uidFrom".into(), Value::String(uf.into()));
                obj.insert("uidN".into(), Value::String(un.into()));
            }
            let frame = json!({"data": {"controls": [{"content": {"act_type": "voip", "act": act, "data": data.to_string()}}]}});
            handle_ws_event(&host_dyn, &mgr, &frame);
        };
        let last_state = || {
            host.events
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find_map(|e| match e {
                    DomainEvent::CallState(s) => Some((s.state, s.call_id, s.reason.clone())),
                    _ => None,
                })
        };

        handle_ws_event(
            &host_dyn,
            &mgr,
            &json!({"data": {"msgs": [{"uidFrom": "peer1", "idTo": "own_uid_100", "msgType": "webchat", "content": "hi"}]}}),
        );
        assert_eq!(
            (
                host.snap_calls.load(Ordering::SeqCst),
                host.cfg_calls.load(Ordering::SeqCst)
            ),
            (0, 0)
        );
        assert!(rx.try_recv().is_err());

        send(
            "ring_ring",
            "peer_short",
            "peer_uid_200",
            json!({"callId": "111222", "uidTo": 999888}),
        );
        for (uf, un) in [
            ("0", "peer_uid_200"),
            ("own_uid_100", "peer_uid_200"),
            ("444333", "peer_uid_200"),
            ("888777", "own_uid_100"),
        ] {
            send(
                "request",
                uf,
                un,
                json!({"callId": "111223", "uidTo": 777666}),
            );
        }
        assert!(mgr.incoming().is_none());
        assert!(last_state().is_none());
        assert_eq!(host.get_setting("short_uid").as_deref(), Some("444333"));

        send(
            "request",
            "555111",
            "peer_uid_200",
            json!({"callId": "333444", "uidTo": 444333, "Dname": "Alice"}),
        );
        let inc = mgr
            .incoming()
            .expect("peer request must create IncomingCall");
        assert_eq!(
            (inc.call_id, inc.peer_uid.as_str(), inc.our_short),
            (333444, "peer_uid_200", 444333)
        );
        assert_eq!(last_state(), Some((CallState::Incoming, 333444, None)));

        send("answer", "0", "own_uid_100", json!({"callId": "333444"}));
        assert!(mgr.incoming().is_none());
        assert_eq!(
            last_state(),
            Some((
                CallState::IncomingEnded,
                333444,
                Some("answered_elsewhere".into())
            ))
        );

        send(
            "request",
            "555111",
            "peer_uid_200",
            json!({"callId": "333445", "uidTo": 444333}),
        );
        assert!(mgr.incoming().is_some());
        send("cancel", "0", "own_uid_100", json!({"callId": "333445"}));
        assert!(mgr.incoming().is_none());
        assert_eq!(last_state(), Some((CallState::IncomingEnded, 333445, None)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
