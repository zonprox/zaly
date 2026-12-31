//! Domain & OS event pump consuming `ZaloEngine::take_events()` into scoped [`crate::AppRegistry`] stores.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp};
use zalo_domain::events::{DomainEvent, SecurityWarningKind};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_domain::model::auth::QrPhase;
use zalo_domain::model::call::VirtualBgMode;
use zalo_domain::model::settings::ShellSettingsPatch;
use zalo_domain::ports::platform::{MemoryTrimPort as _, NotificationPort as _, SoundPort};

use crate::AppRegistry;
use crate::actions::auth::{load_me, reset_session, start_qr};
use crate::actions::chat::{
    hydrate_threads_local_instant, load_notifications_now, load_threads, refresh_threads_async,
    refresh_threads_local_instant, refresh_threads_now, reload_chat_keep_scroll,
};
use crate::actions::chat_helpers::sync_summary;
use crate::actions::chat_search::load_info_coalesced;
use crate::actions::now_ms;
use crate::actions::social::load_contacts_now;
pub use crate::event_pump_calls::update_thread_from_message;
use crate::event_pump_calls::{
    handle_audio_test_level, handle_audio_test_state, handle_call_snapshot,
    handle_call_video_frame, handle_camera_preview_frame, handle_group_call_snapshot,
    handle_system_event,
};
use crate::event_pump_messages::{
    ReactionEventInput, handle_message_deleted, handle_message_recalled, handle_message_received,
    handle_reaction_event,
};
use crate::media_cache::MediaCache;
use crate::runtime::{spawn_bg, trim_c_heap_throttled};
use crate::stores::types::{ActiveCallSnapshot, ActiveModal, AppEvent};

/// Start the async domain/system event consumer loop.
pub fn start_event_pump(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(mut rx) = reg.engine.take_events() else {
        return;
    };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut batch = Vec::with_capacity(32);
        while let Some(ev) = rx.recv().await {
            batch.clear();
            batch.push(ev);
            while batch.len() < 32 {
                match rx.try_recv() {
                    Ok(next) => batch.push(next),
                    Err(_) => break,
                }
            }
            cx.update(|cx| {
                for ev in batch.drain(..) {
                    dispatch_domain_event(&reg, ev, cx);
                }
            });
        }
    })
    .detach();
}

/// Start periodic lightweight refresh and GPU/RAM maintenance.
pub fn start_periodic_refresh(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut tick = 0u64;
        loop {
            cx.background_executor()
                .timer(Duration::from_secs(15))
                .await;
            tick = tick.wrapping_add(1);

            cx.update(|cx| {
                MediaCache::flush_dropped_images(cx);
                let hidden = reg.is_hidden_in_tray();
                if !hidden && tick.is_multiple_of(4) && reg.logged_in(cx) {
                    let guard = reg.session_guard(cx);
                    let reg_bg = reg.clone();
                    cx.spawn(async move |cx: &mut AsyncApp| {
                        refresh_threads_async(&reg_bg, &guard, cx).await;
                    })
                    .detach();
                }
                if !hidden && tick.is_multiple_of(3) {
                    let engine = Arc::clone(&reg.engine);
                    let platform = Arc::clone(&reg.platform);
                    spawn_bg(async move {
                        let unloaded = tokio::task::spawn_blocking(move || {
                            engine.unload_ocr_model_if_idle(Duration::from_secs(45))
                        })
                        .await
                        .unwrap_or(false);
                        if unloaded {
                            platform.purge_allocator_memory();
                        }
                    });
                }
                if !hidden && tick.is_multiple_of(8) {
                    trim_c_heap_throttled(60);
                }
            });
        }
    })
    .detach();
}

