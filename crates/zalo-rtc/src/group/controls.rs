//! Group call WebSocket event dispatch and active room user controls.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::Value;
use zalo_domain::model::call::VideoEffectsConfig;
use zalo_media::screen::ScreenCapturer;
use zalo_protocol::voip::events::parse_voip_events;

use crate::devices;
use crate::group::http_helpers::{
    find_u64_nested, group_failed, group_http, group_http_with_snapshot,
};
use crate::group::manager::{
    GroupManager, emit, emit_ended, emit_terminal_ended, glog, make_group_camera_error_cb, now_ms,
    record_group_call_badge, stop_media, stop_screen_share_in_state, sync_media_roster,
};
use crate::group::media_info::{inner, scalar};
use crate::group::ring::GroupRing;
use crate::group::room_loop::broadcast_media;
use crate::group::roster::{ACTIVE_MEDIA_CALL_STATE, IN_ROOM_CALL_STATE};
use crate::host::{RtcHost, cached_short_uid};
use crate::one_to_one::video_pipeline::{
    CaptureToPreviewParams, ScreenCapturePreviewParams, start_capture_to_with_preview,
    start_screen_capture_to_with_preview,
};

pub fn handle_ws_event(host: &dyn RtcHost, mgr: &GroupManager, v: &Value) {
    for ev in parse_voip_events(v) {
        if ev.act.starts_with("group_") {
            glog(host, format!("ws act={} call={:?}", ev.act, ev.call_id));
        }
        match ev.act.as_str() {
            "group_request" => on_group_request(host, mgr, &ev.data),
            "group_cancel" | "group_end_call" | "group_endcall" | "group_finish" | "group_end" => {
                on_group_end(host, mgr, &ev.data, ev.act.as_str())
            }
            "group_add_user" | "group_adduser" | "group_add_member" => {
                if let Ok(mut st) = mgr.lock() {
                    let changed = st
                        .call
                        .as_mut()
                        .map(|g| g.apply_roster_event(&ev.data))
                        .unwrap_or(false);
                    if changed {
                        sync_media_roster(&st);
                    }
                    drop(st);
                    if changed {
                        emit(host, mgr);
                    }
                }
            }
            "group_answer" => {
                if let Ok(mut st) = mgr.lock() {
                    let mut dismissed: Option<(String, String)> = None;
                    if st.phase == "incoming"
                        && st
                            .ring
                            .as_ref()
                            .map(|r| r.answered_elsewhere(&ev.data))
                            .unwrap_or(false)
                        && let Some(r) = st.ring.take()
                    {
                        let gid = r.effective_group_id().to_string();
                        dismissed = Some((r.call_id, gid));
                        stop_media(&mut st, &mgr.frames);
                        st.cam_on = false;
                        st.phase = "incoming-ended".into();
                        st.generation = mgr.next_gen();
                    }
                    let changed = st
                        .call
                        .as_mut()
                        .map(|g| g.apply_member_answer(&ev.data))
                        .unwrap_or(false);
                    if changed {
                        sync_media_roster(&st);
                        if let Some(tx) = st.greet_tx.as_ref() {
                            let _ = tx.send(());
                        }
                    }
                    drop(st);
                    if let Some((cid, conv_id)) = dismissed {
                        emit_ended(host, &cid, &conv_id);
                    } else if changed {
                        emit(host, mgr);
                    }
                }
            }
            "group_broadcast" => {
                let outer_sender = {
                    let uf = ev.uid_from.trim();
                    let un = ev.uid_n.trim();
                    if !uf.is_empty() {
                        Some(uf)
                    } else if !un.is_empty() {
                        Some(un)
                    } else {
                        None
                    }
                };
                if let Ok(mut st) = mgr.lock() {
                    let changed = st
                        .call
                        .as_mut()
                        .map(|g| g.apply_broadcast_from(&ev.data, outer_sender))
                        .unwrap_or(false);
                    if changed {
                        sync_media_roster(&st);
                    }
                    drop(st);
                    if changed {
                        emit(host, mgr);
                    }
                }
            }
            _ => {}
        }
    }
}

