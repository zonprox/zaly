//! Group call session entrypoints (`start`, `accept`, `rejoin`).

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use rand::RngExt as _;
use serde_json::json;

use crate::group::http_helpers::{
    apply_short_uids_to_ring, clear_pending_for_gen, collect_short_uids_from_response,
    find_u64_nested, group_failed, group_http_with_snapshot, remap_partners_to_short,
};
use crate::group::manager::{GroupManager, emit, glog, now_ms, remember_group_map};
use crate::group::media_info::GroupMember;
use crate::group::ring::{GroupRing, OutgoingGroupRingParams};
use crate::group::room_loop::{broadcast_media, enter_call};
use crate::host::{RtcHost, cached_short_uid, resolve_own_short_uid, save_short_uid_for_uid};
use crate::one_to_one::video_pipeline::{CaptureToPreviewParams, start_capture_to_with_preview};

/// Start an outgoing group call.
pub async fn start(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    conv_id: &str,
    name: &str,
    avatar: &str,
    video: bool,
    members: &[(String, String, String)],
) -> Result<(), String> {
    glog(
        host.as_ref(),
        format!(
            "START_ENTRY conv={} video={} raw_members={}",
            conv_id.trim(),
            video,
            members.len()
        ),
    );
    if mgr.active() || host.is_one_to_one_active() {
        glog(host.as_ref(), "START_ABORT another call is active");
        return Err("another call is already active".into());
    }
    let snap = host.session_snapshot()?;
    let own = resolve_own_short_uid(host.as_ref()).await;
    if host
        .session_snapshot()
        .map(|s| s.uid != snap.uid)
        .unwrap_or(true)
    {
        return Err("session changed while starting group call".into());
    }
    let own_short_str = own.to_string();
    let own_long_str = snap.uid.clone();
    let group_id_str = conv_id.trim().trim_start_matches('g');
    let call_id: u64 = rand::rng().random_range(1_000_000_000u64..0x7fff_ffffu64);
    let mut seen_ids: Vec<String> = Vec::new();
    let mut invited: Vec<GroupMember> = Vec::new();
    let mut self_profile: Option<(String, String)> = None;
    for (id, n, a) in members {
        let trimmed = id.trim();
        let id_clean = trimmed.strip_suffix("_0").unwrap_or(trimmed);
        if id_clean == own_short_str || (!own_long_str.is_empty() && id_clean == own_long_str) {
            if self_profile.is_none() && !n.trim().is_empty() {
                self_profile = Some((n.clone(), a.clone()));
            }
            continue;
        }
        let is_numeric_uid = id_clean.len() >= 6 && id_clean.chars().all(|c| c.is_ascii_digit());
        if id_clean.is_empty() || !is_numeric_uid || seen_ids.iter().any(|x| x == id_clean) {
            continue;
        }
        seen_ids.push(id_clean.to_string());
        invited.push(GroupMember {
            id: id_clean.to_string(),
            name: n.clone(),
            avatar: a.clone(),
            call_state: Some(1),
            audio: Some(1),
            video: Some(1),
            join_time: None,
        });
    }
    if invited.is_empty() {
        glog(
            host.as_ref(),
            format!(
                "START_ABORT no valid members (raw_members={}, own_short={}, own_long_len={})",
                members.len(),
                own,
                own_long_str.len()
            ),
        );
        return Err("no eligible group members to invite".into());
    }
    let mut ring = GroupRing::new_outgoing_with_lang(
        OutgoingGroupRingParams {
            call_id,
            group_id: group_id_str.to_string(),
            name: name.to_string(),
            avatar: avatar.to_string(),
            own_uid: own,
            video,
            invited: invited.clone(),
        },
        host.lang(),
    );
    if let Some((sn, sa)) = self_profile
        && let Some(me_m) = ring.partners.iter_mut().find(|m| m.id == ring.receiver)
    {
        me_m.name = sn;
        me_m.avatar = sa;
    }
    ring.group_noise_id = group_id_str.to_string();
    ring.long_partners = seen_ids;

    let payload = ring.requestcall_payload_long(1, group_id_str, &ring.long_partners);
    let (generation, early_preview) = {
        let mut st = mgr.lock()?;
        if st.ring.is_some() || st.call.is_some() || host.is_one_to_one_active() {
            return Err("another call is already active".into());
        }
        if let Ok(mut sink) = st.video_sink.lock() {
            *sink = None;
        }
        st.ring = Some(ring.clone());
        st.phase = "calling".into();
        st.muted = false;
        st.speaker_off = false;
        st.cam_on = video;
        st.sharing_screen = false;
        st.started_ms = now_ms();
        st.error = None;
        st.generation = mgr.next_gen();
        let preview = if video {
            let call_stop = Arc::new(AtomicBool::new(false));
            let cam_stop = Arc::new(AtomicBool::new(false));
            st.call_stop = Some(call_stop.clone());
            st.cam_stop = Some(cam_stop.clone());
            st.cam_capture_started = true;
            Some((
                ring.call_id.clone(),
                st.video_sink.clone(),
                call_stop,
                cam_stop,
            ))
        } else {
            st.cam_capture_started = false;
            None
        };
        (st.generation, preview)
    };
    emit(host.as_ref(), mgr);
    if let Some((cid, sink, call_stop, cam_stop)) = early_preview {
        start_capture_to_with_preview(CaptureToPreviewParams {
            host: host.clone(),
            frames: mgr.frames.clone(),
            call_id: cid,
            sink,
            stop: call_stop,
            cam_stop,
            fps: 20,
        });
    }
    glog(
        host.as_ref(),
        format!(
            "START group={} video={} invite={} long_partners={}",
            group_id_str,
            video,
            invited.len(),
            ring.long_partners.len()
        ),
    );
    let resp = match group_http_with_snapshot(&snap, 12433, &payload).await {
        Ok(v) => v,
        Err(e) => {
            clear_pending_for_gen(host.as_ref(), mgr, generation, &e);
            return Err(e);
        }
    };
    if mgr.current_gen() != generation
        || host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
    {
        return Ok(());
    }
    let ec12433 = resp
        .get("error_code")
        .and_then(|x| x.as_i64())
        .unwrap_or(-1);
    let st12433 = find_u64_nested(&resp, &["status"]).unwrap_or(0);
    let emsg12433 = resp
        .get("error_message")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    glog(
        host.as_ref(),
        format!("12433 resp err={ec12433} status={st12433} msg={emsg12433:?}"),
    );
    if group_failed(&resp, false) {
        let err = if !emsg12433.is_empty() {
            format!("failed to create group call ({emsg12433})")
        } else {
            format!("failed to create group call (err={ec12433}, status={st12433})")
        };
        clear_pending_for_gen(host.as_ref(), mgr, generation, &err);
        return Err(err);
    }
    ring.absorb_signal_response(&resp);
    remember_group_map(host.as_ref(), &ring.group_id, &ring.group_noise_id);
    if let Some(uid) = find_u64_nested(&resp, &["hostCall", "fromId", "hostUid"])
        && uid != 0
        && uid <= u32::MAX as u64
    {
        ring.receiver = uid.to_string();
        ring.host = uid.to_string();
        ring.media.my_ssrc = uid as u32;
        ring.media.host_ssrc = uid as u32;
        save_short_uid_for_uid(host.as_ref(), &snap.uid, uid as u32);
    }
    glog(
        host.as_ref(),
        format!(
            "12433 parsed call={} group_short={} host={} relays={} sess_len={} rtp={} v6={}",
            ring.call_id,
            ring.group_id,
            ring.host,
            ring.media.servers.len(),
            ring.media.session.len(),
            ring.media.rtp_addr_raw,
            !ring.media.rtp_addr_v6.is_empty(),
        ),
    );
    remap_partners_to_short(&mut ring);
    let shorts = collect_short_uids_from_response(&resp);
    apply_short_uids_to_ring(&mut ring, &shorts);

    let mut partners_long = ring.long_partners.clone();
    if partners_long.is_empty() {
        partners_long = ring.noise_map.iter().map(|(l, _)| l.clone()).collect();
    }
    if partners_long.is_empty() {
        partners_long = ring
            .partner_ids
            .iter()
            .filter(|id| id.len() >= 15)
            .cloned()
            .collect();
    }
    let session_blob = ring.media.session.clone();
    let group_id_log = ring.group_noise_id.clone();
    let mut ring_for_req = ring.clone();
    if mgr.current_gen() != generation
        || host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
    {
        return Ok(());
    }
    {
        let mut st = mgr.lock()?;
        if st.generation != generation {
            return Ok(());
        }
        st.ring = Some(ring.clone());
    }
    enter_call(host, mgr, ring, Some(generation)).await;
    if mgr.current_gen() != generation
        || !mgr.active()
        || host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
    {
        return Ok(());
    }
    let mut chosen_relay: Option<String> = None;
    for _ in 0..60 {
        let (ready, relay_s) = mgr
            .lock()
            .map(|st| {
                let r = st
                    .media
                    .as_ref()
                    .and_then(|m| m.relay_addr())
                    .map(|a| a.to_string());
                (
                    st.generation != generation
                        || st.media.is_some()
                        || st.call.is_none()
                        || st.error.is_some(),
                    r,
                )
            })
            .unwrap_or((true, None));
        if ready {
            chosen_relay = relay_s;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    if mgr.current_gen() != generation
        || !mgr.active()
        || host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
    {
        return Ok(());
    }
    if let Some(ref addr) = chosen_relay
        && let Some(idx) = ring_for_req.media.servers.iter().position(|s| s == addr)
    {
        ring_for_req.media.rtp_addr_raw = ring_for_req.media.servers[idx].clone();
        if let Some(rtcp) = ring_for_req.media.rtcp_servers.get(idx) {
            ring_for_req.media.rtcp_addr_raw = rtcp.clone();
        }
    }
    let req_p = ring_for_req.request_call_payload(&partners_long, &session_blob);
    glog(
        host.as_ref(),
        format!(
            "12434 send long_partners={} group_noise_id={} call={} relay={:?}",
            partners_long.len(),
            group_id_log,
            call_id,
            chosen_relay,
        ),
    );
    match group_http_with_snapshot(&snap, 12434, &req_p).await {
        Ok(r) => {
            let ec = r.get("error_code").and_then(|x| x.as_i64()).unwrap_or(0);
            let st = find_u64_nested(&r, &["status"]).unwrap_or(0);
            let msg = r
                .get("error_message")
                .and_then(|x| x.as_str())
                .unwrap_or("");
            let to_ids = collect_short_uids_from_response(&r);
            glog(
                host.as_ref(),
                format!(
                    "12434 resp err={ec} status={st} msg={msg:?} to_ids={}",
                    to_ids.len()
                ),
            );
            if !group_failed(&r, false)
                && mgr.current_gen() == generation
                && host
                    .session_snapshot()
                    .map(|s| s.uid == snap.uid)
                    .unwrap_or(false)
            {
                broadcast_media(host.as_ref(), mgr).await;
            }
        }
        Err(e) => {
            glog(host.as_ref(), format!("12434 failed: {e}"));
        }
    }
    Ok(())
}

/// Answer an incoming ringing group call.
pub async fn accept(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    call_id: &str,
) -> Result<(), String> {
    if host.is_one_to_one_active() {
        return Err("another call is already active".into());
    }
    let snap = host.session_snapshot()?;
    let (ring, generation) = {
        let mut st = mgr.lock()?;
        if st.call.is_some() || host.is_one_to_one_active() {
            return Err("another call is already active".into());
        }
        let Some(existing) = st.ring.as_ref() else {
            return Err("group call is no longer ringing".into());
        };
        if st.phase != "incoming" {
            return Err("group call is no longer ringing".into());
        }
        if !call_id.is_empty() && existing.call_id != call_id {
            return Err("call_id mismatch".into());
        }
        let ring = existing.clone();
        st.phase = "connecting".into();
        st.error = None;
        st.generation = mgr.next_gen();
        (ring, st.generation)
    };
    emit(host.as_ref(), mgr);
    let mut ring = ring;
    if ring.receiver.is_empty() {
        let uid = resolve_own_short_uid(host.as_ref()).await;
        if mgr.current_gen() != generation {
            return Ok(());
        }
        if host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
        {
            clear_pending_for_gen(host.as_ref(), mgr, generation, "session changed");
            return Ok(());
        }
        if uid != 0 {
            ring.receiver = uid.to_string();
            ring.media.my_ssrc = uid;
        }
    }
    glog(
        host.as_ref(),
        format!(
            "ACCEPT call={} group={} my_ssrc={}",
            ring.call_id, ring.group_id, ring.media.my_ssrc
        ),
    );
    for (op, payload) in ring.setup_steps() {
        if mgr.current_gen() != generation {
            return Ok(());
        }
        if host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
        {
            clear_pending_for_gen(host.as_ref(), mgr, generation, "session changed");
            return Ok(());
        }
        let resp = match group_http_with_snapshot(&snap, op, &payload).await {
            Ok(v) => v,
            Err(e) => {
                clear_pending_for_gen(host.as_ref(), mgr, generation, &e);
                return Err(e);
            }
        };
        if mgr.current_gen() != generation {
            return Ok(());
        }
        if host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
        {
            clear_pending_for_gen(host.as_ref(), mgr, generation, "session changed");
            return Ok(());
        }
        if group_failed(&resp, op == 12043) {
            let err = "failed to join group call".to_string();
            clear_pending_for_gen(host.as_ref(), mgr, generation, &err);
            return Err(err);
        }
        glog(
            host.as_ref(),
            format!(
                "step {op} err={}",
                resp.get("error_code")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(-1)
            ),
        );
        ring.absorb_signal_response(&resp);
        if let Some(uid) = find_u64_nested(&resp, &["receiverId", "userId"])
            && uid != 0
            && uid <= u32::MAX as u64
        {
            if ring.receiver.is_empty() {
                ring.receiver = uid.to_string();
            }
            if ring.media.my_ssrc == 0 {
                ring.media.my_ssrc = uid as u32;
            }
            if cached_short_uid(host.as_ref()).is_none() {
                save_short_uid_for_uid(host.as_ref(), &snap.uid, uid as u32);
            }
        }
    }
    if mgr.current_gen() != generation {
        return Ok(());
    }
    if host
        .session_snapshot()
        .map(|s| s.uid != snap.uid)
        .unwrap_or(true)
    {
        clear_pending_for_gen(host.as_ref(), mgr, generation, "session changed");
        return Ok(());
    }
    enter_call(host, mgr, ring, Some(generation)).await;
    Ok(())
}

/// Rejoin an active group call from the chat card or header (`12043 group/join`).
pub async fn rejoin(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    call_id: &str,
    group_id: &str,
    host_id: &str,
    name: &str,
    avatar: &str,
    video: bool,
) -> Result<(), String> {
    if mgr.active() || host.is_one_to_one_active() {
        return Err("another call is already active".into());
    }
    let cid = call_id.trim();
    if cid.is_empty() {
        return Err("missing call_id to rejoin".into());
    }
    let snap = host.session_snapshot()?;
    let own = resolve_own_short_uid(host.as_ref()).await;
    if host
        .session_snapshot()
        .map(|s| s.uid != snap.uid)
        .unwrap_or(true)
    {
        return Err("session changed while rejoining group call".into());
    }
    let synthetic = json!({
        "id": cid,
        "groupId": group_id.trim(),
        "groupNoiseId": group_id.trim(),
        "groupName": name,
        "groupAvatar": avatar,
        "hostCall": host_id.trim(),
        "receiverId": if own != 0 { own.to_string() } else { String::new() },
        "callType": if video { 3 } else { 0 },
    });
    let mut ring = GroupRing::from_event_with_lang(&synthetic, host.lang())
        .ok_or_else(|| "failed to build group call ring metadata".to_string())?;
    let generation = {
        let mut st = mgr.lock()?;
        if st.ring.is_some() || st.call.is_some() || host.is_one_to_one_active() {
            return Err("another call is already active".into());
        }
        st.ring = Some(ring.clone());
        st.phase = "connecting".into();
        st.error = None;
        st.generation = mgr.next_gen();
        st.generation
    };
    emit(host.as_ref(), mgr);
    let join_p = ring.join_payload_with(1, false, video);
    let resp = match group_http_with_snapshot(&snap, 12043, &join_p).await {
        Ok(v) => v,
        Err(e) => {
            clear_pending_for_gen(host.as_ref(), mgr, generation, &e);
            return Err(e);
        }
    };
    if mgr.current_gen() != generation
        || host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
    {
        return Ok(());
    }
    if group_failed(&resp, true) {
        let err = "group call has ended".to_string();
        clear_pending_for_gen(host.as_ref(), mgr, generation, &err);
        return Err(err);
    }
    ring.absorb_signal_response(&resp);
    ring.video = video;
    if let Some(uid) = find_u64_nested(&resp, &["receiverId", "userId"])
        && uid != 0
        && ring.media.my_ssrc == 0
        && uid <= u32::MAX as u64
    {
        ring.receiver = uid.to_string();
        ring.media.my_ssrc = uid as u32;
    }
    if mgr.current_gen() != generation
        || host
            .session_snapshot()
            .map(|s| s.uid != snap.uid)
            .unwrap_or(true)
    {
        return Ok(());
    }
    enter_call(host, mgr, ring, Some(generation)).await;
    Ok(())
}