pub(crate) fn emit_call_windows(reg: &AppRegistry, cx: &mut App) {
    let suppress_windows = {
        let s = reg.session.read(cx);
        !s.logged_in || s.app_locked
    };
    if suppress_windows {
        reg.call.update(cx, |_, cx| {
            cx.emit(AppEvent::SyncIncomingCallWindow(None));
            cx.emit(AppEvent::SyncActiveCallWindow(ActiveCallSnapshot::None));
            cx.notify();
        });
        return;
    }
    let shell_settings = reg.settings.read(cx).shell_settings.clone();
    reg.call.update(cx, |c, cx| {
        cx.emit(AppEvent::SyncIncomingCallWindow(
            c.incoming_popup_state(&shell_settings),
        ));
        cx.emit(AppEvent::SyncActiveCallWindow(c.active_call_snapshot()));
        cx.notify();
    });
}

fn dispatch_domain_event(reg: &AppRegistry, ev: DomainEvent, cx: &mut App) {
    match ev {
        DomainEvent::QrStatus(qr) => handle_qr_status(reg, qr, cx),
        DomainEvent::QrDone {
            uid,
            ws_urls: _,
            auto_sync: _,
        } => {
            let had_prior = {
                let s = reg.session.read(cx);
                let o = reg.overlay.read(cx);
                s.logged_in || !s.my_uid.is_empty() || !o.doc_preview.cache.is_empty()
            };
            if had_prior {
                reset_session(cx);
            }
            reg.switch_account_shell_settings_async(Some(uid.clone()), cx);
            reg.session.update(cx, |s, cx| {
                s.logged_in = true;
                s.my_uid = uid.clone();
                s.account = format!("uid {uid}");
                s.qr_busy = false;
                s.qr_image = None;
                s.qr_err = false;
                s.qr_msg.clear();
                cx.emit(AppEvent::LoggedInChanged(true));
                cx.notify();
            });
            crate::actions::privacy::refresh_app_lock_status(cx);
            crate::actions::media::hydrate_media_rot_from_disk(cx);
            crate::actions::media::hydrate_saved_albums(cx);
            hydrate_threads_local_instant(cx);
            load_threads(cx);
            load_me(cx);
            crate::actions::picker::load_emoji(cx);
            crate::actions::social::hydrate_aliases_now(cx);
            load_contacts_now(cx);
            load_notifications_now(cx);
            reg.sync_tray_accounts(cx);
            reg.flush_pending_invite_link(cx);
        }
        DomainEvent::SessionExpired => {
            let lang = reg.lang(cx);
            reset_session(cx);
            reg.show_toast(
                t(
                    lang,
                    "Phiên đăng nhập đã hết hạn hoặc được thay thế",
                    "Session expired or replaced on another device",
                ),
                true,
                cx,
            );
            start_qr(cx);
        }
        DomainEvent::LoggedOut { wiped: _ } => {
            let lang = reg.lang(cx);
            reset_session(cx);
            reg.show_toast(t(lang, "Đã đăng xuất", "Logged out"), false, cx);
            start_qr(cx);
        }
        DomainEvent::MessageReceived { .. } => handle_message_received(reg, &ev, cx),
        DomainEvent::MessageReceipt {
            thread_id,
            seen,
            msg_id,
            ..
        } => {
            if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                reg.chat.update(cx, |c, cx| {
                    let mut changed = false;
                    for m in &mut c.messages {
                        if !m.mine || m.failed || m.pending {
                            continue;
                        }
                        let eligible = if msg_id > 0 {
                            m.id.parse::<i64>().is_ok_and(|id| id <= msg_id)
                        } else {
                            true
                        };
                        if !eligible {
                            continue;
                        }
                        if !m.delivered {
                            m.delivered = true;
                            changed = true;
                        }
                        if seen && !m.seen {
                            m.seen = true;
                            changed = true;
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                });
            }
        }
        DomainEvent::MessageReaction {
            thread_id,
            msg_id,
            cli_msg_id,
            icon,
            uid,
            sender_name,
            removed,
            ..
        } => handle_reaction_event(
            reg,
            ReactionEventInput {
                thread_id,
                msg_id,
                cli_msg_id,
                icon,
                uid,
                sender_name,
                removed,
            },
            cx,
        ),
        DomainEvent::MessageDeleted { thread_id, ids } => {
            handle_message_deleted(reg, &thread_id, &ids, cx);
        }
        DomainEvent::MessageRecalled {
            thread_id,
            ids,
            is_latest: _,
        } => {
            handle_message_recalled(reg, &thread_id, &ids, cx);
        }
        DomainEvent::PinUpdated { thread_id } => {
            if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                load_info_coalesced(cx);
            }
        }
        DomainEvent::CloudSync { .. } => {
            if reg.logged_in(cx) {
                refresh_threads_now(cx);
            }
        }
        DomainEvent::UnreadCleared { thread_id } => {
            let changed = reg.conversation.update(cx, |c, cx| {
                let ch = c.clear_unread(&thread_id);
                if ch {
                    cx.notify();
                }
                ch
            });
            if changed {
                reg.sync_unread_badge(cx);
            }
            reg.platform.dismiss_read_threads(&[thread_id]);
        }
        DomainEvent::Typing { thread_id, stopped } => {
            if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                reg.chat.update(cx, |c, cx| {
                    c.typing_until = if stopped {
                        0
                    } else {
                        (now_ms().max(0) as u64).saturating_add(5_000)
                    };
                    cx.notify();
                });
            }
        }
        DomainEvent::Presence {
            thread_id,
            last_online_ms,
        } => {
            let text = if last_online_ms <= 0 {
                "online".to_string()
            } else {
                "Vừa mới truy cập".to_string()
            };
            reg.conversation.update(cx, |c, cx| {
                if let Some(th) = c.threads.iter_mut().find(|t| t.id == thread_id)
                    && th.presence != text
                {
                    th.presence = text;
                    cx.notify();
                }
            });
        }
        DomainEvent::PollUpdated { thread_id: _, poll } => {
            if let Some(info) = poll {
                let pid = info.poll_id;
                let active_pid = match &reg.overlay.read(cx).active_modal {
                    Some(ActiveModal::PollDetail { modal, .. }) => modal.poll.poll_id,
                    _ => 0,
                };
                reg.chat.update(cx, |c, cx| {
                    c.cache_poll_info(pid, info.clone(), active_pid);
                    c.poll_rev = c.poll_rev.wrapping_add(1);
                    cx.notify();
                });
                reg.overlay.update(cx, |o, cx| {
                    if let Some(ActiveModal::PollDetail { modal, .. }) = o.active_modal.as_mut()
                        && modal.poll.poll_id == pid
                    {
                        modal.poll = info;
                        cx.notify();
                    }
                });
            }
        }
        DomainEvent::FriendsChanged { source, .. } => {
            crate::actions::social::refresh_friends_silent(cx);
            crate::actions::social::hydrate_aliases_now(cx);
            if source.contains("alias") {
                refresh_threads_now(cx);
            }
            load_notifications_now(cx);
        }
        DomainEvent::HiddenThreadsChanged => {
            refresh_threads_now(cx);
        }
        DomainEvent::GroupInfoInvalidated { group_id } => {
            crate::actions::chat_search::refresh_group_info_for_active_thread(group_id, cx);
        }
        DomainEvent::OaActionConsumed {
            thread_id: _,
            msg_id: _,
            action_key,
        } => {
            reg.chat.update(cx, |c, cx| {
                c.mark_oa_action_consumed(action_key);
                cx.notify();
            });
        }
        DomainEvent::UploadProgress {
            file_id,
            uploaded,
            total,
        } => {
            reg.chat.update(cx, |c, cx| {
                c.uploads.insert(file_id, (uploaded, total));
                cx.notify();
            });
        }
        DomainEvent::UploadCompleted { file_id, .. } => {
            reg.chat.update(cx, |c, cx| {
                c.uploads.remove(&file_id);
                cx.notify();
            });
        }
        DomainEvent::SyncProgress(progress) => {
            let lang = reg.lang(cx);
            let msg = sync_summary(lang, &progress);
            let running = progress.running;
            let saved = progress.messages;
            let active_tid = reg.conversation.read(cx).active.clone();
            let (refresh_local, need_reload) = reg.conversation.update(cx, |c, cx| {
                c.sync_msg = msg;
                c.sync_progress = progress;
                let due = saved > 0
                    && (c.last_sync_reload.0 != Some(saved) || !running)
                    && (c.last_sync_reload.1.elapsed() >= Duration::from_secs(3) || !running);
                let reload = active_tid.as_ref().filter(|_| due).cloned();
                if due {
                    c.last_sync_reload = (Some(saved), Instant::now());
                }
                cx.notify();
                (due, reload)
            });
            if refresh_local {
                refresh_threads_local_instant(cx);
            }
            if let Some(tid) = need_reload {
                reload_chat_keep_scroll(tid, cx);
            }
        }
        DomainEvent::SyncPostprocessDone => {
            load_threads(cx);
            if let Some(tid) = reg.conversation.read(cx).active.clone() {
                reload_chat_keep_scroll(tid, cx);
            }
        }
        DomainEvent::WsReconnected => {
            let active_tid = reg.conversation.read(cx).active.clone();
            load_threads(cx);
            if let Some(tid) = active_tid {
                reload_chat_keep_scroll(tid, cx);
            }
        }
        DomainEvent::CallState(snap) => handle_call_snapshot(reg, snap, cx),
        DomainEvent::CallVideoFrame {
            width,
            height,
            is_local,
            ..
        } => handle_call_video_frame(reg, width, height, is_local, cx),
        DomainEvent::CallPeerCam {
            call_id,
            on,
            screen_share: _,
        } => {
            reg.call.update(cx, |c, cx| {
                if let Some(ref mut cur) = c.call_state
                    && cur.call_id == call_id
                {
                    cur.peer_cam_on = on;
                    if !on {
                        cur.has_remote_video = false;
                    }
                    cx.notify();
                }
            });
            emit_call_windows(reg, cx);
        }
        DomainEvent::CallPeerMute { call_id, muted } => {
            reg.call.update(cx, |c, cx| {
                if let Some(ref mut cur) = c.call_state
                    && cur.call_id == call_id
                {
                    cur.peer_muted = muted;
                    cx.notify();
                }
            });
            emit_call_windows(reg, cx);
        }
        DomainEvent::GroupCallState(snap) => handle_group_call_snapshot(reg, snap, cx),
        DomainEvent::GroupCallVideoFrame { .. } => {
            reg.call.update(cx, |c, cx| {
                if let Some(ref mut g) = c.group_call
                    && !g.has_media
                {
                    g.has_media = true;
                    cx.notify();
                }
            });
        }
        DomainEvent::GroupCallSpeaking { ssrc, speaking } => {
            reg.call.update(cx, |c, cx| {
                if let Some(ref mut g) = c.group_call {
                    if speaking {
                        if !g.speaking.contains(&ssrc) {
                            g.speaking.push(ssrc);
                        }
                    } else {
                        g.speaking.retain(|&s| s != ssrc);
                    }
                    cx.notify();
                }
            });
        }
        DomainEvent::GroupCallMicLevel { level } => {
            let t = now_ms();
            reg.call.update(cx, |c, cx| {
                c.push_mic_level(level, t);
                cx.notify();
            });
        }
        DomainEvent::GroupCallEnded { call_id, .. } => {
            reg.platform.sound_service().stop_ringtone_loop();
            reg.platform.close_incoming_call_notification();
            reg.engine.calls().clear_frames_prefix("gcall:");
            reg.call.update(cx, |c, cx| {
                if c.group_call
                    .as_ref()
                    .is_some_and(|g| g.call_id == call_id || call_id.is_empty())
                {
                    c.group_call = None;
                    c.roster_group_id.clear();
                    c.roster_group_members.clear();
                    c.roster_loading = false;
                }
                cx.notify();
            });
            emit_call_windows(reg, cx);
        }
        DomainEvent::AudioTestLevel { session_id, rms } => {
            handle_audio_test_level(reg, session_id, rms, cx);
        }
        DomainEvent::AudioTestState { session_id, phase } => {
            handle_audio_test_state(reg, session_id, phase, cx);
        }
        DomainEvent::CameraPreviewFrame { seq, width, height } => {
            handle_camera_preview_frame(reg, seq, width, height, cx);
        }
        DomainEvent::VideoEffectsFallback { reason } => {
            handle_video_effects_fallback(reg, &reason, cx);
        }
        DomainEvent::CallCameraError { call_id, reason } => {
            handle_call_camera_error(reg, call_id.as_deref(), &reason, cx);
        }
        DomainEvent::SecurityWarning { kind, detail } => {
            let lang = reg.lang(cx);
            let clean_detail = detail.trim();
            let msg = match kind {
                SecurityWarningKind::LegacyUnencryptedSession => {
                    let low = clean_detail.to_ascii_lowercase();
                    if low.contains("rejected")
                        || low.contains("failed")
                        || low.contains("unavailable")
                    {
                        t(
                            lang,
                            "Cảnh báo bảo mật: Không thể nâng cấp hoặc xác thực phiên cũ chưa mã hoá",
                            "Security warning: Failed to migrate or verify legacy unencrypted session",
                        )
                        .to_string()
                    } else {
                        t(
                            lang,
                            "Đã nâng cấp phiên đăng nhập cũ sang lưu trữ mã hoá an toàn",
                            "Legacy unencrypted session was upgraded to sealed encrypted storage",
                        )
                        .to_string()
                    }
                }
                SecurityWarningKind::LogoutWipeIncomplete => t(
                    lang,
                    "Cảnh báo: Không thể xoá sạch toàn bộ dữ liệu đăng xuất trên đĩa",
                    "Warning: Logout local data wipe did not complete cleanly",
                )
                .to_string(),
            };
            let banner_msg = if clean_detail.is_empty() {
                msg.clone()
            } else {
                format!("{msg} ({clean_detail})")
            };
            let is_error = match kind {
                SecurityWarningKind::LegacyUnencryptedSession => {
                    let low = clean_detail.to_ascii_lowercase();
                    low.contains("rejected")
                        || low.contains("failed")
                        || low.contains("unavailable")
                }
                SecurityWarningKind::LogoutWipeIncomplete => true,
            };
            reg.overlay.update(cx, |o, cx| {
                o.set_security_warning(kind, banner_msg, cx);
            });
            reg.show_toast(msg, is_error, cx);
        }
        DomainEvent::System(sys_ev) => handle_system_event(reg, sys_ev, cx),
    }
}

