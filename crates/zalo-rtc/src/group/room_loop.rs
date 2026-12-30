//! Active group call room lifecycle: entering room, SFU media runner, ping keepalive, and broadcast.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::mpsc;
use zalo_domain::events::DomainEvent;

use crate::group::controls::hangup;
use crate::group::http_helpers::{group_http, media_config};
use crate::group::manager::{
    GroupManager, emit, emit_terminal_ended, glog, make_group_camera_error_cb, now_ms,
    remember_group_map, sync_media_roster,
};
use crate::group::ring::GroupRing;
use crate::group::roster::{ACTIVE_MEDIA_CALL_STATE, GroupCall, IN_ROOM_CALL_STATE};
use crate::group::sfu_media::{GroupMediaRunner, GroupVideoFrame, MediaEvent};
use crate::host::RtcHost;
use crate::one_to_one::video_pipeline::{
    CaptureToPreviewParams, start_capture_to_with_preview, start_video_pipe_ssrc,
};

pub(crate) async fn enter_call(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    ring: GroupRing,
    expect: Option<u64>,
) {
    let (generation, mut greet_rx) = {
        let mut st = match mgr.lock() {
            Ok(s) => s,
            Err(_) => return,
        };
        if let Some(g) = expect
            && st.generation != g
        {
            return;
        }
        if st.call.is_some() || host.is_one_to_one_active() {
            let aborted_ring = if st.call.is_none() {
                st.ring.take()
            } else {
                st.ring = None;
                None
            };
            st.cam_on = false;
            st.phase = "ended".into();
            st.generation = mgr.next_gen();
            drop(st);
            if let Some(r) = aborted_ring {
                emit_terminal_ended(
                    host.as_ref(),
                    &r.call_id,
                    r.effective_group_id(),
                    Some("another call is active"),
                );
            }
            return;
        }
        let from_calling = st.phase == "calling";
        st.ring = None;
        if !from_calling {
            st.muted = false;
            st.speaker_off = false;
            st.cam_on = ring.video;
            st.sharing_screen = false;
            st.cam_capture_started = false;
        }
        let muted_now = st.muted;
        let cam_on_now = st.cam_on;
        st.started_ms = now_ms();
        st.phase = "connected".into();
        st.error = None;
        st.generation = mgr.next_gen();
        let mut gc = GroupCall::new(ring.clone(), now_ms() as u64);
        gc.set_self_media_state_with_lang(muted_now, cam_on_now, IN_ROOM_CALL_STATE, host.lang());
        let (greet_tx, greet_rx) = mpsc::unbounded_channel::<()>();
        st.greet_tx = Some(greet_tx);
        st.call = Some(gc);
        (st.generation, greet_rx)
    };
    glog(
        host.as_ref(),
        format!(
            "ENTER call={} my_ssrc={} relays={} video={}",
            ring.call_id,
            ring.media.my_ssrc,
            ring.media.servers.len(),
            ring.video
        ),
    );
    remember_group_map(host.as_ref(), &ring.group_id, &ring.group_noise_id);
    emit(host.as_ref(), mgr);
    let host_greet = host.clone();
    let mgr_greet = mgr.clone();
    tokio::spawn(async move {
        let mut followup_at: Option<tokio::time::Instant> = None;
        loop {
            if mgr_greet.current_gen() != generation {
                break;
            }
            if let Some(deadline) = followup_at {
                tokio::select! {
                    msg = greet_rx.recv() => {
                        if msg.is_none() {
                            break;
                        }
                        while greet_rx.try_recv().is_ok() {}
                        if mgr_greet.current_gen() != generation {
                            break;
                        }
                        broadcast_media(host_greet.as_ref(), &mgr_greet).await;
                        followup_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
                    }
                    _ = tokio::time::sleep_until(deadline) => {
                        followup_at = None;
                        if mgr_greet.current_gen() != generation {
                            break;
                        }
                        broadcast_media(host_greet.as_ref(), &mgr_greet).await;
                    }
                }
            } else {
                let Some(_) = greet_rx.recv().await else {
                    break;
                };
                while greet_rx.try_recv().is_ok() {}
                if mgr_greet.current_gen() != generation {
                    break;
                }
                broadcast_media(host_greet.as_ref(), &mgr_greet).await;
                followup_at = Some(tokio::time::Instant::now() + Duration::from_secs(2));
            }
        }
    });
    start_media(host.clone(), mgr.clone(), ring, generation);
    spawn_ping(host.clone(), mgr.clone(), generation);
}

