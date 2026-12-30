//! Incoming 1-on-1 call signalling flow (callee relay handshake -> `402 answer`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::mpsc;
use zalo_domain::model::call::{CallSnapshot, CallState};
use zalo_protocol::context::{PC_USER_AGENT, create_pc_context};
use zalo_protocol::voip::relay::{InitParams, RelayClient};
use zalo_protocol::voip::signalling::{AnswerCallParams, Signalling};

use crate::frame_hub::FrameHub;
use crate::host::{RtcHost, SessionSnapshot, resolve_own_short_uid};
use crate::one_to_one::manager::{
    CODEC_OPUS, Cmd, IncomingCall, SetupTermCheck, answer_response_error_code,
    drain_setup_termination, emit, log, parse_relay_str, short_key, ws_event_terminates,
};
use crate::one_to_one::media_loop::{MediaLoopParams, media_loop};
use crate::one_to_one::signalling_flow::{EndCallParams, end_call_dur, extend_data, local_ip_for};

pub(crate) struct CalleeCallParams {
    pub host: Arc<dyn RtcHost>,
    pub frames: Arc<FrameHub>,
    pub snap: SessionSnapshot,
    pub inc: IncomingCall,
    pub rx: mpsc::UnboundedReceiver<Cmd>,
    pub muted: Arc<AtomicBool>,
    pub cam_on: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub ws_rx: mpsc::UnboundedReceiver<Value>,
    pub cam_start_off: bool,
}