fn handle_qr_status(reg: &AppRegistry, qr: domain::QrState, cx: &mut App) {
    let lang = reg.lang(cx);
    let expired = qr.phase == QrPhase::Expired;
    reg.session.update(cx, |s, cx| {
        if let Some(img) = qr.qr_image {
            s.qr_image = Some(img);
        }
        if let Some(name) = qr.name {
            s.qr_name = name;
        }
        if let Some(avatar) = qr.avatar {
            s.qr_avatar = avatar;
        }
        match qr.phase {
            QrPhase::Scanned => {
                s.qr_msg = if s.qr_name.is_empty() {
                    t(
                        lang,
                        "Đã quét mã — xác nhận trên điện thoại",
                        "QR scanned — confirm on your phone",
                    )
                    .to_string()
                } else if lang.is_en() {
                    format!("Scanned ({}) — confirm on your phone", s.qr_name)
                } else {
                    format!("Đã quét ({}) — xác nhận trên điện thoại", s.qr_name)
                };
            }
            QrPhase::Expired => {
                s.qr_image = None;
                s.qr_busy = false;
                s.qr_msg = t(lang, "Mã QR đã hết hạn", "QR code expired").to_string();
            }
            QrPhase::Error => {
                s.qr_err = true;
                s.qr_busy = false;
                if let Some(m) = qr.message {
                    s.qr_msg = m;
                }
            }
            _ => {
                if let Some(m) = qr.message {
                    s.qr_msg = m;
                }
            }
        }
        cx.notify();
    });
    if expired {
        start_qr(cx);
    }
}