fn start_media(host: Arc<dyn RtcHost>, mgr: Arc<GroupManager>, ring: GroupRing, generation: u64) {
    let Some(cfg) = media_config(&ring, host.as_ref(), mgr.video_effects.clone()) else {
        glog(
            host.as_ref(),
            format!(
                "MEDIA missing relay/session my_ssrc={} relays={} session_len={}",
                ring.media.my_ssrc,
                ring.media.servers.len(),
                ring.media.session.len()
            ),
        );
        if let Ok(mut st) = mgr.lock() {
            st.error = Some("missing group call relay or session".into());
        }
        emit(host.as_ref(), &mgr);
        return;
    };
    let call_id = ring.call_id.clone();
    let (video_tx, mut video_rx) = mpsc::channel::<GroupVideoFrame>(16);
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<MediaEvent>();
    let host_events = host.clone();
    let mgr_events = mgr.clone();
    let rt_handle = tokio::runtime::Handle::try_current().ok();
    let stats = mgr.stats.clone();
    std::thread::spawn(
        move || match GroupMediaRunner::start(cfg, video_tx, ev_tx, stats) {
            Ok(mut runner) => {
                glog(host.as_ref(), "MEDIA ready (audio/video runner started)");
                let stop = runner.stop_flag();
                let vsend = runner.video_sender();
                let host2 = host.clone();
                let mgr2 = mgr.clone();
                let mut spawn_cap = None;
                if let Ok(mut st) = mgr.lock() {
                    if st.generation != generation || st.call.is_none() {
                        runner.stop();
                        return;
                    }
                    if st.muted {
                        runner.set_muted(true);
                    }
                    if st.speaker_off {
                        runner.set_speaker_off(true);
                    }
                    runner.set_camera_on(st.cam_on);
                    if let Ok(mut sink) = st.video_sink.lock() {
                        *sink = Some(vsend);
                    }
                    if st.cam_on && !st.cam_capture_started {
                        let call_stop = st
                            .call_stop
                            .get_or_insert_with(|| Arc::new(AtomicBool::new(false)))
                            .clone();
                        let cam_stop = Arc::new(AtomicBool::new(false));
                        st.cam_capture_started = true;
                        st.cam_stop = Some(cam_stop.clone());
                        spawn_cap = Some((st.video_sink.clone(), call_stop, cam_stop));
                    }
                    let muted_now = st.muted;
                    let cam_on_now = st.cam_on;
                    if let Some(gc) = st.call.as_mut() {
                        gc.set_self_media_state_with_lang(
                            muted_now,
                            cam_on_now,
                            ACTIVE_MEDIA_CALL_STATE,
                            host2.lang(),
                        );
                    }
                    st.media = Some(runner);
                    st.error = None;
                    sync_media_roster(&st);
                }
                emit(host2.as_ref(), &mgr2);
                let host_bc = host2.clone();
                let mgr_bc = mgr2.clone();
                if let Some(handle) = rt_handle.clone() {
                    handle.spawn(async move {
                        broadcast_media(host_bc.as_ref(), &mgr_bc).await;
                    });
                }
                let host3 = host2.clone();
                let mgr3 = mgr2.clone();
                let cid = call_id.clone();
                let stop_v = stop.clone();
                std::thread::spawn(move || {
                    type PipeEntry = (
                        std::sync::mpsc::SyncSender<(Vec<u8>, bool)>,
                        std::time::Instant,
                    );
                    let mut pipes: HashMap<u32, PipeEntry> = HashMap::new();
                    while let Some(frame) = video_rx.blocking_recv() {
                        if stop_v.load(Ordering::Relaxed) {
                            break;
                        }
                        match frame {
                            GroupVideoFrame::Compressed(f) => {
                                let ssrc = f.ssrc;
                                let n = mgr3.stats.gframe_log.fetch_add(1, Ordering::Relaxed);
                                if n < 5 {
                                    eprintln!(
                                        "[grp-frame] n={n} ssrc={ssrc} slot=grp-{ssrc} len={} hevc={}",
                                        f.annexb.len(),
                                        f.hevc
                                    );
                                }
                                let (is_known_member, roster_u32) = mgr3
                                    .lock()
                                    .ok()
                                    .and_then(|st| {
                                        if st.generation != generation {
                                            return None;
                                        }
                                        let gc = st.call.as_ref()?;
                                        let ssrc_str = ssrc.to_string();
                                        let known = ssrc_str != gc.ring.receiver
                                            && gc.members.iter().any(|m| {
                                                m.id == ssrc_str
                                                    && !matches!(m.call_state, Some(0) | Some(4))
                                            });
                                        let active_ids: Vec<u32> = gc
                                            .members
                                            .iter()
                                            .filter(|m| !matches!(m.call_state, Some(0) | Some(4)))
                                            .filter_map(|m| m.id.parse::<u32>().ok())
                                            .collect();
                                        Some((known, active_ids))
                                    })
                                    .unwrap_or((false, Vec::new()));
                                if !is_known_member {
                                    continue;
                                }
                                if !pipes.contains_key(&ssrc) {
                                    if pipes.len() >= 8 {
                                        let evict_key = pipes
                                            .keys()
                                            .find(|id| !roster_u32.contains(id))
                                            .copied()
                                            .or_else(|| {
                                                pipes
                                                    .iter()
                                                    .filter(|(_, (_, ts))| {
                                                        ts.elapsed() >= Duration::from_secs(10)
                                                    })
                                                    .min_by_key(|(_, (_, ts))| *ts)
                                                    .map(|(&id, _)| id)
                                            });
                                        if let Some(ev) = evict_key {
                                            pipes.remove(&ev);
                                        } else {
                                            continue;
                                        }
                                    }
                                    if let Some(tx) = start_video_pipe_ssrc(
                                        host3.clone(),
                                        mgr3.frames.clone(),
                                        cid.clone(),
                                        ssrc,
                                        stop_v.clone(),
                                    ) {
                                        pipes.insert(ssrc, (tx, std::time::Instant::now()));
                                    }
                                }
                                let promoted = mgr3
                                    .lock()
                                    .ok()
                                    .and_then(|mut st| {
                                        if st.generation != generation {
                                            return None;
                                        }
                                        let gc = st.call.as_mut()?;
                                        let ssrc_str = ssrc.to_string();
                                        if ssrc_str == gc.ring.receiver {
                                            return Some(false);
                                        }
                                        let m = gc.members.iter_mut().find(|m| m.id == ssrc_str)?;
                                        let need = matches!(
                                            m.call_state,
                                            None | Some(0) | Some(1) | Some(4)
                                        ) || m.video != Some(0);
                                        if need {
                                            m.call_state = Some(ACTIVE_MEDIA_CALL_STATE);
                                            m.video = Some(0);
                                            return Some(true);
                                        }
                                        Some(false)
                                    })
                                    .unwrap_or(false);
                                if promoted {
                                    emit(host3.as_ref(), &mgr3);
                                }
                                if let Some((tx, ts)) = pipes.get_mut(&ssrc) {
                                    *ts = std::time::Instant::now();
                                    let _ = tx.try_send((f.annexb, f.hevc));
                                }
                            }
                        }
                    }
                });
                if let Some((sink, call_stop, cam_stop)) = spawn_cap {
                    let on_cam_err = make_group_camera_error_cb(
                        &host2,
                        &mgr2,
                        call_id.clone(),
                        cam_stop.clone(),
                        rt_handle,
                    );
                    start_capture_to_with_preview(CaptureToPreviewParams {
                        host: host2,
                        frames: mgr2.frames.clone(),
                        call_id,
                        sink,
                        stop: call_stop,
                        cam_stop,
                        fps: 20,
                        effects: mgr2.video_effects.clone(),
                        on_camera_error: Some(on_cam_err),
                    });
                }
            }
            Err(e) => {
                glog(host.as_ref(), format!("MEDIA start error: {e}"));
                if let Ok(mut st) = mgr.lock()
                    && st.generation == generation
                {
                    st.error = Some(format!("group audio error: {e}"));
                }
                emit(host.as_ref(), &mgr);
            }
        },
    );
    tokio::spawn(async move {
        while let Some(ev) = ev_rx.recv().await {
            match ev {
                MediaEvent::GroupSpeaking { ssrc, on } => {
                    host_events.emit_event(DomainEvent::GroupCallSpeaking { ssrc, speaking: on })
                }
                MediaEvent::MicLevel(level) => {
                    host_events.emit_event(DomainEvent::GroupCallMicLevel { level })
                }
                MediaEvent::PeerEnded => {
                    if mgr_events.current_gen() == generation {
                        let _ = hangup(&host_events, &mgr_events).await;
                    }
                    break;
                }
                _ => {}
            }
        }
    });
}

