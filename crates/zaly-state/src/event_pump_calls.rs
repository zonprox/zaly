//! Call, group-call, and OS system event handlers split from `event_pump`.

use std::sync::Arc;

use gpui::App;
use zalo_domain::events::SystemEvent;
use zalo_domain::model as domain;
use zalo_domain::model::call::{AudioTestPhase, CallState, GroupCallState};
use zalo_domain::ports::platform::SoundPort;
use zalo_engine::messaging::preview_text_of;

use crate::AppRegistry;
use crate::actions::call::{
    call_accept_opts, call_decline, call_decline_with_reply, call_hangup, call_set_audio_device,
    call_set_video_device, call_toggle_camera, call_toggle_mute, call_toggle_speaker,
};
use crate::actions::call_group::{
    group_accept, group_decline, group_hangup, group_set_audio_device, group_set_video_device,
    group_toggle_camera, group_toggle_mute, group_toggle_screen_share, group_toggle_speaker,
};
use crate::actions::chat::select_thread;
use crate::event_pump::emit_call_windows;
use crate::runtime::spawn_bg;
use crate::stores::types::{ActiveModal, AppEvent, CallUi, GroupMemberUi, GroupUi, MainTab};

fn is_call_state_busy(state: &str) -> bool {
    !matches!(state, "" | "idle" | "ended" | "incoming-ended")
}

fn is_busy_for_incoming_one_to_one(
    call_state: Option<&CallUi>,
    group_call: Option<&GroupUi>,
    incoming_call_id: u64,
) -> bool {
    call_state.is_some_and(|cur| is_call_state_busy(&cur.state) && cur.call_id != incoming_call_id)
        || group_call.is_some_and(|g| is_call_state_busy(&g.state))
}

fn is_busy_for_incoming_group(
    call_state: Option<&CallUi>,
    group_call: Option<&GroupUi>,
    incoming_call_id: &str,
) -> bool {
    call_state.is_some_and(|cur| is_call_state_busy(&cur.state))
        || group_call.is_some_and(|g| is_call_state_busy(&g.state) && g.call_id != incoming_call_id)
}

fn apply_non_incoming_call_snapshot(slot: &mut Option<CallUi>, snap: domain::CallSnapshot) {
    if matches!(
        snap.state,
        CallState::Ended | CallState::Idle | CallState::IncomingEnded
    ) {
        if snap.state == CallState::IncomingEnded {
            if slot
                .as_ref()
                .is_some_and(|cur| snap.call_id == 0 || cur.call_id == snap.call_id)
            {
                *slot = None;
            }
        } else {
            *slot = None;
        }
        return;
    }

    let cur = slot.get_or_insert_with(CallUi::default);
    cur.call_id = snap.call_id;
    cur.peer_uid = snap.peer_uid;
    if !snap.name.is_empty() {
        cur.name = snap.name;
    }
    if !snap.avatar.is_empty() {
        cur.avatar = snap.avatar;
    }
    cur.state = snap.state.as_str().into();
    if snap.video
        || matches!(
            snap.state,
            CallState::Calling | CallState::Ringing | CallState::Outgoing | CallState::Connecting
        )
    {
        cur.video = snap.video;
    }
    cur.cam_on = snap.cam_on;
    cur.sharing_screen = snap.sharing_screen;
    if snap.state == CallState::Connected {
        cur.peer_cam_on = snap.peer_cam_on;
        cur.peer_muted = snap.peer_muted;
    }
    cur.muted = snap.muted;
    cur.speaker_off = snap.speaker_off;
    if snap.started_ms > 0 {
        cur.started_ms = snap.started_ms;
    }
    cur.error = snap.error;
}

