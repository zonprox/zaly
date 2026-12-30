//! Active 1-on-1 VoIP media loop and in-call control/WS event handling.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::mpsc;
use zalo_domain::events::DomainEvent;
use zalo_domain::model::call::{CallSnapshot, CallState};
use zalo_media::audio::AudioEngine;
use zalo_media::screen::PortalCastSession;
use zalo_protocol::context::Context;
use zalo_protocol::voip::events::parse_voip_events;
use zalo_protocol::voip::relay::RelayClient;
use zalo_protocol::voip::signalling::Signalling;
use zalo_protocol::voip::srtp::SESSION_KEY_LEN;
use zalo_protocol::voip::transport::MediaTransport;
use zalo_protocol::voip::zrtc::RelayHandshake;

use crate::devices;
use crate::frame_hub::FrameHub;
use crate::host::{RtcHost, SessionSnapshot};
use crate::one_to_one::manager::{
    Cmd, SetupTermCheck, drain_setup_termination, emit, find_str_deep_val, find_u64_rec, log,
    short_key, voip_event_sender_allowed,
};
use crate::one_to_one::media_threads::{
    RtcpThreadParams, RxThreadParams, spawn_media_rx, spawn_opus_tx, spawn_p2p_keepalive,
    spawn_rtcp_maintenance,
};
use crate::one_to_one::signalling_flow::{
    EndCallParams, end_call_dur, send_call_conf, send_request_audio2video, send_share_screen,
};
use crate::one_to_one::video_pipeline::{
    CameraErrorCallback, Capture1v1Params, start_capture_with_preview_checked,
    start_stream_with_preview, start_video_pipe,
};

pub(crate) struct MediaLoopParams {
    pub host: Arc<dyn RtcHost>,
    pub frames: Arc<FrameHub>,
    pub sig: Signalling,
    pub ctx: Context,
    pub snap: SessionSnapshot,
    pub call_id: u64,
    pub peer: String,
    pub short_peer: String,
    pub relay: RelayClient,
    pub _hs: RelayHandshake,
    pub session: String,
    pub remote_alt: Option<String>,
    pub own_srtp: Option<String>,
    pub extra_cand: Option<String>,
    pub peer_short: u32,
    pub local_ssrc: u32,
    pub rx: mpsc::UnboundedReceiver<Cmd>,
    pub muted: Arc<AtomicBool>,
    pub cam_on_flag: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
    pub ws_rx: mpsc::UnboundedReceiver<Value>,
    pub is_caller: bool,
    pub video: bool,
    pub cam_start_off: bool,
}

fn format_redacted_params(params: &Value) -> String {
    let mut safe = params.clone();
    super::manager::call_engine_redact(&mut safe);
    super::manager::redact_long_strings(&mut safe);
    let raw = safe.to_string();
    let mut cut: String = raw.chars().take(512).collect();
    if raw.chars().count() > 512 {
        cut.push_str("...");
    }
    cut
}

pub(crate) fn sync_cam_on_from_flag(
    sharing_screen: bool,
    cam_on: &mut bool,
    cam_on_flag: &AtomicBool,
) {
    if !sharing_screen && *cam_on && !cam_on_flag.load(Ordering::Acquire) {
        *cam_on = false;
    }
}

