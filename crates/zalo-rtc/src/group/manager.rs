//! `GroupManager` state, snapshots, logging, and media teardown helpers.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio::sync::mpsc;
use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::call::{
    GroupCallMember, GroupCallSnapshot, GroupCallState, VideoEffectsConfig,
};
use zalo_media::screen::PortalCastSession;

use crate::frame_hub::FrameHub;
use crate::group::ring::GroupRing;
use crate::group::room_loop::broadcast_media;
use crate::group::roster::{ACTIVE_MEDIA_CALL_STATE, GroupCall, IN_ROOM_CALL_STATE};
use crate::group::sfu_media::GroupMediaRunner;
use crate::group::stats::GroupCallStats;
use crate::host::{CallHistoryMsg, RtcHost};
use crate::one_to_one::video_pipeline::{CameraErrorCallback, VideoPacketSink};

#[derive(Default)]
pub(crate) struct Inner {
    pub ring: Option<GroupRing>,
    pub call: Option<GroupCall>,
    pub media: Option<GroupMediaRunner>,
    pub muted: bool,
    pub speaker_off: bool,
    pub cam_on: bool,
    pub sharing_screen: bool,
    pub screen_share_pending: bool,
    pub cam_before_screen: bool,
    pub cam_capture_started: bool,
    pub cam_stop: Option<Arc<AtomicBool>>,
    pub screen_stop: Option<Arc<AtomicBool>>,
    pub screen_portal: Option<PortalCastSession>,
    pub call_stop: Option<Arc<AtomicBool>>,
    pub video_sink: VideoPacketSink,
    pub greet_tx: Option<mpsc::UnboundedSender<()>>,
    pub started_ms: i64,
    pub phase: String,
    pub error: Option<String>,
    pub generation: u64,
}

pub struct GroupManager {
    pub(crate) frames: Arc<FrameHub>,
    pub(crate) stats: Arc<GroupCallStats>,
    pub(crate) inner: Mutex<Inner>,
    pub(crate) generation: AtomicU64,
    pub(crate) video_effects: Arc<Mutex<VideoEffectsConfig>>,
}

impl Default for GroupManager {
    fn default() -> Self {
        Self::new(Arc::new(FrameHub::new()))
    }
}

impl GroupManager {
    pub fn new(frames: Arc<FrameHub>) -> Self {
        Self {
            frames,
            stats: Arc::new(GroupCallStats::new()),
            inner: Mutex::new(Inner::default()),
            generation: AtomicU64::new(0),
            video_effects: Arc::new(Mutex::new(VideoEffectsConfig::default())),
        }
    }

    pub fn frames(&self) -> &Arc<FrameHub> {
        &self.frames
    }

    pub fn stats(&self) -> &Arc<GroupCallStats> {
        &self.stats
    }

    pub(crate) fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, String> {
        self.inner.lock().map_err(|e| format!("group lock: {e}"))
    }