fn apply_non_incoming_group_snapshot(slot: &mut Option<GroupUi>, snap: domain::GroupCallSnapshot) {
    if matches!(
        snap.state,
        GroupCallState::Ended | GroupCallState::Idle | GroupCallState::IncomingEnded
    ) {
        if snap.state == GroupCallState::IncomingEnded {
            if slot
                .as_ref()
                .is_some_and(|g| snap.call_id.is_empty() || g.call_id == snap.call_id)
            {
                *slot = None;
            }
        } else {
            *slot = None;
        }
        return;
    }

    let g = slot.get_or_insert_with(GroupUi::default);
    g.call_id = snap.call_id;
    g.conv_id = snap.conv_id;
    g.host_id = snap.host_id;
    if !snap.name.is_empty() {
        g.name = snap.name;
    }
    if !snap.avatar.is_empty() {
        g.avatar = snap.avatar;
    }
    g.state = snap.state.as_str().into();
    g.video = snap.video;
    g.muted = snap.muted;
    g.speaker_off = snap.speaker_off;
    g.cam_on = snap.cam_on;
    g.sharing_screen = snap.sharing_screen;
    if snap.started_ms > 0 {
        g.started_ms = snap.started_ms;
    }
    g.has_media = snap.has_media;
    g.error = snap.error;
    g.count = snap.count as i64;
    if !snap.members.is_empty() {
        g.members = snap
            .members
            .into_iter()
            .map(|m| GroupMemberUi {
                id: m.id,
                name: m.name,
                avatar: m.avatar,
                muted: m.muted,
                video: m.video,
                call_state: m.call_state,
                me: m.me,
            })
            .collect();
    }
}

pub(crate) fn handle_call_snapshot(reg: &AppRegistry, snap: domain::CallSnapshot, cx: &mut App) {
    if snap.state == CallState::Incoming {
        let busy = {
            let c = reg.call.read(cx);
            is_busy_for_incoming_one_to_one(
                c.call_state.as_ref(),
                c.group_call.as_ref(),
                snap.call_id,
            )
        };
        if busy {
            let engine = Arc::clone(&reg.engine);
            let cid = snap.call_id.to_string();
            spawn_bg(async move {
                let _ = tokio::task::spawn_blocking(move || engine.calls().decline(&cid)).await;
            });
            return;
        }
        let app_locked = reg.session.read(cx).app_locked;
        if !app_locked {
            let (name, avatar) =
                resolve_caller_display(reg, &snap.peer_uid, &snap.name, &snap.avatar, cx);
            let settings = reg.settings.read(cx).shell_settings.clone();
            reg.platform.sound_service().start_ringtone_loop(&settings);
            reg.call.update(cx, |c, cx| {
                c.call_state = Some(CallUi {
                    call_id: snap.call_id,
                    peer_uid: snap.peer_uid,
                    name,
                    avatar,
                    state: snap.state.as_str().into(),
                    video: snap.video,
                    cam_on: snap.cam_on,
                    started_ms: snap.started_ms,
                    ..CallUi::default()
                });
                cx.notify();
            });
        } else {
            reg.call.update(cx, |c, cx| {
                c.call_state = Some(CallUi {
                    call_id: snap.call_id,
                    peer_uid: snap.peer_uid,
                    state: snap.state.as_str().into(),
                    video: snap.video,
                    cam_on: snap.cam_on,
                    started_ms: snap.started_ms,
                    ..CallUi::default()
                });
                cx.notify();
            });
        }
        emit_call_windows(reg, cx);
        return;
    }

    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();

    if matches!(snap.state, CallState::Ended | CallState::Idle) {
        reg.engine.calls().clear_frames_prefix("call:");
    }

    reg.call.update(cx, |c, cx| {
        apply_non_incoming_call_snapshot(&mut c.call_state, snap);
        cx.notify();
    });
    emit_call_windows(reg, cx);
}

pub(crate) fn handle_call_video_frame(
    reg: &AppRegistry,
    width: u32,
    height: u32,
    is_local: bool,
    cx: &mut App,
) {
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut cur) = c.call_state {
            let mut changed = false;
            if is_local {
                if !cur.has_local_video {
                    cur.has_local_video = true;
                    changed = true;
                }
            } else {
                if !cur.has_remote_video {
                    cur.has_remote_video = true;
                    changed = true;
                }
                if width > 0 && height > 0 {
                    if cur.video_w != width || cur.video_h != height {
                        cur.video_w = width;
                        cur.video_h = height;
                        changed = true;
                    }
                    let portrait = height > width;
                    if portrait != cur.is_portrait {
                        cur.portrait_streak = cur.portrait_streak.saturating_add(1);
                        if cur.portrait_streak >= 3 {
                            cur.is_portrait = portrait;
                            cur.portrait_streak = 0;
                            changed = true;
                        }
                    } else {
                        cur.portrait_streak = 0;
                    }
                }
            }
            if changed {
                cx.notify();
            }
        }
    });
}