fn on_group_request(host: &dyn RtcHost, mgr: &GroupManager, data: &Value) {
    if host.is_one_to_one_active() {
        glog(host, "ring ignored: 1:1 call is active");
        return;
    }
    let Some(mut ring) = GroupRing::from_event_with_lang(data, host.lang()) else {
        glog(host, "ring ignored: missing id");
        return;
    };
    glog(
        host,
        format!(
            "RING call={} group={} members={} video={}",
            ring.call_id, ring.group_id, ring.members, ring.video
        ),
    );
    let Ok(mut st) = mgr.lock() else {
        return;
    };
    if st.call.is_some() {
        return;
    }
    if ring.receiver.is_empty()
        && let Some(uid) = cached_short_uid(host)
    {
        ring.receiver = uid.to_string();
        ring.media.my_ssrc = uid;
    }
    if let Some(existing) = st.ring.as_ref() {
        if st.phase != "incoming" || existing.call_id != ring.call_id {
            return;
        }
        if !existing.host.is_empty() && ring.host != existing.host {
            return;
        }
        if !existing.group_id.is_empty()
            && !ring.group_id.is_empty()
            && ring.group_id != existing.group_id
        {
            return;
        }
        // Preserve existing video, host, group IDs, and media settings on same-call_id refresh.
        ring.video = existing.video;
        ring.call_type = existing.call_type;
        ring.host = existing.host.clone();
        ring.group_id = existing.group_id.clone();
        ring.group_noise_id = existing.group_noise_id.clone();
        ring.media = existing.media.clone();
        st.ring = Some(ring);
    } else {
        st.cam_on = ring.video;
        st.muted = false;
        st.speaker_off = false;
        st.sharing_screen = false;
        st.ring = Some(ring);
        st.phase = "incoming".into();
        st.error = None;
    }
    drop(st);
    emit(host, mgr);
}