pub(crate) async fn run_callee(params: CalleeCallParams) -> Result<(), Box<dyn std::error::Error>> {
    let CalleeCallParams {
        host,
        frames,
        snap,
        mut inc,
        mut rx,
        muted,
        cam_on,
        cancel,
        mut ws_rx,
        cam_start_off,
    } = params;
    let call_id = inc.call_id;
    let cid_str = call_id.to_string();
    let peer = inc.peer_uid.clone();
    frames.clear_prefix("1v1-");
    let mut ctx = create_pc_context(None);
    ctx.uid = Some(snap.uid.clone());
    ctx.secret_key = Some(snap.secret_key.clone());
    ctx.imei = Some(snap.imei.clone());
    ctx.user_agent = Some(PC_USER_AGENT.into());

    emit(
        host.as_ref(),
        CallSnapshot {
            call_id,
            peer_uid: peer.clone(),
            state: CallState::Connecting,
            video: inc.video,
            cam_on: inc.video && !cam_start_off,
            ..CallSnapshot::default()
        },
    );

    let sig = Signalling::new(&snap.service_map)?;

    if inc.our_short == 0 {
        if cancel.load(Ordering::Acquire) {
            return Ok(());
        }
        let host_uid = host.clone();
        let resolve_fut = resolve_own_short_uid(host_uid.as_ref());
        tokio::pin!(resolve_fut);
        inc.our_short = loop {
            tokio::select! {
                cmd = rx.recv() => {
                    if matches!(cmd, Some(Cmd::Hangup) | None) {
                        let sp = inc.peer_short.to_string();
                        end_call_dur(EndCallParams {
                            sig: &sig, ctx: &ctx, snap: &snap, call_id,
                            peer_long: &peer, peer_short: &sp, duration: 0, role: 0,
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
                            short_peer: &inc.peer_uid,
                            peer_short: inc.peer_short,
                            own_uid: &snap.uid,
                            own_short: inc.our_short,
                            acts: &["cancel", "end_call"],
                        };
                        if ws_event_terminates(&v, &term) {
                            return Ok(());
                        }
                    }
                }
                uid = &mut resolve_fut => break uid,
            }
        };
    }
    let session = if inc.session.len() >= 100 {
        inc.session.clone()
    } else {
        log(
            host.as_ref(),
            "callee missing caller session -> generating fallback",
        );
        zalo_protocol::voip::state_machine::random_session(152)
    };
    let addrs: Vec<std::net::SocketAddr> = inc
        .servers
        .iter()
        .filter_map(|s| parse_relay_str(s))
        .collect();
    if addrs.is_empty() {
        return Err("missing valid caller relay server".into());
    }
    log(
        host.as_ref(),
        format!(
            "callee call={} our_short={} peer_short={} relays={}",
            call_id,
            inc.our_short,
            inc.peer_short,
            addrs.len()
        ),
    );

    let addrs_bg = addrs.clone();
    let p2p_bg: Vec<std::net::SocketAddr> = inc
        .p2p
        .iter()
        .copied()
        .filter(crate::config::is_valid_p2p_addr)
        .take(16)
        .collect();
    let sess_bg = session.clone();
    let own_short = inc.our_short;
    let peer_short = inc.peer_short;
    let host_log = host.clone();
    let prep_task = tokio::task::spawn_blocking(
        move || -> Result<
            (
                RelayClient,
                zalo_protocol::voip::zrtc::RelayHandshake,
                Option<std::net::SocketAddr>,
            ),
            String,
        > {
            let mut relay = RelayClient::bind().map_err(|e| e.to_string())?;
            relay.set_p2p_side(1);
            if !p2p_bg.is_empty() {
                relay.set_p2p_candidates(p2p_bg.clone());
            }
            let caller_relay = addrs_bg[0];
            let hs = if own_short != 0 && peer_short != 0 && sess_bg.len() >= 100 {
                let primary = InitParams {
                    ssrc: own_short,
                    call_id: call_id as u32,
                    caller: peer_short,
                    session: &sess_bg,
                    mode: 2,
                    byte18: 0x0c,
                };
                match relay.handshake(&[caller_relay], &primary, Duration::from_millis(2500)) {
                    Ok(h) => {
                        log(
                            host_log.as_ref(),
                            format!(
                                "callee handshake ok stream={:02x?} server={:?}",
                                h.stream_id,
                                relay.server()
                            ),
                        );
                        Ok(h)
                    }
                    Err(e) => {
                        log(
                            host_log.as_ref(),
                            format!("callee primary handshake FAIL {e}; trying mode fallback"),
                        );
                        let variants = [(own_short, peer_short, 1u8), (own_short, peer_short, 2u8)];
                        let inits: Vec<InitParams<'_>> = variants
                            .iter()
                            .map(|(ssrc, caller, mode)| InitParams {
                                ssrc: *ssrc,
                                call_id: call_id as u32,
                                caller: *caller,
                                session: &sess_bg,
                                mode: *mode,
                                byte18: 0x0b,
                            })
                            .collect();
                        let mut alt = relay.handshake_multi(
                            &[caller_relay],
                            &inits,
                            Duration::from_millis(1800),
                        );
                        if alt.is_err() && addrs_bg.len() > 1 {
                            alt = relay.handshake_multi(
                                &addrs_bg,
                                &inits,
                                Duration::from_millis(2500),
                            );
                        }
                        alt.map_err(|e2| e2.to_string())
                    }
                }
            } else {
                Err(format!(
                    "missing valid short_uid (own={own_short}, peer={peer_short})"
                ))
            };
            let hs = hs?;
            let public = relay.peer().or_else(|| relay.public_endpoint().ok());
            Ok((relay, hs, public))
        },
    );

    let (relay, hs, public) = {
        tokio::pin!(prep_task);
        loop {
            if cancel.load(Ordering::Acquire) {
                let sp = inc.peer_short.to_string();
                end_call_dur(EndCallParams {
                    sig: &sig,
                    ctx: &ctx,
                    snap: &snap,
                    call_id,
                    peer_long: &peer,
                    peer_short: &sp,
                    duration: 0,
                    role: 0,
                })
                .await;
                return Ok(());
            }
            tokio::select! {
                cmd = rx.recv() => {
                    if matches!(cmd, Some(Cmd::Hangup) | None) {
                        let sp = inc.peer_short.to_string();
                        end_call_dur(EndCallParams {
                            sig: &sig, ctx: &ctx, snap: &snap, call_id,
                            peer_long: &peer, peer_short: &sp, duration: 0, role: 0,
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
                            short_peer: &inc.peer_uid,
                            peer_short: inc.peer_short,
                            own_uid: &snap.uid,
                            own_short: inc.our_short,
                            acts: &["cancel", "end_call"],
                        };
                        if ws_event_terminates(&v, &term) {
                            return Ok(());
                        }
                    }
                }
                res = &mut prep_task => {
                    match res {
                        Ok(Ok(tuple)) => break tuple,
                        Ok(Err(e)) => {
                            let sp = inc.peer_short.to_string();
                            end_call_dur(EndCallParams {
                                sig: &sig, ctx: &ctx, snap: &snap, call_id,
                                peer_long: &peer, peer_short: &sp, duration: 0, role: 0,
                            }).await;
                            return Err(e.into());
                        }
                        Err(e) => return Err(format!("callee prep panicked: {e}").into()),
                    }
                }
            }
        }
    };

    let selected = relay.server().unwrap_or(addrs[0]);
    log(
        host.as_ref(),
        format!("callee answer -> relay {selected} public={public:?}"),
    );
    let ext = extend_data(
        &[json!({
            "rtpaddr": selected.to_string(),
            "rtcpaddr": selected.to_string(),
            "rtpIPv6": "",
            "rtcpIPv6": "",
        })],
        &local_ip_for(selected),
        relay.local_port()?,
        public,
        inc.video,
    );
    let rtp_str = selected.to_string();
    let answer_params = AnswerCallParams {
        caller_id: &peer,
        peer_short: inc.peer_short,
        call_id,
        status: 0,
        codec: CODEC_OPUS,
        rtp: &rtp_str,
        rtcp: &rtp_str,
        session_id: &session,
        extend_data: Some(&ext),
    };
    let resp = {
        let ans_fut = sig.answer(&ctx, &snap.secret_key, &snap.cookies, &answer_params);
        tokio::pin!(ans_fut);
        loop {
            if cancel.load(Ordering::Acquire) {
                let sp = inc.peer_short.to_string();
                end_call_dur(EndCallParams {
                    sig: &sig,
                    ctx: &ctx,
                    snap: &snap,
                    call_id,
                    peer_long: &peer,
                    peer_short: &sp,
                    duration: 0,
                    role: 0,
                })
                .await;
                return Ok(());
            }
            tokio::select! {
                cmd = rx.recv() => {
                    if matches!(cmd, Some(Cmd::Hangup) | None) {
                        let sp = inc.peer_short.to_string();
                        end_call_dur(EndCallParams {
                            sig: &sig, ctx: &ctx, snap: &snap, call_id,
                            peer_long: &peer, peer_short: &sp, duration: 0, role: 0,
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
                            short_peer: &inc.peer_uid,
                            peer_short: inc.peer_short,
                            own_uid: &snap.uid,
                            own_short: inc.our_short,
                            acts: &["cancel", "end_call"],
                        };
                        if ws_event_terminates(&v, &term) {
                            return Ok(());
                        }
                    }
                }
                ans = &mut ans_fut => break ans?,
            }
        }
    };
    let code = answer_response_error_code(&resp);
    log(
        host.as_ref(),
        format!(
            "callee answer sent sess={} code={code}",
            short_key(&session),
        ),
    );
    if code != 0 {
        let sp = inc.peer_short.to_string();
        end_call_dur(EndCallParams {
            sig: &sig,
            ctx: &ctx,
            snap: &snap,
            call_id,
            peer_long: &peer,
            peer_short: &sp,
            duration: 0,
            role: 0,
        })
        .await;
        return Err(format!("answer error {code}").into());
    }

    let term = SetupTermCheck {
        cancel: &cancel,
        cid: &cid_str,
        peer: &peer,
        short_peer: &inc.peer_uid,
        peer_short: inc.peer_short,
        own_uid: &snap.uid,
        own_short: inc.our_short,
        acts: &["cancel", "end_call"],
    };
    if drain_setup_termination(&term, &mut rx, &mut ws_rx) {
        let sp = inc.peer_short.to_string();
        end_call_dur(EndCallParams {
            sig: &sig,
            ctx: &ctx,
            snap: &snap,
            call_id,
            peer_long: &peer,
            peer_short: &sp,
            duration: 0,
            role: 0,
        })
        .await;
        return Ok(());
    }

    let callee_extra_key = (!inc.srtp_key.is_empty()).then_some(inc.srtp_key.clone());
    media_loop(MediaLoopParams {
        host,
        frames,
        sig,
        ctx,
        snap,
        call_id,
        peer,
        short_peer: inc.peer_uid,
        relay,
        _hs: hs,
        session,
        remote_alt: callee_extra_key,
        own_srtp: None,
        extra_cand: None,
        peer_short: inc.peer_short,
        local_ssrc: inc.our_short,
        rx,
        muted,
        cam_on_flag: cam_on,
        cancel,
        ws_rx,
        is_caller: false,
        video: inc.video,
        cam_start_off,
    })
    .await
}
