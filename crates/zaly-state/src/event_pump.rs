//! Domain & OS event pump consuming `ZaloEngine::take_events()` into scoped [`crate::AppRegistry`] stores.

use std::time::{Duration, Instant};

use gpui::{App, AsyncApp};
use zalo_content::reaction::{apply_reaction_event_with_lang, canonical_reaction_icon};
use zalo_domain::events::{DomainEvent, SecurityWarningKind};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_domain::model::auth::QrPhase;
use zalo_domain::ports::platform::{IncomingNotification, NotificationPort, SoundPort};
use zalo_engine::messaging::{preview_text_of, sort_threads};

use crate::AppRegistry;
use crate::actions::auth::{load_me, reset_session, start_qr};
use crate::actions::chat::{
    clear_unread, hydrate_threads_local_instant, load_notifications_now, load_threads,
    refresh_threads_async, refresh_threads_local_instant, refresh_threads_now,
    reload_chat_keep_scroll,
};
use crate::actions::chat_helpers::{
    dedupe_messages, msg_key, sync_summary, trim_messages_vec_to_window,
};
use crate::actions::chat_search::load_info_coalesced;
use crate::actions::now_ms;
use crate::actions::social::load_contacts_now;
pub use crate::event_pump_calls::update_thread_from_message;
use crate::event_pump_calls::{
    handle_audio_test_level, handle_audio_test_state, handle_call_snapshot,
    handle_call_video_frame, handle_camera_preview_frame, handle_group_call_snapshot,
    handle_system_event,
};
use crate::media_cache::MediaCache;
use crate::runtime::trim_c_heap_throttled;
use crate::stores::chat::MSG_WINDOW_KEEP;
use crate::stores::types::{ActiveCallSnapshot, ActiveModal, AppEvent, ChatScrollRequest};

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
                if tick.is_multiple_of(4) && reg.logged_in(cx) {
                    let guard = reg.session_guard(cx);
                    let reg_bg = reg.clone();
                    cx.spawn(async move |cx: &mut AsyncApp| {
                        refresh_threads_async(&reg_bg, &guard, cx).await;
                    })
                    .detach();
                }
                if tick.is_multiple_of(8) {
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
            if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                reg.chat.update(cx, |c, cx| {
                    let before = c.messages.len();
                    c.messages
                        .retain(|m| !ids.iter().any(|id| id == &m.id || id == &m.cli_id));
                    c.prune_selected_msgs();
                    if c.messages.len() != before {
                        cx.notify();
                    }
                });
            }
        }
        DomainEvent::MessageRecalled {
            thread_id,
            ids,
            is_latest: _,
        } => {
            if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                let recalled_ts = now_ms();
                reg.chat.update(cx, |c, cx| {
                    let mut changed = false;
                    for m in &mut c.messages {
                        if ids.iter().any(|id| id == &m.id || id == &m.cli_id)
                            && (!m.recalled || m.kind != "chat.undo")
                        {
                            if m.recalled_original.is_none()
                                && m.kind != "chat.undo"
                                && m.kind != "recall"
                            {
                                let local_path = m
                                    .attachment
                                    .as_ref()
                                    .and_then(|att| {
                                        for cand in [&att.href, &att.url, &att.thumb] {
                                            if let Some(lp) = c.saved_files.get(cand)
                                                && !lp.is_empty()
                                            {
                                                return Some(lp.clone());
                                            }
                                        }
                                        None
                                    })
                                    .unwrap_or_default();
                                let snap = domain::message::RecalledOriginal {
                                    kind: m.kind.clone(),
                                    text: m.text.clone(),
                                    attachment: m.attachment.take(),
                                    sticker: m.sticker.take(),
                                    quote: m.quote.take(),
                                    rich: m.rich.take(),
                                    rtf: m.rtf.take(),
                                    local_path,
                                };
                                let has_any = !snap.text.trim().is_empty()
                                    || snap.attachment.is_some()
                                    || snap.sticker.is_some()
                                    || snap.quote.is_some()
                                    || snap.rich.is_some()
                                    || snap.rtf.is_some();
                                if has_any {
                                    m.recalled_original = Some(Box::new(snap));
                                }
                            }
                            m.recalled = true;
                            if m.recalled_at <= 0 {
                                m.recalled_at = recalled_ts;
                            }
                            m.kind = "chat.undo".into();
                            m.text = "Tin nhắn đã được thu hồi".into();
                            m.reactions.clear();
                            changed = true;
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                });
            }
            if reg.logged_in(cx) {
                refresh_threads_now(cx);
            }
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

fn handle_message_received(reg: &AppRegistry, ev: &DomainEvent, cx: &mut App) {
    let DomainEvent::MessageReceived {
        thread_id,
        from_me,
        sender,
        sender_uid,
        ..
    } = ev
    else {
        return;
    };
    let thread_id = thread_id.clone();
    let from_me = *from_me;
    let sender = sender.clone();
    let sender_uid = sender_uid.clone();
    if !reg.logged_in(cx) {
        return;
    }
    let Some(msg) = reg.engine.messaging().message_from_event(ev) else {
        return;
    };
    let app_locked = reg.session.read(cx).app_locked;
    let active_tid = reg.conversation.read(cx).active.clone();
    let is_active = active_tid.as_deref() == Some(thread_id.as_str());
    let is_viewing = is_active && !app_locked && reg.is_window_focused();
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let preview = preview_text_of(&msg);

    if is_active && !app_locked {
        let key = msg_key(&msg);
        reg.chat.update(cx, |c, cx| {
            let was_at_bottom = c.at_bottom;
            let before_len = c.messages.len();
            if msg.mine
                && let Some((pos, _)) = c
                    .pending_own_reacts
                    .iter()
                    .enumerate()
                    .find(|(_, (k, _, _))| *k == key)
            {
                c.pending_own_reacts.remove(pos);
            }
            c.messages.push(msg.clone());
            dedupe_messages(&mut c.messages);
            trim_messages_vec_to_window(&mut c.messages, MSG_WINDOW_KEEP);
            c.prune_selected_msgs();
            if was_at_bottom {
                c.unread_below = 0;
                c.scroll_seq = c.scroll_seq.wrapping_add(1);
                c.scroll_request = Some(ChatScrollRequest::Bottom);
                cx.emit(AppEvent::ScrollChatBottom);
            } else if !from_me && c.messages.len() > before_len {
                c.unread_below = c.unread_below.saturating_add(1);
            }
            cx.notify();
        });
        if is_viewing {
            clear_unread(&thread_id, cx);
        }
    }

    let mut need_refresh_threads = false;
    let (thread_name, is_group, muted, hidden, known_thread) =
        reg.conversation.update(cx, |c, cx| {
            let known = c.threads.iter().any(|t| t.id == thread_id);
            if !known {
                need_refresh_threads = true;
            }
            let unread_inc = !is_viewing && !from_me;
            update_thread_from_message(&mut c.threads, &thread_id, &msg, unread_inc, &my_uid);
            sort_threads(&mut c.threads);
            let meta = c
                .threads
                .iter()
                .find(|t| t.id == thread_id)
                .map(|t| (t.name.clone(), t.group, t.muted, t.hidden, true))
                .unwrap_or_else(|| (sender.clone(), false, false, false, false));
            cx.notify();
            meta
        });
    reg.sync_unread_badge(cx);

    if need_refresh_threads {
        refresh_threads_now(cx);
    }

    // Suppress stale historical messages replayed right after startup or already older than boot.
    let boot_ms = reg.platform.boot_ms();
    let is_stale_startup_msg = boot_ms > 0 && msg.ts > 0 && msg.ts < boot_ms.saturating_sub(60_000);
    if !from_me
        && known_thread
        && !muted
        && !hidden
        && !is_stale_startup_msg
        && !reg.platform.startup_grace_active()
    {
        let resolved_sender = if !sender.is_empty() {
            sender
        } else if !my_uid.is_empty() && sender_uid == my_uid {
            String::new()
        } else {
            thread_name.clone()
        };
        let lang = reg.lang(cx);
        reg.platform.notify_incoming(IncomingNotification {
            thread_id: if app_locked { String::new() } else { thread_id },
            thread_name: if app_locked {
                "Zaly".to_string()
            } else {
                thread_name
            },
            sender: if app_locked {
                String::new()
            } else {
                resolved_sender
            },
            text: if app_locked {
                t(lang, "Tin nhắn mới", "New message").to_string()
            } else {
                preview
            },
            is_group: !app_locked && is_group,
            mine: from_me,
            muted,
            is_active_chat: is_viewing,
        });
    }
}

pub(crate) fn consume_pending_own_reaction(
    pending: &mut Vec<(String, String, i64)>,
    msg_id: &str,
    cli_msg_id: &str,
    icon: &str,
    now: i64,
) -> bool {
    let target_icon = canonical_reaction_icon(icon);
    if target_icon.is_empty() {
        return false;
    }
    if let Some(pos) = pending.iter().position(|(pkey, picon, pts)| {
        now.saturating_sub(*pts) <= 15_000
            && ((!msg_id.is_empty() && pkey == msg_id)
                || (!cli_msg_id.is_empty() && pkey == cli_msg_id))
            && canonical_reaction_icon(picon) == target_icon
    }) {
        pending.remove(pos);
        true
    } else {
        false
    }
}

struct ReactionEventInput {
    thread_id: String,
    msg_id: String,
    cli_msg_id: String,
    icon: String,
    uid: String,
    sender_name: String,
    removed: bool,
}

fn handle_reaction_event(reg: &AppRegistry, ev: ReactionEventInput, cx: &mut App) {
    let ReactionEventInput {
        thread_id,
        msg_id,
        cli_msg_id,
        icon,
        uid,
        sender_name,
        removed,
    } = ev;
    let target_id = if !msg_id.is_empty() {
        msg_id.as_str()
    } else {
        cli_msg_id.as_str()
    };
    let canon_icon = canonical_reaction_icon(&icon).into_owned();
    let effective_icon = if canon_icon.is_empty() {
        icon.as_str()
    } else {
        canon_icon.as_str()
    };
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let is_own = !my_uid.is_empty() && uid == my_uid;

    let clean_sender = sender_name.trim().to_string();
    let has_valid_sender = !clean_sender.is_empty()
        && !zalo_engine::social::looks_unresolved_uid_name(&clean_sender, &uid);
    if has_valid_sender && !is_own {
        crate::actions::reaction::seed_reaction_sender_name(reg, &uid, &clean_sender, cx);
    }

    if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
        let lang = reg.lang(cx);
        reg.chat.update(cx, |c, cx| {
            if !removed
                && is_own
                && consume_pending_own_reaction(
                    &mut c.pending_own_reacts,
                    &msg_id,
                    &cli_msg_id,
                    effective_icon,
                    now_ms(),
                )
            {
                return;
            }
            if has_valid_sender {
                for m in &mut c.messages {
                    if m.id == target_id || (!m.cli_id.is_empty() && m.cli_id == target_id) {
                        m.reaction_users.insert(uid.clone(), clean_sender.clone());
                    }
                }
            }
            if apply_reaction_event_with_lang(
                &mut c.messages,
                &thread_id,
                target_id,
                effective_icon,
                &uid,
                removed,
                lang,
            ) {
                cx.notify();
            }
        });
    } else if !removed && !canon_icon.is_empty() {
        reg.conversation.update(cx, |c, cx| {
            if let Some(th) = c.threads.iter_mut().find(|t| t.id == thread_id) {
                th.last_reaction = Some((canon_icon, uid.clone()));
                cx.notify();
            }
        });
    }

    if !removed
        && !is_own
        && !uid.trim().is_empty()
        && uid != "0"
        && !crate::actions::reaction::has_known_reactor_name(reg, &thread_id, &uid, cx)
    {
        let key = format!("ev-react:{thread_id}:{uid}");
        crate::actions::reaction::load_reaction_profiles(key, vec![uid], cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_own_reaction_deduplicates_canonical_aliases_and_unicode() {
        let mut pending = vec![
            ("m1".to_string(), "/-strong".to_string(), 10_000),
            ("c2".to_string(), "🔥".to_string(), 10_000),
            ("m3".to_string(), "/-heart".to_string(), 1_000),
        ];

        assert!(consume_pending_own_reaction(
            &mut pending,
            "m1",
            "c1",
            "👍",
            12_000
        ));
        assert!(!consume_pending_own_reaction(
            &mut pending,
            "m1",
            "c1",
            "/-strong",
            12_000
        ));
        assert!(consume_pending_own_reaction(
            &mut pending,
            "m2",
            "c2",
            "🔥",
            12_000
        ));
        // Expired (> 15_000 ms) must not match.
        assert!(!consume_pending_own_reaction(
            &mut pending,
            "m3",
            "",
            "❤️",
            20_000
        ));
    }
}