fn on_group_end(host: &dyn RtcHost, mgr: &GroupManager, data: &Value, _act: &str) {
    let Ok(mut st) = mgr.lock() else {
        return;
    };
    let d = inner(data);
    let from = scalar(d.get("fromId").or_else(|| d.get("userId")));
    if let Some(call) = st.call.as_mut()
        && call.is_ended_by(data)
        && !from.is_empty()
        && !call.ring.host.is_empty()
        && from != call.ring.host
    {
        let changed = call.apply_member_left(data);
        if changed {
            sync_media_roster(&st);
        }
        drop(st);
        if changed {
            emit(host, mgr);
        }
        return;
    }
    let mut ended: Option<(String, String)> = None;
    let mut badge: Option<(GroupRing, u64, &'static str)> = None;
    if let Some(r) = st.ring.as_ref()
        && r.matches_cancel(data)
    {
        ended = Some((r.call_id.clone(), r.effective_group_id().to_string()));
        badge = Some((r.clone(), 0, "them"));
        stop_media(&mut st, &mgr.frames);
        st.cam_on = false;
        st.ring = None;
        st.phase = "incoming-ended".into();
        st.generation = mgr.next_gen();
    }
    if let Some(g) = st.call.as_ref()
        && g.is_ended_by(data)
    {
        let duration = if st.started_ms > 0 {
            (now_ms() - st.started_ms).max(0) as u64 / 1000
        } else {
            0
        };
        ended = Some((
            g.ring.call_id.clone(),
            g.ring.effective_group_id().to_string(),
        ));
        badge = Some((g.ring.clone(), duration, "them"));
        st.phase = "ended".into();
        stop_media(&mut st, &mgr.frames);
        st.cam_on = false;
        st.call = None;
        st.generation = mgr.next_gen();
    }
    drop(st);
    if let Some((ring, duration, dir)) = badge {
        record_group_call_badge(host, &ring, duration, dir);
    }
    if let Some((id, conv_id)) = ended {
        emit_terminal_ended(host, &id, &conv_id, None);
    } else {
        emit(host, mgr);
    }
}

/// Immediately stop any active or ringing group call on logout or data wipe.
pub fn force_stop(host: &dyn RtcHost, mgr: &GroupManager) {
    let mut ended: Option<(String, String)> = None;
    if let Ok(mut st) = mgr.lock() {
        if let Some(call) = st.call.take() {
            ended = Some((
                call.ring.call_id.clone(),
                call.ring.effective_group_id().to_string(),
            ));
        }
        if let Some(ring) = st.ring.take() {
            let conv_id = ring.effective_group_id().to_string();
            ended = Some((ring.call_id, conv_id));
        }
        stop_media(&mut st, &mgr.frames);
        st.phase = "ended".into();
        st.generation = mgr.next_gen();
    }
    if let Some((id, conv_id)) = ended {
        emit_terminal_ended(host, &id, &conv_id, None);
    }
}

/// Leave or end the current group call.
pub async fn hangup(host: &Arc<dyn RtcHost>, mgr: &Arc<GroupManager>) -> Result<(), String> {
    enum Out {
        Cancel(GroupRing),
        End(GroupRing, u64, Option<Value>),
        None,
    }
    let out = {
        let mut st = mgr.lock()?;
        if let Some(call) = st.call.take() {
            stop_media(&mut st, &mgr.frames);
            st.phase = "ended".into();
            st.generation = mgr.next_gen();
            let duration = if st.started_ms > 0 {
                (now_ms() - st.started_ms).max(0) as u64 / 1000
            } else {
                0
            };
            Out::End(
                call.ring.clone(),
                duration,
                Some(call.finish_payload(duration)),
            )
        } else if let Some(ring) = st.ring.take() {
            let cancel = st.phase == "calling";
            stop_media(&mut st, &mgr.frames);
            st.phase = "ended".into();
            st.generation = mgr.next_gen();
            if cancel {
                Out::Cancel(ring)
            } else {
                Out::End(ring, 0, None)
            }
        } else {
            st.phase = "ended".into();
            st.generation = mgr.next_gen();
            Out::None
        }
    };
    match out {
        Out::Cancel(ring) => {
            glog(
                host.as_ref(),
                format!("HANGUP (calling) call={}", ring.call_id),
            );
            record_group_call_badge(host.as_ref(), &ring, 0, "me");
            emit_ended(host.as_ref(), &ring.call_id, ring.effective_group_id());
            let _ = group_http(host.as_ref(), 12437, &ring.cancel_payload()).await;
            Ok(())
        }
        Out::End(ring, duration, finish) => {
            glog(
                host.as_ref(),
                format!(
                    "HANGUP call={} has_media={}",
                    ring.call_id,
                    finish.is_some()
                ),
            );
            if finish.is_some() {
                record_group_call_badge(host.as_ref(), &ring, duration, "me");
            }
            emit_ended(host.as_ref(), &ring.call_id, ring.effective_group_id());
            if let Some(finish) = finish {
                let _ = group_http(host.as_ref(), 12438, &ring.endcall_payload()).await;
                let _ = group_http(host.as_ref(), 12446, &finish).await;
            }
            Ok(())
        }
        Out::None => {
            emit_terminal_ended(host.as_ref(), "", "", None);
            Ok(())
        }
    }
}

/// Decline an incoming group call locally without terminating the room for other participants.
pub async fn decline(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    call_id: &str,
) -> Result<(), String> {
    let ring = {
        let mut st = mgr.lock()?;
        let Some(ring) = st.ring.take() else {
            return Ok(());
        };
        if !call_id.is_empty() && ring.call_id != call_id {
            st.ring = Some(ring);
            return Ok(());
        }
        st.cam_on = false;
        st.phase = "incoming-ended".into();
        st.generation = mgr.next_gen();
        ring
    };
    glog(
        host.as_ref(),
        format!("DECLINE (local dismiss) call={}", ring.call_id),
    );
    emit_ended(host.as_ref(), &ring.call_id, ring.effective_group_id());
    Ok(())
}

pub async fn set_muted(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    muted: bool,
) -> Result<(), String> {
    {
        let mut st = mgr.lock()?;
        st.muted = muted;
        let cs = if st.media.is_some() {
            ACTIVE_MEDIA_CALL_STATE
        } else {
            IN_ROOM_CALL_STATE
        };
        let cam_on = st.cam_on;
        if let Some(gc) = st.call.as_mut() {
            gc.set_self_media_state_with_lang(muted, cam_on, cs, host.lang());
        }
        if let Some(media) = st.media.as_ref() {
            media.set_muted(muted);
        }
    }
    emit(host.as_ref(), mgr);
    broadcast_media(host.as_ref(), mgr).await;
    Ok(())
}

pub async fn set_speaker_off(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    off: bool,
) -> Result<(), String> {
    {
        let mut st = mgr.lock()?;
        st.speaker_off = off;
        if let Some(media) = st.media.as_ref() {
            media.set_speaker_off(off);
        }
    }
    emit(host.as_ref(), mgr);
    Ok(())
}

pub async fn set_audio_device(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    input: Option<String>,
    output: Option<String>,
) -> Result<(), String> {
    devices::save_audio_device_pref(host.data_dir(), input.as_deref(), output.as_deref());
    if let Ok(st) = mgr.lock()
        && let Some(media) = st.media.as_ref()
    {
        if let Some(dev) = input.as_deref() {
            media.set_audio_device("mic", dev);
        }
        if let Some(dev) = output.as_deref() {
            media.set_audio_device("speaker", dev);
        }
    }
    Ok(())
}

pub async fn set_camera(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    on: bool,
) -> Result<(), String> {
    set_camera_for_gen(host, mgr, on, None).await
}

async fn set_camera_for_gen(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    on: bool,
    expected_gen: Option<u64>,
) -> Result<(), String> {
    let mut spawn_cap = None;
    let (ss_off_payload, old_portal) = {
        let mut st = mgr.lock()?;
        if let Some(g) = expected_gen
            && st.generation != g
        {
            return Ok(());
        }
        let active_ring = st.ring.is_some() && st.phase == "calling";
        let active_call = st.media.is_some() || st.call.is_some() || active_ring;
        if on && !active_call {
            return Ok(());
        }
        let (ss_off, portal) = stop_screen_share_in_state(&mut st);
        st.cam_on = on;
        let cs = if st.media.is_some() {
            ACTIVE_MEDIA_CALL_STATE
        } else {
            IN_ROOM_CALL_STATE
        };
        let muted = st.muted;
        let cid = st
            .call
            .as_ref()
            .map(|c| c.ring.call_id.clone())
            .or_else(|| st.ring.as_ref().map(|r| r.call_id.clone()))
            .unwrap_or_default();
        if let Some(gc) = st.call.as_mut() {
            if on {
                gc.ring.video = true;
            }
            gc.set_self_media_state_with_lang(muted, on, cs, host.lang());
        }
        if active_ring && let Some(ring) = st.ring.as_mut() {
            if on {
                ring.video = true;
            }
            ring.my_video_state = Some(if on { 0 } else { 1 });
            let me = ring.receiver.clone();
            if let Some(m) = ring
                .partners
                .iter_mut()
                .find(|m| !me.is_empty() && m.id == me)
            {
                m.video = Some(if on { 0 } else { 1 });
            }
        }
        if !on {
            if let Some(old) = st.cam_stop.take() {
                old.store(true, Ordering::Relaxed);
            }
            st.cam_capture_started = false;
            mgr.frames.clear("grp-local");
            if let Some(media) = st.media.as_ref() {
                media.set_camera_on(false);
                media.relay_video_control("");
            }
        } else {
            let need_start = !st.cam_capture_started;
            if let Some(media) = st.media.as_ref() {
                media.set_camera_on(true);
                media.relay_video_control("");
                if let Ok(mut sink) = st.video_sink.lock() {
                    *sink = Some(media.video_sender());
                }
            }
            if need_start && active_call {
                let call_stop = st
                    .call_stop
                    .get_or_insert_with(|| Arc::new(AtomicBool::new(false)))
                    .clone();
                let cam_stop = Arc::new(AtomicBool::new(false));
                spawn_cap = Some((cid, st.video_sink.clone(), call_stop, cam_stop.clone()));
                st.cam_stop = Some(cam_stop);
                st.cam_capture_started = true;
            }
        }
        (ss_off, portal)
    };
    if let Some(p) = old_portal {
        p.close().await;
    }
    let _ = ss_off_payload;
    if let Some((cid, sink, call_stop, cam_stop)) = spawn_cap {
        let on_cam_err = make_group_camera_error_cb(
            host,
            mgr,
            cid.clone(),
            cam_stop.clone(),
            tokio::runtime::Handle::try_current().ok(),
        );
        start_capture_to_with_preview(CaptureToPreviewParams {
            host: host.clone(),
            frames: mgr.frames.clone(),
            call_id: cid,
            sink,
            stop: call_stop,
            cam_stop,
            fps: 20,
            effects: mgr.video_effects.clone(),
            on_camera_error: Some(on_cam_err),
        });
    }
    emit(host.as_ref(), mgr);
    broadcast_media(host.as_ref(), mgr).await;
    Ok(())
}

pub fn set_noise_suppression(mgr: &GroupManager, on: bool) -> bool {
    if let Ok(st) = mgr.lock()
        && let Some(media) = st.media.as_ref()
    {
        media.set_noise_suppression(on);
        return true;
    }
    false
}

pub async fn set_video_effects(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    effects: VideoEffectsConfig,
) -> Result<(), String> {
    let prev_pipeline = mgr
        .video_effects
        .lock()
        .map(|g| g.needs_pixel_pipeline())
        .unwrap_or(false);
    let next_pipeline = effects.needs_pixel_pipeline();
    if let Ok(mut guard) = mgr.video_effects.lock() {
        *guard = effects.clone();
    }
    let sharing_screen = if let Ok(st) = mgr.lock() {
        if let Some(media) = st.media.as_ref() {
            media.set_video_effects(effects);
        }
        st.sharing_screen
    } else {
        false
    };
    if prev_pipeline != next_pipeline && !sharing_screen {
        restart_camera_if_on(host, mgr).await?;
    }
    Ok(())
}

pub async fn restart_camera_if_on(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
) -> Result<(), String> {
    let generation = {
        let st = mgr.lock()?;
        let active_call =
            st.media.is_some() || st.call.is_some() || (st.ring.is_some() && st.phase == "calling");
        if !(st.cam_on && !st.sharing_screen && active_call) {
            return Ok(());
        }
        st.generation
    };
    {
        let mut st = mgr.lock()?;
        if st.generation != generation || st.sharing_screen {
            return Ok(());
        }
        if let Some(old) = st.cam_stop.take() {
            old.store(true, Ordering::Relaxed);
        }
        st.cam_capture_started = false;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    set_camera_for_gen(host, mgr, true, Some(generation)).await
}

pub async fn set_screen_share(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    on: bool,
) -> Result<(), String> {
    struct PendingGuard {
        mgr: Arc<GroupManager>,
        armed: bool,
    }
    impl Drop for PendingGuard {
        fn drop(&mut self) {
            if self.armed
                && let Ok(mut st) = self.mgr.lock()
            {
                st.screen_share_pending = false;
            }
        }
    }

    if on {
        let generation = {
            let mut st = mgr.lock()?;
            if st.sharing_screen {
                return Ok(());
            }
            if st.screen_share_pending {
                drop(st);
                emit(host.as_ref(), mgr);
                return Err("screen share picker is already open".into());
            }
            let active_call = st.media.is_some() || st.ring.is_some() || st.call.is_some();
            if !active_call {
                drop(st);
                emit(host.as_ref(), mgr);
                return Err("group call has already ended".into());
            }
            st.screen_share_pending = true;
            st.generation
        };
        let mut pending_guard = PendingGuard {
            mgr: mgr.clone(),
            armed: true,
        };

        let sess = match ScreenCapturer::native().start(1024, 15).await {
            Ok(s) => s,
            Err(e) => {
                drop(pending_guard);
                emit(host.as_ref(), mgr);
                return Err(format!("failed to start screen capture: {e}"));
            }
        };
        let capture = sess.capture;
        let portal_opt = sess.portal;

        let lock_outcome = {
            let mut st = mgr.lock()?;
            st.screen_share_pending = false;
            pending_guard.armed = false;
            let active_call = st.media.is_some() || st.ring.is_some() || st.call.is_some();
            if st.generation != generation || !active_call {
                Err(portal_opt)
            } else {
                st.cam_before_screen = st.cam_on;
                if let Some(old_cam) = st.cam_stop.take() {
                    old_cam.store(true, Ordering::Relaxed);
                }
                st.cam_capture_started = false;
                if let Some(old_scr) = st.screen_stop.take() {
                    old_scr.store(true, Ordering::Relaxed);
                }
                let replaced_portal = std::mem::replace(&mut st.screen_portal, portal_opt);
                st.sharing_screen = true;
                st.cam_on = true;
                let cs = if st.media.is_some() {
                    ACTIVE_MEDIA_CALL_STATE
                } else {
                    IN_ROOM_CALL_STATE
                };
                let muted = st.muted;
                let cid = st
                    .call
                    .as_ref()
                    .map(|c| c.ring.call_id.clone())
                    .or_else(|| st.ring.as_ref().map(|r| r.call_id.clone()))
                    .unwrap_or_default();
                if let Some(media) = st.media.as_ref() {
                    media.set_camera_on(true);
                    media.relay_video_control("");
                    if let Ok(mut sink) = st.video_sink.lock() {
                        *sink = Some(media.video_sender());
                    }
                }
                let call_stop = st
                    .call_stop
                    .get_or_insert_with(|| Arc::new(AtomicBool::new(false)))
                    .clone();
                let scr_stop = Arc::new(AtomicBool::new(false));
                st.screen_stop = Some(scr_stop.clone());
                let ss = if let Some(gc) = st.call.as_mut() {
                    gc.ring.video = true;
                    gc.set_self_media_state_with_lang(muted, true, cs, host.lang());
                    Some(gc.ring.sharescreen_payload(true))
                } else {
                    None
                };
                Ok((
                    ss,
                    (cid, st.video_sink.clone(), call_stop, scr_stop),
                    replaced_portal,
                ))
            }
        };
        let (ss_payload, spawn_info, replaced_portal) = match lock_outcome {
            Ok(v) => v,
            Err(stale_portal) => {
                capture.stop();
                if let Some(p) = stale_portal {
                    p.close().await;
                }
                emit(host.as_ref(), mgr);
                return Err("group call has already ended".into());
            }
        };
        if let Some(old_portal) = replaced_portal {
            old_portal.close().await;
        }
        let (cid, sink, call_stop, scr_stop) = spawn_info;
        start_screen_capture_to_with_preview(ScreenCapturePreviewParams {
            host: host.clone(),
            frames: mgr.frames.clone(),
            call_id: cid,
            capture,
            sink,
            stop: call_stop,
            screen_stop: scr_stop,
            fps: 15,
        });
        let _ = ss_payload;
        emit(host.as_ref(), mgr);
        broadcast_media(host.as_ref(), mgr).await;
        return Ok(());
    }

    let (generation, ss_payload, restore_cam, old_portal) = {
        let mut st = mgr.lock()?;
        let generation = st.generation;
        st.sharing_screen = false;
        st.screen_share_pending = false;
        let restore_cam = st.cam_before_screen;
        st.cam_before_screen = false;
        if let Some(ss) = st.screen_stop.take() {
            ss.store(true, Ordering::Relaxed);
        }
        let old_portal = st.screen_portal.take();
        if !restore_cam {
            st.cam_on = false;
            mgr.frames.clear("grp-local");
            if let Some(media) = st.media.as_ref() {
                media.set_camera_on(false);
                media.relay_video_control("");
            }
        }
        let cs = if st.media.is_some() {
            ACTIVE_MEDIA_CALL_STATE
        } else {
            IN_ROOM_CALL_STATE
        };
        let muted = st.muted;
        let cam_on = st.cam_on;
        let ss = if let Some(gc) = st.call.as_mut() {
            gc.set_self_media_state_with_lang(muted, cam_on, cs, host.lang());
            Some(gc.ring.sharescreen_payload(false))
        } else {
            None
        };
        (generation, ss, restore_cam, old_portal)
    };
    if let Some(p) = old_portal {
        p.close().await;
    }
    let _ = ss_payload;
    emit(host.as_ref(), mgr);
    broadcast_media(host.as_ref(), mgr).await;
    if restore_cam {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = set_camera_for_gen(host, mgr, true, Some(generation)).await;
    }
    Ok(())
}

pub async fn invite_members(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    user_ids: &[String],
) -> Result<(), String> {
    let snap = host.session_snapshot()?;
    let (generation, prepared): (u64, Vec<Value>) = {
        let st = mgr.lock()?;
        let Some(gc) = st.call.as_ref() else {
            return Err("no active group call".into());
        };
        let session = gc.ring.media.session.clone();
        let long_of = |short: &str| -> Option<String> {
            gc.ring
                .noise_map
                .iter()
                .find(|(_, s)| s == short)
                .map(|(l, _)| l.clone())
        };
        let mut partners: Vec<String> = gc
            .members
            .iter()
            .filter(|m| !matches!(m.call_state, Some(0) | Some(4)))
            .filter_map(|m| long_of(&m.id))
            .collect();
        if let Some(me) = long_of(&gc.ring.receiver) {
            partners.push(me);
        }
        if !gc.ring.host_uid64.is_empty() {
            partners.push(gc.ring.host_uid64.clone());
        }
        partners.sort();
        partners.dedup();
        let mut list = Vec::new();
        for long in user_ids {
            let trimmed = long.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !partners.iter().any(|p| p == trimmed) {
                partners.push(trimmed.to_string());
            }
            list.push(gc.ring.add_user_payload(trimmed, &partners, &session));
        }
        (st.generation, list)
    };
    let mut roster_changed = false;
    for payload in prepared {
        if mgr.current_gen() != generation
            || host
                .session_snapshot()
                .map(|s| s.uid != snap.uid)
                .unwrap_or(true)
        {
            break;
        }
        match group_http_with_snapshot(&snap, 12435, &payload).await {
            Ok(resp) => {
                if !group_failed(&resp, false) {
                    if let Ok(mut st) = mgr.lock()
                        && st.generation == generation
                    {
                        let ch = st
                            .call
                            .as_mut()
                            .map(|g| g.apply_roster_event(&resp))
                            .unwrap_or(false);
                        if ch {
                            sync_media_roster(&st);
                            roster_changed = true;
                        }
                    }
                } else {
                    let ec = resp
                        .get("error_code")
                        .and_then(|x| x.as_i64())
                        .unwrap_or(-1);
                    let status = find_u64_nested(&resp, &["status"]).unwrap_or(0);
                    glog(
                        host.as_ref(),
                        format!("12435 adduser error err={ec} status={status}"),
                    );
                }
            }
            Err(e) => glog(host.as_ref(), format!("12435 adduser network error: {e}")),
        }
    }
    if roster_changed && mgr.current_gen() == generation {
        emit(host.as_ref(), mgr);
    }
    Ok(())
}