pub(crate) fn handle_group_call_snapshot(
    reg: &AppRegistry,
    snap: domain::GroupCallSnapshot,
    cx: &mut App,
) {
    if snap.state == GroupCallState::Incoming {
        let busy = {
            let c = reg.call.read(cx);
            is_busy_for_incoming_group(c.call_state.as_ref(), c.group_call.as_ref(), &snap.call_id)
        };
        if busy {
            let engine = Arc::clone(&reg.engine);
            let cid = snap.call_id;
            spawn_bg(async move {
                let _ = engine.calls().group_decline(&cid).await;
            });
            return;
        }
        let app_locked = reg.session.read(cx).app_locked;
        if !app_locked {
            let (name, avatar) =
                resolve_caller_display(reg, &snap.conv_id, &snap.name, &snap.avatar, cx);
            let settings = reg.settings.read(cx).shell_settings.clone();
            reg.platform.sound_service().start_ringtone_loop(&settings);
            reg.call.update(cx, |c, cx| {
                c.group_call = Some(GroupUi {
                    call_id: snap.call_id,
                    conv_id: snap.conv_id,
                    host_id: snap.host_id,
                    name,
                    avatar,
                    state: snap.state.as_str().into(),
                    video: snap.video,
                    cam_on: snap.cam_on,
                    started_ms: snap.started_ms,
                    count: snap.count as i64,
                    ..GroupUi::default()
                });
                cx.notify();
            });
        } else {
            reg.call.update(cx, |c, cx| {
                c.group_call = Some(GroupUi {
                    call_id: snap.call_id,
                    conv_id: snap.conv_id,
                    host_id: snap.host_id,
                    state: snap.state.as_str().into(),
                    video: snap.video,
                    cam_on: snap.cam_on,
                    started_ms: snap.started_ms,
                    count: snap.count as i64,
                    ..GroupUi::default()
                });
                cx.notify();
            });
        }
        emit_call_windows(reg, cx);
        return;
    }

    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();

    let clear_roster = matches!(
        snap.state,
        GroupCallState::Ended | GroupCallState::Idle | GroupCallState::IncomingEnded
    );
    if matches!(snap.state, GroupCallState::Ended | GroupCallState::Idle) {
        reg.engine.calls().clear_frames_prefix("gcall:");
    }

    reg.call.update(cx, |c, cx| {
        apply_non_incoming_group_snapshot(&mut c.group_call, snap);
        if clear_roster && c.group_call.is_none() {
            c.roster_group_id.clear();
            c.roster_group_members.clear();
            c.roster_loading = false;
        }
        cx.notify();
    });
    emit_call_windows(reg, cx);
}

pub(crate) fn handle_audio_test_level(reg: &AppRegistry, session_id: u64, rms: f32, cx: &mut App) {
    reg.settings.update(cx, |s, cx| {
        if (s.audio_test_session_id == 0 || s.audio_test_session_id == session_id)
            && s.audio_test_phase != AudioTestPhase::Idle
        {
            s.audio_test_level = rms.clamp(0.0, 1.0);
            cx.notify();
        }
    });
}

pub(crate) fn handle_audio_test_state(
    reg: &AppRegistry,
    session_id: u64,
    phase: AudioTestPhase,
    cx: &mut App,
) {
    reg.settings.update(cx, |s, cx| {
        s.audio_test_session_id = session_id;
        s.audio_test_phase = phase;
        if phase == AudioTestPhase::RecordedReady {
            s.audio_record_ready = true;
        }
        if phase == AudioTestPhase::Idle {
            s.audio_test_level = 0.0;
        }
        cx.notify();
    });
}

pub(crate) fn handle_camera_preview_frame(
    reg: &AppRegistry,
    seq: u64,
    width: u32,
    height: u32,
    cx: &mut App,
) {
    reg.settings.update(cx, |s, cx| {
        if s.cam_preview_active {
            s.cam_preview_seq = seq;
            s.cam_preview_width = width;
            s.cam_preview_height = height;
            cx.notify();
        }
    });
}

pub(crate) fn route_open_group_invite(
    overlay: &mut crate::stores::OverlayStore,
    raw_url: &str,
    logged_in: bool,
    app_locked: bool,
) -> Option<String> {
    let clean = zalo_content::text::links::extract_zalo_group_invite_link(raw_url)?;
    if logged_in && !app_locked {
        overlay.pending_invite_link = None;
        Some(clean)
    } else {
        overlay.pending_invite_link = Some(clean);
        None
    }
}