    pub(crate) fn next_gen(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(crate) fn current_gen(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn active(&self) -> bool {
        self.lock()
            .map(|s| s.call.is_some() || s.ring.is_some())
            .unwrap_or(false)
    }

    pub fn snapshot(&self) -> Option<GroupCallSnapshot> {
        self.snapshot_lang(Lang::Vi)
    }

    pub fn snapshot_lang(&self, lang: Lang) -> Option<GroupCallSnapshot> {
        let st = self.lock().ok()?;
        if let Some(call) = st.call.as_ref() {
            let phase = if st.phase.is_empty() {
                "connected"
            } else {
                st.phase.as_str()
            };
            let members = call.domain_members();
            let count = members.len();
            return Some(GroupCallSnapshot {
                state: group_state_from_phase(phase),
                count,
                call_id: call.ring.call_id.clone(),
                conv_id: call.ring.effective_group_id().to_string(),
                group_id: call.ring.group_id.clone(),
                host_id: call.ring.host.clone(),
                name: call.ring.name.clone(),
                avatar: call.ring.avatar.clone(),
                video: call.ring.video,
                muted: st.muted,
                speaker_off: st.speaker_off,
                cam_on: st.cam_on,
                sharing_screen: st.sharing_screen,
                started_ms: st.started_ms,
                self_id: call.ring.receiver.clone(),
                members,
                subtitle: String::new(),
                has_media: st.media.is_some(),
                error: st.error.clone().unwrap_or_default(),
            });
        }
        let ring = st.ring.as_ref()?;
        let state_str = if st.phase.is_empty() {
            "incoming"
        } else {
            st.phase.as_str()
        };
        let me = ring.receiver.as_str();
        let cam_on = if state_str == "calling" {
            st.cam_on
        } else {
            ring.video
        };
        let members: Vec<GroupCallMember> = ring
            .partners
            .iter()
            .map(|m| {
                let is_me = !me.is_empty() && m.id == me;
                let mut gm = m.to_domain_member(is_me);
                if is_me && state_str == "calling" {
                    gm.video = cam_on;
                    gm.muted = st.muted;
                }
                gm
            })
            .collect();
        Some(GroupCallSnapshot {
            state: group_state_from_phase(state_str),
            count: ring.members,
            call_id: ring.call_id.clone(),
            conv_id: ring.effective_group_id().to_string(),
            group_id: ring.group_id.clone(),
            host_id: ring.host.clone(),
            name: ring.name.clone(),
            avatar: ring.avatar.clone(),
            video: ring.video,
            muted: st.muted,
            speaker_off: st.speaker_off,
            cam_on,
            sharing_screen: st.sharing_screen,
            started_ms: st.started_ms,
            self_id: ring.receiver.clone(),
            members,
            subtitle: ring.subtitle(lang),
            has_media: false,
            error: st.error.clone().unwrap_or_default(),
        })
    }
}

fn group_state_from_phase(s: &str) -> GroupCallState {
    match s.trim() {
        "calling" => GroupCallState::Calling,
        "incoming" => GroupCallState::Incoming,
        "incoming-ended" => GroupCallState::IncomingEnded,
        "connecting" => GroupCallState::Connecting,
        "connected" => GroupCallState::Connected,
        "ended" => GroupCallState::Ended,
        "error" => GroupCallState::Error,
        _ => GroupCallState::Idle,
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn emit(host: &dyn RtcHost, mgr: &GroupManager) {
    if let Some(snap) = mgr.snapshot_lang(host.lang()) {
        host.emit_event(DomainEvent::GroupCallState(snap));
    }
}

pub(crate) fn emit_ended(host: &dyn RtcHost, call_id: &str, conv_id: &str) {
    host.emit_event(DomainEvent::GroupCallEnded {
        call_id: call_id.to_string(),
        conv_id: conv_id.to_string(),
    });
}

/// Emit both a terminal `GroupCallState::Ended` snapshot (stopping ringtones and clearing active
/// UI state even after `st.call`/`st.ring` have been cleared) and `GroupCallEnded`.
pub(crate) fn emit_terminal_ended(
    host: &dyn RtcHost,
    call_id: &str,
    conv_id: &str,
    err: Option<&str>,
) {
    host.emit_event(DomainEvent::GroupCallState(GroupCallSnapshot {
        state: GroupCallState::Ended,
        call_id: call_id.to_string(),
        conv_id: conv_id.to_string(),
        error: err.unwrap_or_default().to_string(),
        ..GroupCallSnapshot::default()
    }));
    emit_ended(host, call_id, conv_id);
}

/// Reset `GroupManager` camera state when opening or initializing the local camera fails
/// (busy / `EBUSY` / unavailable / permission denied), preventing subsequent `GroupCallSnapshot`
/// ticks from flipping `cam_on` back to `true`.
pub(crate) fn handle_camera_open_error(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    call_id: &str,
    cam_stop: &Arc<AtomicBool>,
    rt_handle: Option<&tokio::runtime::Handle>,
) {
    let mut updated = false;
    if let Ok(mut st) = mgr.lock() {
        let current_cid = st
            .call
            .as_ref()
            .map(|c| c.ring.call_id.as_str())
            .or_else(|| st.ring.as_ref().map(|r| r.call_id.as_str()))
            .unwrap_or("");
        let same_call = call_id.is_empty() || current_cid == call_id;
        let same_cam_session = st
            .cam_stop
            .as_ref()
            .is_some_and(|cs| Arc::ptr_eq(cs, cam_stop));
        if same_call && same_cam_session && !st.sharing_screen {
            st.cam_on = false;
            st.cam_capture_started = false;
            if let Some(old) = st.cam_stop.take() {
                old.store(true, Ordering::Relaxed);
            }
            let cs = if st.media.is_some() {
                ACTIVE_MEDIA_CALL_STATE
            } else {
                IN_ROOM_CALL_STATE
            };
            let muted = st.muted;
            if let Some(gc) = st.call.as_mut() {
                gc.set_self_media_state_with_lang(muted, false, cs, host.lang());
            }
            if st.phase == "calling"
                && let Some(ring) = st.ring.as_mut()
            {
                ring.my_video_state = Some(1);
                let me = ring.receiver.clone();
                if let Some(m) = ring
                    .partners
                    .iter_mut()
                    .find(|m| !me.is_empty() && m.id == me)
                {
                    m.video = Some(1);
                }
            }
            if let Some(media) = st.media.as_ref() {
                media.set_camera_on(false);
                media.relay_video_control("");
            }
            updated = true;
        }
    }
    if updated {
        mgr.frames.clear("grp-local");
        emit(host.as_ref(), mgr);
        if let Some(handle) = rt_handle {
            let host_bc = host.clone();
            let mgr_bc = mgr.clone();
            handle.spawn(async move {
                broadcast_media(host_bc.as_ref(), &mgr_bc).await;
            });
        }
    }
}

pub(crate) fn make_group_camera_error_cb(
    host: &Arc<dyn RtcHost>,
    mgr: &Arc<GroupManager>,
    call_id: String,
    cam_stop: Arc<AtomicBool>,
    rt_handle: Option<tokio::runtime::Handle>,
) -> CameraErrorCallback {
    let host = host.clone();
    let mgr = mgr.clone();
    Arc::new(move |_reason: String| {
        if !cam_stop.load(Ordering::Relaxed) {
            handle_camera_open_error(&host, &mgr, &call_id, &cam_stop, rt_handle.as_ref());
        }
    })
}

/// Persist and emit the optimistic group call history badge (`recommened.groupcall`)
/// immediately when a group call ends or is canceled.
pub(crate) fn record_group_call_badge(
    host: &dyn RtcHost,
    ring: &GroupRing,
    duration_secs: u64,
    fallback_dir: &str,
) {
    let thread_id = ring.effective_group_id().trim();
    let call_id = ring.call_id.trim();
    if thread_id.is_empty() || call_id.is_empty() {
        return;
    }
    let direction = if !ring.host.is_empty() && !ring.receiver.is_empty() {
        if ring.host == ring.receiver {
            "me"
        } else {
            "them"
        }
    } else {
        fallback_dir
    };
    let sender = if direction == "me" {
        ""
    } else {
        ring.host_name.as_str()
    };
    let lang = host.lang();
    let label = if ring.video {
        t(lang, "Cuộc gọi video nhóm", "Group video call")
    } else {
        t(lang, "Cuộc gọi nhóm", "Group call")
    };
    let call_id_v = call_id
        .parse::<u64>()
        .map(Value::from)
        .unwrap_or_else(|_| Value::String(call_id.to_string()));
    let group_id_v = ring
        .group_id
        .trim()
        .parse::<u64>()
        .map(Value::from)
        .unwrap_or_else(|_| Value::String(ring.group_id.clone()));
    let host_id_v = ring
        .host
        .trim()
        .parse::<u64>()
        .map(Value::from)
        .unwrap_or_else(|_| Value::String(ring.host.clone()));
    let params = json!({
        "callId": call_id_v,
        "groupId": group_id_v,
        "hostId": host_id_v,
        "type": if ring.video { 1 } else { 0 },
        "duration": duration_secs,
        "isEnableCallback": 1,
    })
    .to_string();
    let content = json!({
        "action": "recommened.groupcall",
        "title": "sendGroupCallMessage",
        "description": label,
        "params": params,
    })
    .to_string();
    let ts = now_ms();
    let cli_id = format!("grpcall-{call_id}");
    let inserted = host.record_group_call_log(&CallHistoryMsg {
        thread_id: thread_id.to_string(),
        direction: direction.to_string(),
        sender: sender.to_string(),
        sender_uid: String::new(),
        text: label.to_string(),
        ts,
        cli_msg_id: cli_id.clone(),
        msg_type: "chat.recommended".to_string(),
        content: content.clone(),
        conv_type: "group".to_string(),
    });
    if inserted {
        host.emit_event(DomainEvent::MessageReceived {
            thread_id: thread_id.to_string(),
            from_me: direction == "me",
            sender: sender.to_string(),
            sender_uid: String::new(),
            text: label.to_string(),
            ts,
            msg_type: "chat.recommended".to_string(),
            content_raw: content,
            msg_id: String::new(),
            cli_msg_id: cli_id,
            is_group: true,
            is_hidden: false,
            is_muted: false,
            is_replay: false,
        });
    }
}

/// Group diagnostic log (never logs names, avatars, sessions, or keys).
pub(crate) fn glog(host: &dyn RtcHost, msg: impl AsRef<str>) {
    let safe = crate::config::sanitize_log_text(msg.as_ref());
    let line = format!("[{}] {safe}\n", now_ms() % 1_000_000);
    eprint!("[group] {line}");
    crate::config::append_rotated_log(host.data_dir(), "group.log", &line);
}

pub(crate) fn stop_media(st: &mut Inner, frames: &FrameHub) {
    st.cam_on = false;
    st.cam_capture_started = false;
    st.sharing_screen = false;
    st.screen_share_pending = false;
    st.cam_before_screen = false;
    st.greet_tx = None;
    if let Some(cs) = st.cam_stop.take() {
        cs.store(true, Ordering::Relaxed);
    }
    if let Some(ss) = st.screen_stop.take() {
        ss.store(true, Ordering::Relaxed);
    }
    if let Some(portal) = st.screen_portal.take()
        && let Ok(rt) = tokio::runtime::Handle::try_current()
    {
        rt.spawn(async move {
            portal.close().await;
        });
    }
    if let Some(cs) = st.call_stop.take() {
        cs.store(true, Ordering::Relaxed);
    }
    if let Ok(mut sink) = st.video_sink.lock() {
        *sink = None;
    }
    frames.clear_prefix("grp-");
    if let Some(mut m) = st.media.take() {
        m.stop();
    }
}

pub(crate) fn stop_screen_share_in_state(
    st: &mut Inner,
) -> (Option<Value>, Option<PortalCastSession>) {
    let was_sharing = st.sharing_screen;
    let had_any = was_sharing || st.screen_stop.is_some() || st.screen_portal.is_some();
    st.sharing_screen = false;
    st.cam_before_screen = false;
    if let Some(ss) = st.screen_stop.take() {
        ss.store(true, Ordering::Relaxed);
    }
    let old_portal = st.screen_portal.take();
    let ss_payload = if had_any && was_sharing {
        st.call
            .as_ref()
            .map(|gc| gc.ring.sharescreen_payload(false))
    } else {
        None
    };
    (ss_payload, old_portal)
}

pub(crate) fn sync_media_roster(st: &Inner) {
    let (Some(media), Some(call)) = (st.media.as_ref(), st.call.as_ref()) else {
        return;
    };
    let uids: Vec<u32> = call
        .members
        .iter()
        .filter(|m| !matches!(m.call_state, Some(0) | Some(4)))
        .filter_map(|m| m.id.parse::<u32>().ok())
        .filter(|&u| u != 0)
        .collect();
    media.set_group_members(&uids);
}

const MAX_GROUP_MAP_ENTRIES: usize = 256;

fn is_bounded_numeric_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 24 && s.chars().all(|c| c.is_ascii_digit())
}

pub(crate) fn remember_group_map(host: &dyn RtcHost, group_id: &str, noise_id: &str) {
    let g = group_id.trim();
    let n = noise_id.trim();
    if g == n || !is_bounded_numeric_id(g) || !is_bounded_numeric_id(n) {
        return;
    }
    let mut map: serde_json::Map<String, Value> = host
        .get_setting("group_call_map")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let should_write = |map: &serde_json::Map<String, Value>, k: &str, v: &str| {
        if map.contains_key(k) {
            map.get(k).and_then(Value::as_str) != Some(v)
        } else {
            map.len() < MAX_GROUP_MAP_ENTRIES
        }
    };
    let mut dirty = false;
    if should_write(&map, g, n) {
        map.insert(g.to_string(), Value::String(n.to_string()));
        dirty = true;
    }
    if should_write(&map, n, g) {
        map.insert(n.to_string(), Value::String(g.to_string()));
        dirty = true;
    }
    if dirty && let Ok(s) = serde_json::to_string(&Value::Object(map)) {
        host.set_setting("group_call_map", &s);
    }
}
