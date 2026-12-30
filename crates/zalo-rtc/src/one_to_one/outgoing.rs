//! Outgoing 1-on-1 call signalling flow (`requestcall` -> pre-offer relay -> `send_request` -> answer).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;
use zalo_domain::model::call::{CallSnapshot, CallState};
use zalo_protocol::context::{PC_USER_AGENT, create_pc_context};
use zalo_protocol::http;
use zalo_protocol::voip::events::parse_voip_events;
use zalo_protocol::voip::relay::{InitParams, RelayClient};
use zalo_protocol::voip::signalling::{SendCallRequestParams, Signalling};
use zalo_protocol::voip::srtp::SESSION_KEY_LEN;
use zalo_protocol::voip::state_machine::parse_request_call_response;

use crate::config;
use crate::frame_hub::FrameHub;
use crate::host::{RtcHost, SessionSnapshot, save_short_uid_for_uid};
use crate::one_to_one::manager::{
    CODEC_OPUS, Cmd, SetupTermCheck, call_engine_redact, collect_p2p_candidates, collect_relays,
    drain_setup_termination, emit, find_str_deep_val, find_str_rec, log, parse_relay_str,
    short_key, voip_event_sender_allowed, ws_event_terminates,
};
use crate::one_to_one::media_loop::{MediaLoopParams, media_loop};
pub(crate) use crate::one_to_one::signalling_flow::extend_data;
use crate::one_to_one::signalling_flow::{EndCallParams, end_call_dur, local_ip_for};

pub(crate) struct OutgoingCallParams {
    pub host: Arc<dyn RtcHost>,
    pub frames: Arc<FrameHub>,
    pub snap: SessionSnapshot,
    pub peer: String,
    pub call_id: u64,
    pub video: bool,
    pub rx: mpsc::UnboundedReceiver<Cmd>,
    pub muted: Arc<AtomicBool>,
    pub cam_on: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub ws_rx: mpsc::UnboundedReceiver<Value>,
}