pub(crate) fn handle_system_event(reg: &AppRegistry, ev: SystemEvent, cx: &mut App) {
    match ev {
        SystemEvent::ShowMainWindow => {
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::FocusMainWindow);
            });
            return;
        }
        SystemEvent::ToggleMainWindow => {
            reg.overlay.update(cx, |o, cx| {
                o.request_toggle_main_window(cx);
            });
            return;
        }
        SystemEvent::QuitApp => {
            crate::actions::chat_draft::flush_thread_draft_on_quit(cx);
            reg.platform.mark_quitting();
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::QuitApp);
            });
            cx.quit();
            return;
        }
        SystemEvent::SwitchAccount { uid } => {
            reg.switch_to_account(&uid, cx);
            return;
        }
        SystemEvent::AddAccount => {
            reg.add_account(cx);
            return;
        }
        SystemEvent::OpenGroupInvite { url } => {
            let (logged_in, app_locked) = {
                let s = reg.session.read(cx);
                (s.logged_in, s.app_locked)
            };
            let immediate = reg.overlay.update(cx, |o, cx| {
                let res = route_open_group_invite(o, &url, logged_in, app_locked);
                cx.emit(AppEvent::FocusMainWindow);
                cx.notify();
                res
            });
            if let Some(clean_url) = immediate {
                crate::actions::group::open_group_invite_link(clean_url, cx);
            }
            return;
        }
        _ => {}
    }

    let unlocked_and_logged_in = {
        let s = reg.session.read(cx);
        s.logged_in && !s.app_locked
    };
    if !unlocked_and_logged_in {
        if matches!(
            ev,
            SystemEvent::OpenThread { .. }
                | SystemEvent::OpenMessages
                | SystemEvent::OpenSettings
                | SystemEvent::OpenSync
        ) {
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::FocusMainWindow);
            });
        }
        return;
    }

    match ev {
        SystemEvent::ShowMainWindow
        | SystemEvent::ToggleMainWindow
        | SystemEvent::QuitApp
        | SystemEvent::SwitchAccount { .. }
        | SystemEvent::AddAccount
        | SystemEvent::OpenGroupInvite { .. } => {}
        SystemEvent::OpenThread {
            thread_id,
            activation_token,
        } => {
            if let Some(tok) = activation_token.filter(|s| !s.trim().is_empty()) {
                reg.platform.store_activation_token(tok);
            }
            select_thread(thread_id, cx);
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::FocusMainWindow);
            });
        }
        SystemEvent::OpenMessages => {
            reg.overlay.update(cx, |o, cx| {
                o.rail_tab = MainTab::Messages;
                o.close_overlay_modals();
                cx.emit(AppEvent::FocusMainWindow);
                cx.notify();
            });
        }
        SystemEvent::OpenSettings => {
            reg.overlay.update(cx, |o, cx| {
                o.close_popovers();
                cx.emit(AppEvent::OpenSettingsWindow(None));
                cx.notify();
            });
        }
        SystemEvent::OpenSync => {
            reg.overlay.update(cx, |o, cx| {
                o.open_modal(ActiveModal::Sync);
                cx.emit(AppEvent::FocusMainWindow);
                cx.notify();
            });
        }
        SystemEvent::CallAccept { no_cam } => call_accept_opts(!no_cam, false, no_cam, cx),
        SystemEvent::CallDecline => call_decline(cx),
        SystemEvent::CallDeclineWithReply { text } => call_decline_with_reply(text, cx),
        SystemEvent::CallToggleMute => call_toggle_mute(cx),
        SystemEvent::CallToggleSpeaker => call_toggle_speaker(cx),
        SystemEvent::CallToggleCamera => call_toggle_camera(cx),
        SystemEvent::CallHangup => call_hangup(cx),
        SystemEvent::CallSetAudioDevice { input, output } => {
            call_set_audio_device(input, output, cx)
        }
        SystemEvent::CallSetVideoDevice { path } => call_set_video_device(path, cx),
        SystemEvent::GroupCallAccept => group_accept(cx),
        SystemEvent::GroupCallDecline => group_decline(cx),
        SystemEvent::GroupCallToggleMute => group_toggle_mute(cx),
        SystemEvent::GroupCallToggleSpeaker => group_toggle_speaker(cx),
        SystemEvent::GroupCallToggleCamera => group_toggle_camera(cx),
        SystemEvent::GroupCallToggleScreenShare => group_toggle_screen_share(cx),
        SystemEvent::GroupCallHangup => group_hangup(cx),
        SystemEvent::GroupCallSetAudioDevice { input, output } => {
            group_set_audio_device(input, output, cx)
        }
        SystemEvent::GroupCallSetVideoDevice { path } => group_set_video_device(path, cx),
    }
}