pub(crate) async fn media_loop(params: MediaLoopParams) -> Result<(), Box<dyn std::error::Error>> {
    let MediaLoopParams {
        host,
        frames,
        sig,
        ctx,
        snap,
        call_id,
        peer,
        short_peer,
        mut relay,
        _hs: _,
        session,
        remote_alt,
        own_srtp,
        extra_cand,
        peer_short,
        local_ssrc,
        mut rx,
        muted,
        cam_on_flag,
        cancel,
        mut ws_rx,
        is_caller,
        video,
        cam_start_off,
    } = params;

    let cid_str = call_id.to_string();
    let term_check = SetupTermCheck {
        cancel: &cancel,
        cid: &cid_str,
        peer: &peer,
        short_peer: &short_peer,
        peer_short,
        own_uid: &snap.uid,
        own_short: local_ssrc,
        acts: &["end_call", "cancel", "reject", "busy"],
    };
    if drain_setup_termination(&term_check, &mut rx, &mut ws_rx) {
        end_call_dur(EndCallParams {
            sig: &sig,
            ctx: &ctx,
            snap: &snap,
            call_id,
            peer_long: &peer,
            peer_short: &short_peer,
            duration: 0,
            role: if is_caller { 1 } else { 0 },
        })
        .await;
        return Ok(());
    }

    let media_addr = relay.server().ok_or("relay handshake not completed")?;
    relay.set_own_ssrc(local_ssrc);
    if !is_caller {
        relay.set_register_ssrc(local_ssrc);
    }
    let relay = Arc::new(relay);
    if relay.stream_id() != Some([0, 0, 0, 0]) {
        let _ = relay.send_stream_register(&session);
    }

    // Enforce local SSRC separation (`X-99044fbf09`): never adopt `peer_short` as outbound
    // `ssrc_relay` when `local_ssrc` is known and distinct.
    let ssrc_relay = if is_caller {
        let r = relay.register_ssrc();
        if r != 0 && (local_ssrc == 0 || r != peer_short || peer_short == local_ssrc) {
            r
        } else {
            local_ssrc
        }
    } else {
        local_ssrc
    };
    let dedicated_remote = remote_alt
        .as_deref()
        .filter(|k| k.len() >= SESSION_KEY_LEN && *k != session.as_str());
    let dedicated_own = own_srtp
        .as_deref()
        .filter(|k| k.len() >= SESSION_KEY_LEN && *k != session.as_str());
    let has_dedicated_key = dedicated_remote.is_some() || dedicated_own.is_some();
    let primary_srtp = dedicated_remote
        .or(dedicated_own)
        .unwrap_or(session.as_str());
    let transport = Arc::new(MediaTransport::new(
        relay.clone(),
        media_addr,
        primary_srtp,
        local_ssrc,
        ssrc_relay,
    )?);
    transport.set_remote(primary_srtp, peer_short)?;
    if has_dedicated_key {
        if let (Some(rk), Some(ok)) = (dedicated_remote, dedicated_own)
            && rk != ok
        {
            transport.set_remote_alt(ok);
        }
        // SECURITY (`X-29dbe2b422`): NEVER fall back to or register candidates derived from the
        // UDP-exposed `session` token when a dedicated TLS-signaled `srtpKey` is present.
        log(
            host.as_ref(),
            format!(
                "media start is_caller={is_caller} video={video} primary={} dedicated=true peer_short={peer_short} local_ssrc={local_ssrc}",
                short_key(primary_srtp),
            ),
        );
    } else {
        // WIRE-PROTOCOL INTEROP (`F-11bc3b2f14`): legacy peer/server without dedicated `srtpKey`
        // uses `session`; bound strictly by `probe_decrypt_fallback` packet-#0 lock.
        transport.register_session_candidates(&session, None);
        log(
            host.as_ref(),
            format!(
                "media start is_caller={is_caller} video={video} primary={} dedicated=false peer_short={peer_short} local_ssrc={local_ssrc}",
                short_key(primary_srtp),
            ),
        );
    }
    if let Some(ex) = extra_cand
        .as_deref()
        .filter(|s| s.len() >= SESSION_KEY_LEN && *s != session.as_str())
    {
        transport.register_session_candidates("", Some(ex));
        log(
            host.as_ref(),
            format!("media extra candidate registered {}", short_key(ex)),
        );
    }

    let (mic_dev, spk_dev) = devices::preferred_audio_devices(host.data_dir());
    let noise_suppression = host.noise_suppression_enabled();
    let mut audio =
        match AudioEngine::start_with_noise_suppression(&mic_dev, &spk_dev, noise_suppression) {
            Ok(a) => {
                log(
                    host.as_ref(),
                    format!("audio started mic={mic_dev} spk={spk_dev} ns={noise_suppression}"),
                );
                a
            }
            Err(e) if mic_dev != "default" || spk_dev != "default" => {
                log(
                    host.as_ref(),
                    format!("audio fallback default (mic={mic_dev} spk={spk_dev} err={e})"),
                );
                AudioEngine::start_with_noise_suppression("default", "default", noise_suppression)?
            }
            Err(e) => return Err(e.into()),
        };
    let audio_muted = audio.muted_flag();
    audio_muted.store(muted.load(Ordering::Relaxed), Ordering::Relaxed);
    let captured = audio.take_captured().ok_or("failed to open microphone")?;
    let sent = Arc::new(AtomicU64::new(0));
    let recvd = Arc::new(AtomicU64::new(0));

    let stop = Arc::new(AtomicBool::new(false));
    let video_active = Arc::new(AtomicBool::new(video));
    let peer_video_expected = Arc::new(AtomicBool::new(video));
    let reset_video_asm = Arc::new(AtomicBool::new(false));
    cam_on_flag.store(video && !cam_start_off, Ordering::Release);

    spawn_rtcp_maintenance(RtcpThreadParams {
        relay: relay.clone(),
        transport: transport.clone(),
        stop: stop.clone(),
        cam_flag: cam_on_flag.clone(),
        vid_flag: video_active.clone(),
        peer_vid_flag: peer_video_expected.clone(),
        session: session.clone(),
    });
    spawn_p2p_keepalive(relay.clone(), stop.clone());
    spawn_opus_tx(transport.clone(), stop.clone(), sent.clone(), captured);

    let peer_ended = Arc::new(AtomicBool::new(false));
    let mut cam_on = video && !cam_start_off;
    let mut speaker_off = false;
    let mut cam_stop: Option<Arc<AtomicBool>> = None;
    let video_effects = Arc::new(Mutex::new(host.video_effects()));
    let (cam_err_tx, mut cam_err_rx) = mpsc::unbounded_channel::<String>();
    let make_cam_err_cb = |flag: &Arc<AtomicBool>,
                           tx: &mpsc::UnboundedSender<String>,
                           cs: &Arc<AtomicBool>|
     -> CameraErrorCallback {
        let flag = flag.clone();
        let tx = tx.clone();
        let cs = cs.clone();
        Arc::new(move |reason: String| {
            if !cs.load(Ordering::Relaxed) {
                flag.store(false, Ordering::Release);
                let _ = tx.send(reason);
            }
        })
    };
    if video {
        if cam_start_off {
            send_call_conf(&sig, &ctx, &snap, &peer, call_id, false, false).await;
        }
        if cam_on {
            let cs = Arc::new(AtomicBool::new(false));
            let cb = make_cam_err_cb(&cam_on_flag, &cam_err_tx, &cs);
            start_capture_with_preview_checked(Capture1v1Params {
                host: host.clone(),
                frames: frames.clone(),
                call_id,
                transport: transport.clone(),
                stop: cs.clone(),
                fps: 20,
                effects: video_effects.clone(),
                on_camera_error: Some(cb),
            });
            cam_stop = Some(cs);
            send_call_conf(&sig, &ctx, &snap, &peer, call_id, false, true).await;
        }
    }

    let video_out = Arc::new(Mutex::new(if video {
        let tx = start_video_pipe(host.clone(), frames.clone(), call_id, stop.clone());
        log(
            host.as_ref(),
            format!("video decoder initialized, cam_on={cam_on}"),
        );
        tx
    } else {
        None
    }));

    spawn_media_rx(RxThreadParams {
        host: host.clone(),
        call_id,
        transport: transport.clone(),
        relay: relay.clone(),
        stop: stop.clone(),
        incoming: audio.incoming.clone(),
        video_out: video_out.clone(),
        vid_flag: video_active.clone(),
        recvd: recvd.clone(),
        peer_ended: peer_ended.clone(),
        peer_video_expected: peer_video_expected.clone(),
        reset_video_asm: reset_video_asm.clone(),
    });

    if drain_setup_termination(&term_check, &mut rx, &mut ws_rx) {
        stop.store(true, Ordering::Relaxed);
        if let Some(cs) = cam_stop.take() {
            cs.store(true, Ordering::Relaxed);
        }
        frames.clear_prefix("1v1-");
        transport.send_bye();
        audio.stop();
        end_call_dur(EndCallParams {
            sig: &sig,
            ctx: &ctx,
            snap: &snap,
            call_id,
            peer_long: &peer,
            peer_short: &short_peer,
            duration: 0,
            role: if is_caller { 1 } else { 0 },
        })
        .await;
        return Ok(());
    }

    let mut is_muted = muted.load(Ordering::Relaxed);
    let mut sharing_screen = false;
    let mut peer_muted = false;
    let mut cam_before_screen = false;
    let mut screen_stop: Option<Arc<AtomicBool>> = None;
    let mut screen_portal: Option<PortalCastSession> = None;
    let mut last_peer_rx = 0u64;
    let mut silent_secs = 0u32;

    sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
    emit(
        host.as_ref(),
        CallSnapshot {
            call_id,
            peer_uid: peer.clone(),
            state: CallState::Connected,
            video,
            cam_on,
            sharing_screen,
            peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
            peer_muted,
            muted: is_muted,
            speaker_off,
            ..CallSnapshot::default()
        },
    );

    let started = std::time::Instant::now();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut late_keys_seen: HashSet<String> = HashSet::new();

    loop {
        tokio::select! {
            _ = tick.tick() => {
                sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                if peer_ended.load(Ordering::Relaxed) {
                    break;
                }
                let cur_rx = relay.peer_rx_packets() + recvd.load(Ordering::Relaxed);
                if cur_rx == last_peer_rx {
                    silent_secs = silent_secs.saturating_add(1);
                    let limit = if cur_rx > 0 { 12 } else { 16 };
                    if silent_secs >= limit {
                        log(
                            host.as_ref(),
                            format!(
                                "watchdog {silent_secs}s: no peer media (sent={} recv={} peer_rx={}) -> hanging up",
                                sent.load(Ordering::Relaxed),
                                recvd.load(Ordering::Relaxed),
                                relay.peer_rx_packets()
                            ),
                        );
                        break;
                    }
                } else {
                    last_peer_rx = cur_rx;
                    silent_secs = 0;
                }
                let secs = started.elapsed().as_secs();
                if secs.is_multiple_of(5) {
                    log(
                        host.as_ref(),
                        format!(
                            "media {}s sent={} recv={} peer_rx={} p2p={:?} {} {}",
                            secs,
                            sent.load(Ordering::Relaxed),
                            recvd.load(Ordering::Relaxed),
                            relay.peer_rx_packets(),
                            relay.p2p_peer(),
                            relay.rx_kind_summary(),
                            transport.rx_diag_summary(),
                        ),
                    );
                }
                emit(
                    host.as_ref(),
                    CallSnapshot {
                        call_id,
                        peer_uid: peer.clone(),
                        state: CallState::Connected,
                        video: video_active.load(Ordering::Relaxed),
                        cam_on,
                        sharing_screen,
                        peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
                        peer_muted,
                        muted: is_muted,
                        speaker_off,
                        seconds: started.elapsed().as_secs(),
                        sent_packets: sent.load(Ordering::Relaxed),
                        recv_packets: recvd.load(Ordering::Relaxed),
                        ..CallSnapshot::default()
                    },
                );
            }
            cmd = rx.recv() => {
                match cmd {
                    Some(Cmd::Hangup) | None => break,
                    Some(Cmd::Mute(m)) => {
                        sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                        is_muted = m;
                        audio_muted.store(m, Ordering::Relaxed);
                        audio.set_muted(m);
                        send_call_conf(&sig, &ctx, &snap, &peer, call_id, is_muted, cam_on).await;
                        emit(
                            host.as_ref(),
                            CallSnapshot {
                                call_id,
                                peer_uid: peer.clone(),
                                state: CallState::Connected,
                                video: video_active.load(Ordering::Relaxed),
                                cam_on,
                                sharing_screen,
                                peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
                                peer_muted,
                                muted: m,
                                speaker_off,
                                seconds: started.elapsed().as_secs(),
                                sent_packets: sent.load(Ordering::Relaxed),
                                recv_packets: recvd.load(Ordering::Relaxed),
                                ..CallSnapshot::default()
                            },
                        );
                    }
                    Some(Cmd::SpeakerOff(off)) => {
                        sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                        speaker_off = off;
                        audio.set_speaker_off(off);
                        emit(
                            host.as_ref(),
                            CallSnapshot {
                                call_id,
                                peer_uid: peer.clone(),
                                state: CallState::Connected,
                                video: video_active.load(Ordering::Relaxed),
                                cam_on,
                                sharing_screen,
                                peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
                                peer_muted,
                                muted: is_muted,
                                speaker_off,
                                seconds: started.elapsed().as_secs(),
                                sent_packets: sent.load(Ordering::Relaxed),
                                recv_packets: recvd.load(Ordering::Relaxed),
                                ..CallSnapshot::default()
                            },
                        );
                    }
                    Some(Cmd::Camera(on)) => {
                        sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                        if sharing_screen {
                            if let Some(ss) = screen_stop.take() {
                                ss.store(true, Ordering::Relaxed);
                            }
                            if let Some(p) = screen_portal.take() {
                                p.close().await;
                            }
                            sharing_screen = false;
                            cam_before_screen = false;
                            cam_on = false;
                            send_share_screen(host.as_ref(), &sig, &ctx, &snap, &peer, call_id, false).await;
                        }
                        let upgrading_from_voice = on && !video_active.load(Ordering::Relaxed);
                        if on && !cam_on {
                            let cs = Arc::new(AtomicBool::new(false));
                            cam_on_flag.store(true, Ordering::Release);
                            let cb = make_cam_err_cb(&cam_on_flag, &cam_err_tx, &cs);
                            start_capture_with_preview_checked(Capture1v1Params {
                                host: host.clone(),
                                frames: frames.clone(),
                                call_id,
                                transport: transport.clone(),
                                stop: cs.clone(),
                                fps: 20,
                                effects: video_effects.clone(),
                                on_camera_error: Some(cb),
                            });
                            cam_stop = Some(cs);
                            cam_on = true;
                        } else if !on && cam_on {
                            if let Some(cs) = cam_stop.take() {
                                cs.store(true, Ordering::Relaxed);
                            }
                            cam_on = false;
                        }
                        if upgrading_from_voice {
                            if let Ok(mut vo) = video_out.lock()
                                && vo.is_none()
                            {
                                *vo = start_video_pipe(
                                    host.clone(),
                                    frames.clone(),
                                    call_id,
                                    stop.clone(),
                                );
                            }
                            video_active.store(true, Ordering::Relaxed);
                            send_request_audio2video(host.as_ref(), &sig, &ctx, &snap, &peer, call_id, 1).await;
                            transport.send_pli();
                        }
                        sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                        cam_on_flag.store(cam_on, Ordering::Relaxed);
                        let _ = relay.send_req_forward_camera(cam_on, 0);
                        send_call_conf(&sig, &ctx, &snap, &peer, call_id, is_muted, cam_on).await;
                        sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                        emit(
                            host.as_ref(),
                            CallSnapshot {
                                call_id,
                                peer_uid: peer.clone(),
                                state: CallState::Connected,
                                video: video_active.load(Ordering::Relaxed),
                                cam_on,
                                sharing_screen,
                                peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
                                peer_muted,
                                muted: is_muted,
                                speaker_off,
                                seconds: started.elapsed().as_secs(),
                                sent_packets: sent.load(Ordering::Relaxed),
                                recv_packets: recvd.load(Ordering::Relaxed),
                                ..CallSnapshot::default()
                            },
                        );
                    }
                    Some(Cmd::ScreenShareStart { capture, portal }) => {
                        if !sharing_screen {
                            cam_before_screen = cam_on;
                        }
                        if let Some(cs) = cam_stop.take() {
                            cs.store(true, Ordering::Relaxed);
                        }
                        if let Some(ss) = screen_stop.take() {
                            ss.store(true, Ordering::Relaxed);
                        }
                        if let Some(old_p) = std::mem::replace(&mut screen_portal, portal) {
                            old_p.close().await;
                        }
                        let upgrading_from_voice = !video_active.load(Ordering::Relaxed);
                        if upgrading_from_voice {
                            if let Ok(mut vo) = video_out.lock()
                                && vo.is_none()
                            {
                                *vo = start_video_pipe(
                                    host.clone(),
                                    frames.clone(),
                                    call_id,
                                    stop.clone(),
                                );
                            }
                            video_active.store(true, Ordering::Relaxed);
                            send_request_audio2video(host.as_ref(), &sig, &ctx, &snap, &peer, call_id, 1).await;
                            transport.send_pli();
                        }
                        let ss = Arc::new(AtomicBool::new(false));
                        start_stream_with_preview(
                            host.clone(),
                            frames.clone(),
                            call_id,
                            transport.clone(),
                            ss.clone(),
                            15,
                            capture,
                        );
                        screen_stop = Some(ss);
                        sharing_screen = true;
                        cam_on = true;
                        cam_on_flag.store(true, Ordering::Relaxed);
                        let _ = relay.send_req_forward_camera(true, 0);
                        send_call_conf(&sig, &ctx, &snap, &peer, call_id, is_muted, true).await;
                        send_share_screen(host.as_ref(), &sig, &ctx, &snap, &peer, call_id, true).await;
                        emit(
                            host.as_ref(),
                            CallSnapshot {
                                call_id,
                                peer_uid: peer.clone(),
                                state: CallState::Connected,
                                video: true,
                                cam_on,
                                sharing_screen: true,
                                peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
                                peer_muted,
                                muted: is_muted,
                                speaker_off,
                                seconds: started.elapsed().as_secs(),
                                sent_packets: sent.load(Ordering::Relaxed),
                                recv_packets: recvd.load(Ordering::Relaxed),
                                ..CallSnapshot::default()
                            },
                        );
                    }
                    Some(Cmd::ScreenShareStop) => {
                        if sharing_screen {
                            if let Some(ss) = screen_stop.take() {
                                ss.store(true, Ordering::Relaxed);
                            }
                            if let Some(p) = screen_portal.take() {
                                p.close().await;
                            }
                            sharing_screen = false;
                            send_share_screen(host.as_ref(), &sig, &ctx, &snap, &peer, call_id, false).await;
                            if cam_before_screen {
                                cam_before_screen = false;
                                let cs = Arc::new(AtomicBool::new(false));
                                cam_on_flag.store(true, Ordering::Release);
                                let cb = make_cam_err_cb(&cam_on_flag, &cam_err_tx, &cs);
                                start_capture_with_preview_checked(Capture1v1Params {
                                    host: host.clone(),
                                    frames: frames.clone(),
                                    call_id,
                                    transport: transport.clone(),
                                    stop: cs.clone(),
                                    fps: 20,
                                    effects: video_effects.clone(),
                                    on_camera_error: Some(cb),
                                });
                                cam_stop = Some(cs);
                                cam_on = true;
                            } else {
                                cam_on = false;
                            }
                            sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                            cam_on_flag.store(cam_on, Ordering::Relaxed);
                            let _ = relay.send_req_forward_camera(cam_on, 0);
                            send_call_conf(&sig, &ctx, &snap, &peer, call_id, is_muted, cam_on).await;
                            sync_cam_on_from_flag(sharing_screen, &mut cam_on, &cam_on_flag);
                            emit(
                                host.as_ref(),
                                CallSnapshot {
                                    call_id,
                                    peer_uid: peer.clone(),
                                    state: CallState::Connected,
                                    video: video_active.load(Ordering::Relaxed),
                                    cam_on,
                                    sharing_screen: false,
                                    peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
                                    peer_muted,
                                    muted: is_muted,
                                    speaker_off,
                                    seconds: started.elapsed().as_secs(),
                                    sent_packets: sent.load(Ordering::Relaxed),
                                    recv_packets: recvd.load(Ordering::Relaxed),
                                    ..CallSnapshot::default()
                                },
                            );
                        }
                    }
                    Some(Cmd::SetDevice { input, output }) => {
                        if let Some(inp) = input {
                            audio.set_input_device(&inp);
                        }
                        if let Some(outp) = output {
                            audio.set_output_device(&outp);
                        }
                    }
                    Some(Cmd::SetNoiseSuppression(enabled)) => {
                        audio.set_noise_suppression(enabled);
                    }
                    Some(Cmd::SetVideoEffects(next)) => {
                        let prev_pipeline = video_effects
                            .lock()
                            .map(|g| g.needs_pixel_pipeline())
                            .unwrap_or(false);
                        let next_pipeline = next.needs_pixel_pipeline();
                        if let Ok(mut guard) = video_effects.lock() {
                            *guard = next;
                        }
                        if cam_on && !sharing_screen && prev_pipeline != next_pipeline {
                            if let Some(cs) = cam_stop.take() {
                                cs.store(true, Ordering::Relaxed);
                            }
                            tokio::time::sleep(Duration::from_millis(120)).await;
                            let cs = Arc::new(AtomicBool::new(false));
                            cam_on_flag.store(true, Ordering::Release);
                            let cb = make_cam_err_cb(&cam_on_flag, &cam_err_tx, &cs);
                            start_capture_with_preview_checked(Capture1v1Params {
                                host: host.clone(),
                                frames: frames.clone(),
                                call_id,
                                transport: transport.clone(),
                                stop: cs.clone(),
                                fps: 20,
                                effects: video_effects.clone(),
                                on_camera_error: Some(cb),
                            });
                            cam_stop = Some(cs);
                        }
                    }
                }
            }
            Some(_reason) = cam_err_rx.recv() => {
                if !sharing_screen {
                    cam_on = false;
                    cam_on_flag.store(false, Ordering::Release);
                    if let Some(cs) = cam_stop.take() {
                        cs.store(true, Ordering::Relaxed);
                    }
                    let _ = relay.send_req_forward_camera(false, 0);
                    send_call_conf(&sig, &ctx, &snap, &peer, call_id, is_muted, false).await;
                    emit(
                        host.as_ref(),
                        CallSnapshot {
                            call_id,
                            peer_uid: peer.clone(),
                            state: CallState::Connected,
                            video: video_active.load(Ordering::Relaxed),
                            cam_on: false,
                            sharing_screen: false,
                            peer_cam_on: peer_video_expected.load(Ordering::Relaxed),
                            peer_muted,
                            muted: is_muted,
                            speaker_off,
                            seconds: started.elapsed().as_secs(),
                            sent_packets: sent.load(Ordering::Relaxed),
                            recv_packets: recvd.load(Ordering::Relaxed),
                            ..CallSnapshot::default()
                        },
                    );
                }
            }
            v = ws_rx.recv() => {
                let Some(v) = v else { break };
                let cid = call_id.to_string();
                for ev in parse_voip_events(&v) {
                    let Some(ev_id) = ev.call_id.as_deref() else { continue };
                    if ev_id != cid {
                        continue;
                    }
                    let allow_own_sync = matches!(ev.act.as_str(), "cancel" | "end_call");
                    if !voip_event_sender_allowed(
                        &ev,
                        &peer,
                        &short_peer,
                        peer_short,
                        &snap.uid,
                        local_ssrc,
                        allow_own_sync,
                    ) {
                        continue;
                    }
                    if matches!(ev.act.as_str(), "answer" | "ring_ring" | "request")
                        && transport.stats().0 == 0
                        && late_keys_seen.len() < 4
                    {
                        let late = {
                            let l = find_str_deep_val(&ev.params, &["srtpKey", "srtp_key", "mediaKey"]);
                            if !l.is_empty() {
                                l
                            } else {
                                find_str_deep_val(&ev.data, &["srtpKey", "srtp_key", "mediaKey"])
                            }
                        };
                        if late.len() >= SESSION_KEY_LEN
                            && late != session
                            && late_keys_seen.insert(late.clone())
                        {
                            log(
                                host.as_ref(),
                                format!("late key candidate act={} key={}", ev.act, short_key(&late)),
                            );
                            transport.register_session_candidates("", Some(&late));
                        }
                    }
                    if matches!(ev.act.as_str(), "end_call" | "cancel") {
                        stop.store(true, Ordering::Relaxed);
                        if let Some(cs) = cam_stop.take() {
                            cs.store(true, Ordering::Relaxed);
                        }
                        if let Some(ss) = screen_stop.take() {
                            ss.store(true, Ordering::Relaxed);
                        }
                        if let Some(p) = screen_portal.take() {
                            p.close().await;
                        }
                        frames.clear_prefix("1v1-");
                        transport.send_bye();
                        audio.stop();
                        emit(
                            host.as_ref(),
                            CallSnapshot {
                                call_id,
                                peer_uid: peer.clone(),
                                state: CallState::Ended,
                                ..CallSnapshot::default()
                            },
                        );
                        return Ok(());
                    }
                    if ev.act == "mute_audio" {
                        let next_peer_muted = find_u64_rec(&ev.params, &["type", "status", "isOnMic", "audioState"])
                            .or_else(|| find_u64_rec(&ev.data, &["type", "status", "isOnMic", "audioState"]))
                            .map(|t| t == 1);
                        if let Some(m) = next_peer_muted {
                            peer_muted = m;
                            host.emit_event(DomainEvent::CallPeerMute { call_id, muted: m });
                        }
                    } else if matches!(ev.act.as_str(), "onoff_camera" | "mute_video") {
                        let peer_cam_on = find_u64_rec(&ev.params, &["type", "status", "isOnCam", "videoState"])
                            .or_else(|| find_u64_rec(&ev.data, &["type", "status", "isOnCam", "videoState"]))
                            .map(|t| t != 0);
                        if let Some(on) = peer_cam_on {
                            peer_video_expected.store(on, Ordering::Relaxed);
                            if on && video_active.load(Ordering::Relaxed) {
                                transport.send_pli();
                            }
                            host.emit_event(DomainEvent::CallPeerCam {
                                call_id,
                                on,
                                screen_share: false,
                            });
                        }
                    } else if ev.act == "share_screen" {
                        let sharing = find_u64_rec(&ev.params, &["status", "type", "state"])
                            .or_else(|| find_u64_rec(&ev.data, &["status", "type", "state"]))
                            .map(|t| t != 0)
                            .unwrap_or(true);
                        log(
                            host.as_ref(),
                            format!(
                                "peer share_screen status={sharing} params={}",
                                format_redacted_params(&ev.params)
                            ),
                        );
                        peer_video_expected.store(sharing, Ordering::Relaxed);
                        reset_video_asm.store(true, Ordering::Relaxed);
                        if sharing && video_active.load(Ordering::Relaxed) {
                            transport.send_pli();
                        }
                        if sharing {
                            host.emit_event(DomainEvent::CallPeerCam {
                                call_id,
                                on: true,
                                screen_share: true,
                            });
                        } else {
                            transport.send_pli();
                        }
                    } else if matches!(
                        ev.act.as_str(),
                        "requestaudio2video"
                            | "audio2video"
                            | "req_audio2video"
                            | "accept_audio2video"
                            | "resp_audio2video"
                            | "switch_video"
                            | "change_call_type"
                    ) {
                        let is_request = matches!(
                            ev.act.as_str(),
                            "requestaudio2video"
                                | "req_audio2video"
                                | "audio2video"
                                | "switch_video"
                                | "change_call_type"
                        );
                        log(
                            host.as_ref(),
                            format!(
                                "peer audio2video act={} params={}",
                                ev.act,
                                format_redacted_params(&ev.params)
                            ),
                        );
                        if is_request && !video_active.load(Ordering::Relaxed) {
                            // SECURITY (`F-2eb19a1b1b`): never auto-accept `requestaudio2video` or
                            // initialize OpenH264 decoding on a voice call without local consent.
                            // Notify the UI via `CallPeerCam` so the user can enable camera/video.
                            log(
                                host.as_ref(),
                                "peer requested audio2video upgrade; awaiting local user consent",
                            );
                            host.emit_event(DomainEvent::CallPeerCam {
                                call_id,
                                on: true,
                                screen_share: false,
                            });
                        } else if video_active.load(Ordering::Relaxed) {
                            peer_video_expected.store(true, Ordering::Relaxed);
                            transport.send_pli();
                            host.emit_event(DomainEvent::CallPeerCam {
                                call_id,
                                on: true,
                                screen_share: false,
                            });
                        }
                    } else {
                        log(
                            host.as_ref(),
                            format!(
                                "ws active-call other act={} params={}",
                                ev.act,
                                format_redacted_params(&ev.params)
                            ),
                        );
                    }
                }
            }
        }
    }

    stop.store(true, Ordering::Relaxed);
    if let Some(cs) = cam_stop.take() {
        cs.store(true, Ordering::Relaxed);
    }
    if let Some(ss) = screen_stop.take() {
        ss.store(true, Ordering::Relaxed);
    }
    if let Some(p) = screen_portal.take() {
        p.close().await;
    }
    frames.clear_prefix("1v1-");
    transport.send_bye();
    let _ = relay.send_end_call(call_id as u32);
    audio.stop();
    let secs = started.elapsed().as_secs() as i64;
    log(
        host.as_ref(),
        format!(
            "call {call_id} ended after {secs}s (sent={} recv={})",
            sent.load(Ordering::Relaxed),
            recvd.load(Ordering::Relaxed)
        ),
    );
    end_call_dur(EndCallParams {
        sig: &sig,
        ctx: &ctx,
        snap: &snap,
        call_id,
        peer_long: &peer,
        peer_short: &short_peer,
        duration: secs,
        role: if is_caller { 1 } else { 0 },
    })
    .await;
    Ok(())
}