fn handle_video_effects_fallback(reg: &AppRegistry, reason: &str, cx: &mut App) {
    let lang = reg.lang(cx);
    let should_reset_bg = reg.settings.update(cx, |s, cx| {
        s.vbg_model_error = reason.trim().to_string();
        let reset =
            !s.vbg_model_downloading && s.shell_settings.virtual_bg_mode != VirtualBgMode::None;
        cx.notify();
        reset
    });
    if should_reset_bg {
        let _ = reg.update_shell_settings(
            &ShellSettingsPatch {
                virtual_bg_mode: Some(VirtualBgMode::None),
                ..Default::default()
            },
            cx,
        );
    }
    reg.show_toast(
        t(
            lang,
            "Không thể tải nền ảo — đang quay về nền gốc",
            "Virtual background unavailable — fell back to original background",
        ),
        true,
        cx,
    );
}

pub(crate) fn apply_call_camera_error_to_call_store(
    c: &mut crate::stores::CallStore,
    call_id: Option<&str>,
) -> (bool, bool) {
    let mut updated_1v1 = false;
    let mut updated_group = false;
    if let Some(ref mut cur) = c.call_state {
        let matches = call_id
            .map(str::trim)
            .is_none_or(|cid| cid.is_empty() || cur.call_id.to_string() == cid);
        if matches {
            cur.cam_on = false;
            cur.has_local_video = false;
            updated_1v1 = true;
        }
    }
    if let Some(ref mut g) = c.group_call {
        let matches = call_id
            .map(str::trim)
            .is_none_or(|cid| cid.is_empty() || g.call_id == cid);
        if matches {
            g.cam_on = false;
            updated_group = true;
        }
    }
    (updated_1v1, updated_group)
}