fn resolve_caller_display(
    reg: &AppRegistry,
    id: &str,
    fallback_name: &str,
    fallback_avatar: &str,
    cx: &App,
) -> (String, String) {
    let threads = &reg.conversation.read(cx).threads;
    if let Some(th) = threads.iter().find(|t| t.id == id) {
        let name = if !fallback_name.is_empty() {
            fallback_name.to_string()
        } else {
            th.name.clone()
        };
        let avatar = if !fallback_avatar.is_empty() {
            fallback_avatar.to_string()
        } else {
            th.avatar.clone()
        };
        return (name, avatar);
    }
    let name = if fallback_name.is_empty() {
        id.to_string()
    } else {
        fallback_name.to_string()
    };
    (name, fallback_avatar.to_string())
}

/// Return `true` iff `m` explicitly mentions `my_uid` or `@All` (`uid == "-1"`) via structured
/// Zalo `mentions[].uid` metadata (never via plain-text substring matching).
pub fn msg_mentions_user(m: &domain::Message, my_uid: &str) -> bool {
    let target = my_uid.trim();
    if m.mentions.iter().any(|sp| {
        let u = sp.uid.trim();
        u == "-1" || (!target.is_empty() && u == target)
    }) {
        return true;
    }
    if m.raw.is_empty() || !m.raw.contains("mentions") {
        return false;
    }
    let check_arr = |arr: &[serde_json::Value]| -> bool {
        arr.iter().any(|item| {
            let u = match item.get("uid") {
                Some(serde_json::Value::String(s)) => s.trim().to_string(),
                Some(serde_json::Value::Number(n)) => n.to_string(),
                _ => String::new(),
            };
            u == "-1" || (!target.is_empty() && u == target)
        })
    };
    let check_val = |v: &serde_json::Value| -> bool {
        match v {
            serde_json::Value::Array(arr) => check_arr(arr),
            serde_json::Value::String(s) => serde_json::from_str::<serde_json::Value>(s)
                .ok()
                .and_then(|p| p.as_array().map(|a| check_arr(a)))
                .unwrap_or(false),
            _ => false,
        }
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&m.raw) else {
        return false;
    };
    if val.get("mentions").is_some_and(check_val) {
        return true;
    }
    if val.pointer("/propertyExt/mentions").is_some_and(check_val) {
        return true;
    }
    false
}

