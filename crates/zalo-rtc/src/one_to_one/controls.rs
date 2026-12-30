//! 1-on-1 call user controls and WebSocket VoIP event dispatch.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use rand::RngExt as _;
use serde_json::Value;
use tokio::sync::mpsc;
use zalo_domain::model::call::{CallSnapshot, CallState, IncomingCallInfo, VideoEffectsConfig};
use zalo_media::screen::ScreenCapturer;
use zalo_protocol::context::{PC_USER_AGENT, create_pc_context};
use zalo_protocol::voip::events::parse_voip_events;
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

/// Forward realtime VoIP WebSocket events to the active 1-on-1 call and manage `IncomingCall`.
pub fn handle_ws_event(host: &Arc<dyn RtcHost>, mgr: &Arc<CallManager>, v: &Value) {
    if let Some(tx) = mgr.event_tx.lock().ok().and_then(|g| g.clone()) {
        let _ = tx.send(v.clone());
    }
    let Ok(snap) = host.session_snapshot() else {
        return;
    };
    let core_cfg = host.core_config();
    for ev in parse_voip_events(v) {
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
                    && voip_event_sender_allowed(
                        &ev,
                        &inc.peer_uid,
                        &inc.peer_uid,
                        inc.peer_short,
                        &snap.uid,
                        inc.our_short,
                        true,
                    )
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
                    let uf = ev.uid_from.trim();
                    let un = ev.uid_n.trim();
                    let from_self = (!snap.uid.is_empty() && (uf == snap.uid || un == snap.uid))
                        || our_short_str.as_deref().is_some_and(|s| uf == s || un == s);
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
            "request" | "ring_ring" => {
                let already = mgr.incoming().filter(|i| i.call_id == cid);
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
                        format!("callee updated session for call {cid} (ring_ring -> request)"),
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