pub(crate) async fn run_outgoing(
    params: OutgoingCallParams,
) -> Result<(), Box<dyn std::error::Error>> {
    let OutgoingCallParams {
        host,
        frames,
        snap,
        peer,
        call_id,
        video,
        mut rx,
        muted,
        cam_on,
        cancel,
        mut ws_rx,
    } = params;
    let cid_str = call_id.to_string();
    let mut ctx = create_pc_context(None);
    ctx.uid = Some(snap.uid.clone());
    ctx.secret_key = Some(snap.secret_key.clone());
    ctx.imei = Some(snap.imei.clone());
    ctx.user_agent = Some(PC_USER_AGENT.into());

    frames.clear_prefix("1v1-");
    emit(
        host.as_ref(),
        CallSnapshot {
            call_id,
            peer_uid: peer.clone(),
            state: CallState::Calling,
            video,
            ..CallSnapshot::default()
        },
    );

    let sig = Signalling::new(&snap.service_map)?;
    let resp = {
        let req_params = zalo_protocol::voip::signalling::RequestCallParams {
            callee_id: &peer,
            call_id,
            codec: "[]",
            type_request: if video { 3 } else { 1 },
        };
        let req_fut = sig.request_call(&ctx, &snap.secret_key, &snap.cookies, &req_params);
        tokio::pin!(req_fut);
        loop {
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            tokio::select! {
                cmd = rx.recv() => {
                    if matches!(cmd, Some(Cmd::Hangup) | None) {
                        return Ok(());
                    }
                }
                res = &mut req_fut => break res?,
            }
        }
    };
    let data = parse_request_call_response(&resp);
    let session = data
        .session
        .clone()
        .ok_or("requestcall response missing sessId")?;
    let rtp = data
        .rtp
        .clone()
        .ok_or("requestcall response missing rtpIP")?;
    let server_key = data.srtp_key.clone();
    log(
        host.as_ref(),
        format!(
            "caller media key from zrtc_config: {}",
            server_key
                .as_deref()
                .map(short_key)
                .unwrap_or_else(|| "none".into()),
        ),
    );
    if config::load(host.data_dir()).verbose_answer {
        let mut rv = resp.clone();
        call_engine_redact(&mut rv);
        let cut: String = rv.to_string().chars().take(8000).collect();
        log(
            host.as_ref(),
            format!("caller requestcall resp(redacted 8000c)={cut}"),
        );
    }
    let short_peer = data.to_id.clone().unwrap_or_else(|| peer.clone());
    let own_short: u32 = data
        .from_id
        .as_deref()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    save_short_uid_for_uid(host.as_ref(), &snap.uid, own_short);
    let peer_short: u32 = data
        .to_id
        .as_deref()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);

    let relay_addr: std::net::SocketAddr = rtp.parse()?;
    if !config::is_valid_relay_addr(&relay_addr) {
        return Err("requestcall returned invalid relay address".into());
    }
    let mut addrs: Vec<std::net::SocketAddr> = data
        .servers
        .iter()
        .filter_map(|s| parse_relay_str(s))
        .collect();
    if let Some(pos) = addrs.iter().position(|a| a == &relay_addr) {
        addrs.remove(pos);
    }
    addrs.insert(0, relay_addr);
    log(
        host.as_ref(),
        format!(
            "caller requestcall cid={call_id} own_short={own_short} peer_short={peer_short} video={video} addrs={addrs:?} sess={} rtp={rtp}",
            short_key(&session),
        ),
    );

    let addrs_bg = addrs.clone();
    let sess_bg = session.clone();
    type PreOfferResult = (
        RelayClient,
        Result<zalo_protocol::voip::zrtc::RelayHandshake, String>,
        Option<std::net::SocketAddr>,
    );
    let prep_task = tokio::task::spawn_blocking(move || -> Result<PreOfferResult, String> {
        let mut relay = RelayClient::bind().map_err(|e| e.to_string())?;
        let primary_mode = if video { 2 } else { 1 };
        let init = InitParams {
            ssrc: own_short,
            call_id: call_id as u32,
            caller: peer_short,
            session: &sess_bg,
            mode: primary_mode,
            byte18: 0x0b,
        };
        let mut hs = relay
            .handshake(&addrs_bg, &init, Duration::from_millis(3000))
            .map_err(|e| e.to_string());
        if hs.is_err() && !video {
            let init_alt = InitParams {
                ssrc: own_short,
                call_id: call_id as u32,
                caller: peer_short,
                session: &sess_bg,
                mode: 2,
                byte18: 0x0b,
            };
            hs = relay
                .handshake(&addrs_bg, &init_alt, Duration::from_millis(3000))
                .map_err(|e| e.to_string());
        }
        let public = relay.peer().or_else(|| relay.public_endpoint().ok());
        Ok((relay, hs, public))
    });
    let (mut relay, mut hs, public) = {
        tokio::pin!(prep_task);
        loop {
            if cancel.load(Ordering::Acquire) {
                end_call_dur(EndCallParams {
                    sig: &sig,
                    ctx: &ctx,
                    snap: &snap,
                    call_id,
                    peer_long: &peer,
                    peer_short: &short_peer,
                    duration: 0,
                    role: 1,
                })
                .await;
                return Ok(());
            }
            tokio::select! {
                cmd = rx.recv() => {
                    if matches!(cmd, Some(Cmd::Hangup) | None) {
                        end_call_dur(EndCallParams {
                            sig: &sig, ctx: &ctx, snap: &snap, call_id,
                            peer_long: &peer, peer_short: &short_peer, duration: 0, role: 1,
                        }).await;
                        return Ok(());
                    }
                }
                v = ws_rx.recv() => {
                    if let Some(v) = v {
                        let term = SetupTermCheck {
                            cancel: &cancel,
                            cid: &cid_str,
                            peer: &peer,
                            short_peer: &short_peer,
                            peer_short,
                            own_uid: &snap.uid,
                            own_short,
                            acts: &["end_call", "cancel", "reject", "busy"],
                        };
                        if ws_event_terminates(&v, &term) {
                            return Ok(());
                        }
                    }
                }
                res = &mut prep_task => {
                    break res.map_err(|e| format!("pre-offer task failed: {e}"))??;
                }
            }
        }
    };

    let selected = relay.server().unwrap_or(relay_addr);
    log(
        host.as_ref(),
        format!(
            "caller pre-offer selected={selected} hs_ok={} public={public:?}",
            hs.is_ok()
        ),
    );
    let servers_json = vec![json!({
        "rtpaddr": selected.to_string(),
        "rtcpaddr": selected.to_string(),
        "rtpIPv6": "",
        "rtcpIPv6": "",
    })];
    let ext = extend_data(
        &servers_json,
        &local_ip_for(selected),
        relay.local_port()?,
        public,
        video,
    );
    let rtp_str = selected.to_string();
    let send_resp = {
        let send_params = SendCallRequestParams {
            callee_id: &peer,
            call_id,
            rtp: &rtp_str,
            rtcp: &rtp_str,
            codec: CODEC_OPUS,
            session: &session,
            extend_data: Some(&ext),
        };
        let send_fut = sig.send_request(&ctx, &snap.secret_key, &snap.cookies, &send_params);
        tokio::pin!(send_fut);
        loop {
            if cancel.load(Ordering::Acquire) {
                end_call_dur(EndCallParams {
                    sig: &sig,
                    ctx: &ctx,
                    snap: &snap,
                    call_id,
                    peer_long: &peer,
                    peer_short: &short_peer,
                    duration: 0,
                    role: 1,
                })
                .await;
                return Ok(());
            }
            tokio::select! {
                cmd = rx.recv() => {
                    if matches!(cmd, Some(Cmd::Hangup) | None) {
                        end_call_dur(EndCallParams {
                            sig: &sig, ctx: &ctx, snap: &snap, call_id,
                            peer_long: &peer, peer_short: &short_peer, duration: 0, role: 1,
                        }).await;
                        return Ok(());
                    }
                }
                v = ws_rx.recv() => {
                    if let Some(v) = v {
                        let term = SetupTermCheck {
                            cancel: &cancel,
                            cid: &cid_str,
                            peer: &peer,
                            short_peer: &short_peer,
                            peer_short,
                            own_uid: &snap.uid,
                            own_short,
                            acts: &["end_call", "cancel", "reject", "busy"],
                        };
                        if ws_event_terminates(&v, &term) {
                            return Ok(());
                        }
                    }
                }
                res = &mut send_fut => break res?,
            }
        }
    };
    if config::load(host.data_dir()).verbose_answer {
        let mut sv = send_resp.clone();
        call_engine_redact(&mut sv);
        let cut: String = sv.to_string().chars().take(3000).collect();
        log(
            host.as_ref(),
            format!("caller send_request resp(redacted 3000c)={cut}"),
        );
    }
    emit(
        host.as_ref(),
        CallSnapshot {
            call_id,
            peer_uid: peer.clone(),
            state: CallState::Ringing,
            video,
            ..CallSnapshot::default()
        },
    );

    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let mut remote_session: Option<String> = None;
    let mut answer_srtp: Option<String> = None;
    let mut ans_relays: Vec<std::net::SocketAddr> = Vec::new();
    let mut ans_p2p: Vec<std::net::SocketAddr> = Vec::new();
    let dbg_cfg = config::load(host.data_dir());
    log(
        host.as_ref(),
        format!(
            "caller dbg mode={} custom={} verbose={} ours={}",
            dbg_cfg.key_mode,
            short_key(&dbg_cfg.custom_key),
            dbg_cfg.verbose_answer,
            short_key(&session),
        ),
    );
    while remote_session.is_none() {
        if cancel.load(Ordering::Acquire) {
            end_call_dur(EndCallParams {
                sig: &sig,
                ctx: &ctx,
                snap: &snap,
                call_id,
                peer_long: &peer,
                peer_short: &short_peer,
                duration: 0,
                role: 1,
            })
            .await;
            return Ok(());
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            end_call_dur(EndCallParams {
                sig: &sig,
                ctx: &ctx,
                snap: &snap,
                call_id,
                peer_long: &peer,
                peer_short: &short_peer,
                duration: 0,
                role: 1,
            })
            .await;
            return Err("ring timeout waiting for answer".into());
        }
        tokio::select! {
            cmd = rx.recv() => {
                if matches!(cmd, Some(Cmd::Hangup) | None) {
                    end_call_dur(EndCallParams {
                        sig: &sig, ctx: &ctx, snap: &snap, call_id,
                        peer_long: &peer, peer_short: &short_peer, duration: 0, role: 1,
                    }).await;
                    return Ok(());
                }
            }
            v = tokio::time::timeout(left, ws_rx.recv()) => {
                let Some(v) = (match v { Ok(Some(v)) => Some(v), _ => None }) else {
                    end_call_dur(EndCallParams {
                        sig: &sig, ctx: &ctx, snap: &snap, call_id,
                        peer_long: &peer, peer_short: &short_peer, duration: 0, role: 1,
                    }).await;
                    return Err("realtime connection lost".into());
                };
                for ev in parse_voip_events(&v) {
                    if ev.call_id.as_deref() != Some(cid_str.as_str()) {
                        continue;
                    }
                    let allow_own_sync = matches!(ev.act.as_str(), "cancel" | "end_call");
                    if !voip_event_sender_allowed(
                        &ev,
                        &peer,
                        &short_peer,
                        peer_short,
                        &snap.uid,
                        own_short,
                        allow_own_sync,
                    ) {
                        continue;
                    }
                    if matches!(ev.act.as_str(), "answer" | "ring_ring" | "request") {
                        let early = {
                            let l = find_str_deep_val(&ev.params, &["srtpKey", "srtp_key", "mediaKey"]);
                            if !l.is_empty() {
                                l
                            } else {
                                find_str_deep_val(&ev.data, &["srtpKey", "srtp_key", "mediaKey"])
                            }
                        };
                        if early.len() >= 30 && Some(early.clone()) != answer_srtp {
                            log(
                                host.as_ref(),
                                format!("early key candidate act={} key={}", ev.act, short_key(&early)),
                            );
                            if answer_srtp.is_none() {
                                answer_srtp = Some(early);
                            }
                        }
                    }
                    if ev.act == "answer" {
                        let status = ev.u64_param("status").unwrap_or(0);
                        if status != 0 {
                            log(host.as_ref(), format!("caller declined/busy status={status}"));
                            return Err(if status == 3 {
                                "peer declined call"
                            } else {
                                "peer is busy"
                            }.into());
                        }
                        for a in collect_relays(&ev.params)
                            .into_iter()
                            .chain(collect_relays(&ev.data))
                        {
                            if addrs.contains(&a) && !ans_relays.contains(&a) {
                                ans_relays.push(a);
                            }
                        }
                        for a in collect_p2p_candidates(&ev.params)
                            .into_iter()
                            .chain(collect_p2p_candidates(&ev.data))
                        {
                            if ans_p2p.len() >= 8 {
                                break;
                            }
                            if !ans_p2p.contains(&a) {
                                ans_p2p.push(a);
                            }
                        }
                        let deep_srtp = {
                            let s1 = find_str_rec(&ev.params, &["srtpKey", "srtp_key"]);
                            if !s1.is_empty() {
                                s1
                            } else {
                                find_str_rec(&ev.data, &["srtpKey", "srtp_key"])
                            }
                        };
                        let deep_srtp = if deep_srtp.is_empty() {
                            let s = find_str_deep_val(&ev.params, &["srtpKey", "srtp_key", "mediaKey"]);
                            if s.is_empty() {
                                find_str_deep_val(&ev.data, &["srtpKey", "srtp_key", "mediaKey"])
                            } else {
                                s
                            }
                        } else {
                            deep_srtp
                        };
                        let deep_sess = {
                            let s1 = find_str_rec(&ev.params, &["sessId", "session", "session_id"]);
                            if !s1.is_empty() {
                                s1
                            } else {
                                find_str_rec(&ev.data, &["sessId", "session", "session_id"])
                            }
                        };
                        log(
                            host.as_ref(),
                            format!(
                                "caller answer status={status} ans_relays={ans_relays:?} ans_p2p={ans_p2p:?} selected={selected} srtp={} sess={} sess_diff={}",
                                short_key(&deep_srtp),
                                short_key(&deep_sess),
                                !deep_sess.is_empty() && deep_sess != session,
                            ),
                        );
                        if dbg_cfg.verbose_answer {
                            let mut pv = ev.params.clone();
                            let mut dv = ev.data.clone();
                            call_engine_redact(&mut pv);
                            call_engine_redact(&mut dv);
                            let raw = json!({"params": pv, "data": dv}).to_string();
                            let cut: String = raw.chars().take(1500).collect();
                            log(host.as_ref(), format!("caller answer raw(redacted 1500c)={cut}"));
                        }
                        remote_session = if !deep_sess.is_empty() {
                            Some(deep_sess)
                        } else {
                            Some(session.clone())
                        };
                        answer_srtp = if deep_srtp.len() >= 30 {
                            Some(deep_srtp)
                        } else {
                            None
                        };
                    }
                    if matches!(ev.act.as_str(), "end_call" | "cancel" | "reject" | "busy") {
                        return Ok(());
                    }
                }
            }
        }
    }
    let remote_session_str = remote_session.ok_or("answer missing sessId")?;
    let peer_sess_opt = (remote_session_str.len() >= SESSION_KEY_LEN
        && remote_session_str != session)
        .then_some(remote_session_str);
    let has_own_srtp = server_key
        .as_deref()
        .is_some_and(|k| k.len() >= SESSION_KEY_LEN && k != session);
    let custom_opt = (dbg_cfg.custom_key.len() >= SESSION_KEY_LEN).then_some(dbg_cfg.custom_key);
    let remote_alt: Option<String> = match dbg_cfg.key_mode.as_str() {
        "force_ours" => None,
        "force_peer_sess" => peer_sess_opt,
        "force_answer_srtp" => answer_srtp.clone(),
        "force_custom" => custom_opt.clone(),
        "try_all" => answer_srtp
            .clone()
            .or_else(|| (!has_own_srtp).then_some(peer_sess_opt).flatten())
            .or(custom_opt.clone()),
        _ => answer_srtp
            .clone()
            .or_else(|| (!has_own_srtp).then_some(peer_sess_opt).flatten()),
    };
    let extra_candidate: Option<String> = if dbg_cfg.key_mode == "try_all" {
        custom_opt
    } else {
        None
    };

    {
        let ack_payload =
            json!({"calleeId": peer, "callId": call_id, "status": 0, "imei": snap.imei});
        let ack_fut = http::pc_get_with_cookies(
            &ctx,
            &snap.secret_key,
            &sig.host,
            "/api/voicecall/answerack",
            &ack_payload,
            Some(&snap.cookies),
        );
        tokio::pin!(ack_fut);
        loop {
            if cancel.load(Ordering::Acquire) {
                end_call_dur(EndCallParams {
                    sig: &sig,
                    ctx: &ctx,
                    snap: &snap,
                    call_id,
                    peer_long: &peer,
                    peer_short: &short_peer,
                    duration: 0,
                    role: 1,
                })
                .await;
                return Ok(());
            }
            tokio::select! {
                cmd = rx.recv() => {
                    if matches!(cmd, Some(Cmd::Hangup) | None) {
                        end_call_dur(EndCallParams {
                            sig: &sig, ctx: &ctx, snap: &snap, call_id,
                            peer_long: &peer, peer_short: &short_peer, duration: 0, role: 1,
                        }).await;
                        return Ok(());
                    }
                }
                v = ws_rx.recv() => {
                    if let Some(v) = v {
                        let term = SetupTermCheck {
                            cancel: &cancel,
                            cid: &cid_str,
                            peer: &peer,
                            short_peer: &short_peer,
                            peer_short,
                            own_uid: &snap.uid,
                            own_short,
                            acts: &["end_call", "cancel", "reject", "busy"],
                        };
                        if ws_event_terminates(&v, &term) {
                            return Ok(());
                        }
                    }
                }
                _ = &mut ack_fut => break,
            }
        }
    }

    if let Some(&target_relay) = ans_relays.first()
        && relay.server() != Some(target_relay)
    {
        log(
            host.as_ref(),
            format!("caller switching to callee relay: {target_relay} (pool={ans_relays:?})"),
        );
        let sess2 = session.clone();
        let pool = ans_relays.clone();
        let switch_task = tokio::task::spawn_blocking(
            move || -> Result<
                (
                    RelayClient,
                    Result<zalo_protocol::voip::zrtc::RelayHandshake, String>,
                ),
                String,
            > {
                let mut r2 = RelayClient::bind().map_err(|e| e.to_string())?;
                let primary = InitParams {
                    ssrc: own_short,
                    call_id: call_id as u32,
                    caller: peer_short,
                    session: &sess2,
                    mode: if video { 2 } else { 1 },
                    byte18: 0x0b,
                };
                let mut h2 = r2
                    .handshake(&pool[..1], &primary, Duration::from_secs(4))
                    .map_err(|e| e.to_string());
                if h2.is_err() {
                    let variants = [(own_short, peer_short, 2u8), (own_short, peer_short, 1u8)];
                    let inits: Vec<InitParams<'_>> = variants
                        .iter()
                        .map(|(ssrc, caller, mode)| InitParams {
                            ssrc: *ssrc,
                            call_id: call_id as u32,
                            caller: *caller,
                            session: &sess2,
                            mode: *mode,
                            byte18: 0x0b,
                        })
                        .collect();
                    h2 = r2
                        .handshake_multi(&pool[..1], &inits, Duration::from_secs(3))
                        .map_err(|e| e.to_string());
                    if h2.is_err() && pool.len() > 1 {
                        h2 = r2
                            .handshake_multi(&pool, &inits, Duration::from_secs(4))
                            .map_err(|e| e.to_string());
                    }
                }
                Ok((r2, h2))
            },
        );
        let switch_res = {
            tokio::pin!(switch_task);
            loop {
                if cancel.load(Ordering::Acquire) {
                    end_call_dur(EndCallParams {
                        sig: &sig,
                        ctx: &ctx,
                        snap: &snap,
                        call_id,
                        peer_long: &peer,
                        peer_short: &short_peer,
                        duration: 0,
                        role: 1,
                    })
                    .await;
                    return Ok(());
                }
                tokio::select! {
                    cmd = rx.recv() => {
                        if matches!(cmd, Some(Cmd::Hangup) | None) {
                            end_call_dur(EndCallParams {
                                sig: &sig, ctx: &ctx, snap: &snap, call_id,
                                peer_long: &peer, peer_short: &short_peer, duration: 0, role: 1,
                            }).await;
                            return Ok(());
                        }
                    }
                    v = ws_rx.recv() => {
                        if let Some(v) = v {
                            let term = SetupTermCheck {
                                cancel: &cancel,
                                cid: &cid_str,
                                peer: &peer,
                                short_peer: &short_peer,
                                peer_short,
                                own_uid: &snap.uid,
                                own_short,
                                acts: &["end_call", "cancel", "reject", "busy"],
                            };
                            if ws_event_terminates(&v, &term) {
                                return Ok(());
                            }
                        }
                    }
                    res = &mut switch_task => break res,
                }
            }
        };
        if let Ok(Ok((new_relay, new_hs))) = switch_res {
            match &new_hs {
                Ok(h) => {
                    log(
                        host.as_ref(),
                        format!(
                            "caller switched relay OK stream={:02x?} server={:?}",
                            h.stream_id,
                            new_relay.server()
                        ),
                    );
                    relay = new_relay;
                    hs = new_hs;
                }
                Err(e) => {
                    log(
                        host.as_ref(),
                        format!(
                            "caller switched relay FAIL ({e}), keeping {:?}",
                            relay.server()
                        ),
                    );
                }
            }
        }
    }
    if !ans_p2p.is_empty() {
        relay.set_p2p_candidates(ans_p2p);
    }
    if hs.is_err() {
        let sess3 = session.clone();
        let mut addrs3 = ans_relays;
        for a in addrs {
            if !addrs3.contains(&a) {
                addrs3.push(a);
            }
        }
        let retry_task = tokio::task::spawn_blocking(move || {
            let variants = [
                (own_short, peer_short, if video { 2u8 } else { 1u8 }),
                (own_short, peer_short, 2u8),
                (own_short, peer_short, 1u8),
            ];
            let inits: Vec<InitParams<'_>> = variants
                .iter()
                .map(|(ssrc, caller, mode)| InitParams {
                    ssrc: *ssrc,
                    call_id: call_id as u32,
                    caller: *caller,
                    session: &sess3,
                    mode: *mode,
                    byte18: 0x0b,
                })
                .collect();
            let h = relay
                .handshake_multi(&addrs3, &inits, Duration::from_secs(5))
                .map_err(|e| e.to_string());
            (relay, h)
        });
        let (r3, h3) = {
            tokio::pin!(retry_task);
            loop {
                if cancel.load(Ordering::Acquire) {
                    end_call_dur(EndCallParams {
                        sig: &sig,
                        ctx: &ctx,
                        snap: &snap,
                        call_id,
                        peer_long: &peer,
                        peer_short: &short_peer,
                        duration: 0,
                        role: 1,
                    })
                    .await;
                    return Ok(());
                }
                tokio::select! {
                    cmd = rx.recv() => {
                        if matches!(cmd, Some(Cmd::Hangup) | None) {
                            end_call_dur(EndCallParams {
                                sig: &sig, ctx: &ctx, snap: &snap, call_id,
                                peer_long: &peer, peer_short: &short_peer, duration: 0, role: 1,
                            }).await;
                            return Ok(());
                        }
                    }
                    v = ws_rx.recv() => {
                        if let Some(v) = v {
                            let term = SetupTermCheck {
                                cancel: &cancel,
                                cid: &cid_str,
                                peer: &peer,
                                short_peer: &short_peer,
                                peer_short,
                                own_uid: &snap.uid,
                                own_short,
                                acts: &["end_call", "cancel", "reject", "busy"],
                            };
                            if ws_event_terminates(&v, &term) {
                                return Ok(());
                            }
                        }
                    }
                    res = &mut retry_task => {
                        break res.map_err(|e| format!("handshake retry failed: {e}"))?;
                    }
                }
            }
        };
        relay = r3;
        hs = h3;
    }
    let hs = match hs {
        Ok(h) => h,
        Err(e) => {
            end_call_dur(EndCallParams {
                sig: &sig,
                ctx: &ctx,
                snap: &snap,
                call_id,
                peer_long: &peer,
                peer_short: &short_peer,
                duration: 0,
                role: 1,
            })
            .await;
            return Err(e.into());
        }
    };
    let term = SetupTermCheck {
        cancel: &cancel,
        cid: &cid_str,
        peer: &peer,
        short_peer: &short_peer,
        peer_short,
        own_uid: &snap.uid,
        own_short,
        acts: &["end_call", "cancel", "reject", "busy"],
    };
    if drain_setup_termination(&term, &mut rx, &mut ws_rx) {
        end_call_dur(EndCallParams {
            sig: &sig,
            ctx: &ctx,
            snap: &snap,
            call_id,
            peer_long: &peer,
            peer_short: &short_peer,
            duration: 0,
            role: 1,
        })
        .await;
        return Ok(());
    }
    media_loop(MediaLoopParams {
        host,
        frames,
        sig,
        ctx,
        snap,
        call_id,
        peer,
        short_peer,
        relay,
        _hs: hs,
        session,
        remote_alt,
        own_srtp: server_key,
        extra_cand: extra_candidate,
        peer_short,
        local_ssrc: own_short,
        rx,
        muted,
        cam_on_flag: cam_on,
        cancel,
        ws_rx,
        is_caller: true,
        video,
        cam_start_off: false,
    })
    .await
}