/// Update thread list preview, timestamp, and unread counter from an incoming or sent message.
pub fn update_thread_from_message(
    threads: &mut [domain::Thread],
    tid: &str,
    m: &domain::Message,
    unread_inc: bool,
    my_uid: &str,
) -> bool {
    let Some(th) = threads.iter_mut().find(|t| t.id == tid) else {
        return false;
    };
    let preview = preview_text_of(m);
    if m.ts >= th.last_ts && !preview.is_empty() {
        th.last = preview;
        th.last_ts = m.ts;
        th.last_mine = m.mine;
        th.last_sender = if m.mine {
            String::new()
        } else {
            m.sender.clone()
        };
    }
    if unread_inc {
        th.unread = th.unread.saturating_add(1);
        if !m.mine && msg_mentions_user(m, my_uid) {
            th.unread_mention = true;
        }
    }
    true
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReceivedThreadFlags {
    pub is_group: bool,
    pub is_hidden: bool,
    pub is_muted: bool,
}

/// Update an existing thread from a received message, or insert a provisional [`domain::Thread`]
/// when `tid` is not yet in `threads`.
///
/// Returns `(known_before, thread_name, is_group, muted, hidden)`.
pub(crate) fn upsert_thread_from_received_message(
    threads: &mut Vec<domain::Thread>,
    tid: &str,
    m: &domain::Message,
    unread_inc: bool,
    my_uid: &str,
    flags: ReceivedThreadFlags,
    fallback_sender: &str,
) -> (bool, String, bool, bool, bool) {
    if update_thread_from_message(threads, tid, m, unread_inc, my_uid)
        && let Some(th) = threads.iter().find(|t| t.id == tid)
    {
        return (true, th.name.clone(), th.group, th.muted, th.hidden);
    }
    let preview = preview_text_of(m);
    let resolved_sender = if !fallback_sender.trim().is_empty() {
        fallback_sender.to_string()
    } else if !m.sender.trim().is_empty() {
        m.sender.clone()
    } else {
        String::new()
    };
    let name = if !resolved_sender.is_empty() {
        resolved_sender.clone()
    } else {
        tid.to_string()
    };
    let last_sender = if m.mine {
        String::new()
    } else {
        resolved_sender
    };
    let unread = i64::from(unread_inc);
    let unread_mention = unread_inc && !m.mine && msg_mentions_user(m, my_uid);
    threads.push(domain::Thread {
        id: tid.to_string(),
        name: name.clone(),
        group: flags.is_group,
        hidden: flags.is_hidden,
        muted: flags.is_muted,
        last: preview,
        last_ts: m.ts,
        last_mine: m.mine,
        last_sender,
        unread,
        unread_mention,
        ..Default::default()
    });
    (false, name, flags.is_group, flags.is_muted, flags.is_hidden)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_thread_from_message_increments_unread_and_updates_preview() {
        let mut threads = vec![domain::Thread {
            id: "t1".into(),
            last: "Old".into(),
            last_ts: 100,
            unread: 1,
            ..Default::default()
        }];
        let msg = domain::Message {
            id: "m2".into(),
            text: "Hello there".into(),
            ts: 200,
            mine: false,
            ..Default::default()
        };
        assert!(update_thread_from_message(
            &mut threads,
            "t1",
            &msg,
            true,
            "me1"
        ));
        assert_eq!(threads[0].last, "Hello there");
        assert_eq!(threads[0].last_ts, 200);
        assert_eq!(threads[0].unread, 2);
        assert!(!threads[0].unread_mention);

        // Plain-text email `mail@all.com` must NOT trigger unread_mention.
        let email_msg = domain::Message {
            id: "m3".into(),
            text: "Contact mail@all.com please".into(),
            ts: 250,
            mine: false,
            ..Default::default()
        };
        assert!(update_thread_from_message(
            &mut threads,
            "t1",
            &email_msg,
            true,
            "me1"
        ));
        assert!(!threads[0].unread_mention);

        // Structured @All (`uid: "-1"`) triggers unread_mention.
        let mention_msg = domain::Message {
            id: "m4".into(),
            text: "@All check in".into(),
            ts: 300,
            mine: false,
            mentions: vec![domain::MentionSpan {
                uid: "-1".into(),
                pos: 0,
                len: 4,
            }],
            ..Default::default()
        };
        assert!(update_thread_from_message(
            &mut threads,
            "t1",
            &mention_msg,
            true,
            "me1"
        ));
        assert!(threads[0].unread_mention);

        assert!(!update_thread_from_message(
            &mut threads,
            "missing",
            &msg,
            true,
            "me1",
        ));
    }

    #[test]
    fn incoming_ended_clears_matching_call_and_does_not_block_next_call() {
        let mut slot = Some(CallUi {
            call_id: 111,
            state: "incoming".into(),
            ..CallUi::default()
        });
        // Mismatched IncomingEnded must not clobber a different active call.
        apply_non_incoming_call_snapshot(
            &mut slot,
            domain::CallSnapshot {
                call_id: 999,
                state: CallState::IncomingEnded,
                ..Default::default()
            },
        );
        assert!(slot.is_some());

        // Matching IncomingEnded clears the slot.
        apply_non_incoming_call_snapshot(
            &mut slot,
            domain::CallSnapshot {
                call_id: 111,
                state: CallState::IncomingEnded,
                ..Default::default()
            },
        );
        assert!(slot.is_none());

        // Even while a local decline animation holds `incoming-ended`, a new incoming call is NOT busy.
        let ended_ui = CallUi {
            call_id: 111,
            state: "incoming-ended".into(),
            ..CallUi::default()
        };
        assert!(!is_busy_for_incoming_one_to_one(Some(&ended_ui), None, 222));
        assert!(!is_busy_for_incoming_group(Some(&ended_ui), None, "g222"));

        let active_ui = CallUi {
            call_id: 111,
            state: "connected".into(),
            ..CallUi::default()
        };
        assert!(is_busy_for_incoming_one_to_one(Some(&active_ui), None, 222));
        assert!(is_busy_for_incoming_group(Some(&active_ui), None, "g222"));
    }

    #[test]
    fn connected_snapshot_preserves_video_and_updates_peer_flags() {
        let mut slot = Some(CallUi {
            call_id: 42,
            peer_uid: "u1".into(),
            state: "connected".into(),
            video: true,
            peer_cam_on: true,
            peer_muted: true,
            ..CallUi::default()
        });
        apply_non_incoming_call_snapshot(
            &mut slot,
            domain::CallSnapshot {
                call_id: 42,
                peer_uid: "u1".into(),
                state: CallState::Connected,
                video: true,
                cam_on: true,
                sharing_screen: false,
                peer_cam_on: true,
                peer_muted: true,
                muted: false,
                speaker_off: false,
                ..Default::default()
            },
        );
        let cur = slot.expect("active call remains");
        assert!(cur.video);
        assert!(cur.peer_cam_on);
        assert!(cur.peer_muted);
    }

    #[test]
    fn pending_invite_link_defers_while_logged_out_or_locked_and_flushes_when_unlocked() {
        let mut overlay = crate::stores::OverlayStore::new();
        // Logged out -> deferred in pending_invite_link.
        assert!(
            route_open_group_invite(&mut overlay, "https://zalo.me/g/abc123", false, false)
                .is_none()
        );
        assert_eq!(
            overlay.pending_invite_link.as_deref(),
            Some("https://zalo.me/g/abc123")
        );

        // App locked -> still deferred.
        assert!(
            route_open_group_invite(&mut overlay, "https://zalo.me/g/xyz789", true, true).is_none()
        );
        assert_eq!(
            overlay.pending_invite_link.as_deref(),
            Some("https://zalo.me/g/xyz789")
        );

        // Logged in and unlocked -> immediately returned and pending slot cleared.
        let taken = overlay.pending_invite_link.take().unwrap();
        let immediate = route_open_group_invite(&mut overlay, &taken, true, false);
        assert_eq!(immediate.as_deref(), Some("https://zalo.me/g/xyz789"));
        assert!(overlay.pending_invite_link.is_none());

        // Non-invite URLs are ignored.
        assert!(
            route_open_group_invite(&mut overlay, "https://example.com/evil", false, false)
                .is_none()
        );
        assert!(overlay.pending_invite_link.is_none());
    }

    #[test]
    fn incoming_to_incoming_ended_preserves_composer_drafts_and_synthesizes_no_outgoing_bubble() {
        let mut call_store = crate::stores::CallStore::new();
        let mut chat_store = crate::stores::ChatStore::new();
        let mut composer_store = crate::stores::ComposerStore::new();

        composer_store.draft = "Unfinished reply draft".into();
        composer_store.draft_thread_id = Some("peer-1".into());
        composer_store.reply_to = Some(domain::Message {
            id: "orig-1".into(),
            text: "Quoted message".into(),
            ..Default::default()
        });
        chat_store.messages.push(domain::Message {
            id: "m-1".into(),
            text: "Earlier message".into(),
            ts: 1000,
            ..Default::default()
        });

        // Incoming call starts.
        call_store.call_state = Some(CallUi {
            call_id: 777,
            peer_uid: "peer-1".into(),
            state: CallState::Incoming.as_str().into(),
            ..CallUi::default()
        });

        // Incoming call ends without connecting (missed/cancelled/answered elsewhere).
        apply_non_incoming_call_snapshot(
            &mut call_store.call_state,
            domain::CallSnapshot {
                call_id: 777,
                peer_uid: "peer-1".into(),
                state: CallState::IncomingEnded,
                error: "answered_elsewhere".into(),
                ..Default::default()
            },
        );

        assert!(call_store.call_state.is_none());
        assert_eq!(composer_store.draft, "Unfinished reply draft");
        assert_eq!(composer_store.draft_thread_id.as_deref(), Some("peer-1"));
        assert!(composer_store.reply_to.is_some());
        assert_eq!(chat_store.messages.len(), 1);
        assert!(
            chat_store
                .messages
                .iter()
                .all(|m| m.attachment.as_ref().is_none_or(|a| a.kind != "call"))
        );
    }
}