fn handle_call_camera_error(reg: &AppRegistry, call_id: Option<&str>, _reason: &str, cx: &mut App) {
    let (updated_1v1, updated_group) = reg.call.update(cx, |c, cx| {
        let res = apply_call_camera_error_to_call_store(c, call_id);
        if res.0 || res.1 {
            cx.notify();
        }
        res
    });
    if updated_1v1 {
        let engine = Arc::clone(&reg.engine);
        let cid_opt = call_id.map(str::to_string);
        spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || {
                engine
                    .calls()
                    .set_camera_for_call(cid_opt.as_deref(), false);
            })
            .await;
        });
    }
    if updated_group {
        let engine = Arc::clone(&reg.engine);
        let cid_opt = call_id.map(str::to_string);
        spawn_bg(async move {
            let _ = engine
                .calls()
                .group_set_camera_for_call(cid_opt.as_deref(), false)
                .await;
        });
    }
    emit_call_windows(reg, cx);
    let lang = reg.lang(cx);
    reg.show_toast(
        t(
            lang,
            "Camera đang bận hoặc không khả dụng — đã tắt camera",
            "Camera is busy or unavailable — camera turned off",
        ),
        true,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::CallStore;
    use crate::stores::types::{CallUi, GroupUi};

    #[test]
    fn call_camera_error_resets_matching_call_cam_on_and_ignores_mismatched_call_id() {
        let mut store = CallStore::new();
        store.call_state = Some(CallUi {
            call_id: 42,
            cam_on: true,
            has_local_video: true,
            ..CallUi::default()
        });
        store.group_call = Some(GroupUi {
            call_id: "g-7".into(),
            cam_on: true,
            ..GroupUi::default()
        });

        // Mismatched call_id leaves cam_on untouched.
        assert_eq!(
            apply_call_camera_error_to_call_store(&mut store, Some("999")),
            (false, false)
        );
        assert!(store.call_state.as_ref().unwrap().cam_on);
        assert!(store.group_call.as_ref().unwrap().cam_on);

        // Matching 1:1 call_id turns off 1:1 cam_on and clears has_local_video.
        assert_eq!(
            apply_call_camera_error_to_call_store(&mut store, Some("42")),
            (true, false)
        );
        assert!(!store.call_state.as_ref().unwrap().cam_on);
        assert!(!store.call_state.as_ref().unwrap().has_local_video);
        assert!(store.group_call.as_ref().unwrap().cam_on);

        // Matching group call_id turns off group cam_on.
        assert_eq!(
            apply_call_camera_error_to_call_store(&mut store, Some("g-7")),
            (false, true)
        );
        assert!(!store.group_call.as_ref().unwrap().cam_on);
    }
}