fn spawn_ping(host: Arc<dyn RtcHost>, mgr: Arc<GroupManager>, generation: u64) {
    tokio::spawn(async move {
        loop {
            let (interval, payload, call_state) = {
                let Ok(st) = mgr.lock() else {
                    return;
                };
                if st.generation != generation {
                    return;
                }
                let Some(call) = st.call.as_ref() else {
                    return;
                };
                let cs = if st.media.is_some() {
                    ACTIVE_MEDIA_CALL_STATE
                } else {
                    IN_ROOM_CALL_STATE
                };
                let payload = call.ring.ping_payload_with(cs, st.muted, st.cam_on);
                (call.ring.ping_interval_secs.max(3), payload, cs)
            };
            tokio::time::sleep(Duration::from_secs(interval)).await;
            if mgr.current_gen() != generation {
                return;
            }
            match group_http(host.as_ref(), 12097, &payload).await {
                Ok(resp) => {
                    let mut changed = false;
                    let mut failures = 0;
                    if let Ok(mut st) = mgr.lock() {
                        if st.generation != generation {
                            return;
                        }
                        let muted = st.muted;
                        let cam_on = st.cam_on;
                        if let Some(call) = st.call.as_mut() {
                            changed = call.apply_ping(&resp);
                            failures = call.ping_failures;
                            call.set_self_media_state_with_lang(
                                muted,
                                cam_on,
                                call_state,
                                host.lang(),
                            );
                        }
                        if changed {
                            sync_media_roster(&st);
                        }
                    }
                    if mgr.current_gen() != generation {
                        return;
                    }
                    if changed {
                        glog(
                            host.as_ref(),
                            format!("12097 ping roster changed (failures={failures})"),
                        );
                        emit(host.as_ref(), &mgr);
                    }
                    if failures >= 5 && mgr.current_gen() == generation {
                        let _ = hangup(&host, &mgr).await;
                        return;
                    }
                }
                Err(e) => {
                    let mut end = false;
                    if let Ok(mut st) = mgr.lock() {
                        if st.generation != generation {
                            return;
                        }
                        if let Some(call) = st.call.as_mut() {
                            call.ping_failures = call.ping_failures.saturating_add(1);
                            if call.ping_failures >= 5 {
                                st.error = Some(e);
                                end = true;
                            }
                        }
                    }
                    if end && mgr.current_gen() == generation {
                        let _ = hangup(&host, &mgr).await;
                        return;
                    }
                }
            }
        }
    });
}

pub(crate) async fn broadcast_media(host: &dyn RtcHost, mgr: &GroupManager) {
    let payload = {
        let Ok(st) = mgr.lock() else { return };
        let Some(call) = st.call.as_ref() else { return };
        let cs = if st.media.is_some() {
            ACTIVE_MEDIA_CALL_STATE
        } else {
            IN_ROOM_CALL_STATE
        };
        call.ring.broadcast_payload(cs, st.muted, st.cam_on)
    };
    let _ = group_http(host, 12098, &payload).await;
}
