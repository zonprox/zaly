//! Conversation list hydration, selection, message paging, and unread actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_domain::ports::platform::NotificationPort as _;

use crate::AppRegistry;
use crate::actions::chat_draft::{
    capture_composer_draft_snapshot, flush_thread_draft_snapshot, load_thread_draft,
};
use crate::actions::chat_helpers::{
    dedupe_messages, sync_thread_preview, trim_messages_vec_to_window,
};
use crate::runtime::{SessionSnapshotGuard, spawn_bg};
use crate::stores::chat::MSG_WINDOW_KEEP;
use crate::stores::types::{AppEvent, ChatScrollRequest, MainTab};

pub use super::chat_cloud::open_cloud_now;
pub use super::chat_search::{
    chat_search_step, close_chat_search, jump_to, jump_to_msg, load_chat_search_senders,
    load_info_now, load_notifications_now, run_chat_search, schedule_pin_search_verify,
    set_chat_search_filter, toggle_info, typing_ping,
};
pub use super::media_hydrate::{
    execute_oa_action, is_oa_action_consumed, is_oa_action_in_flight, oa_action_key,
};

pub fn hydrate_threads_local_instant(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        hydrate_threads_local_instant_async(&reg, &guard, cx).await;
    })
    .detach();
}

pub async fn hydrate_threads_local_instant_async(
    reg: &AppRegistry,
    guard: &SessionSnapshotGuard,
    cx: &mut AsyncApp,
) {
    let engine = Arc::clone(&reg.engine);
    let Ok(threads) = spawn_bg(async move {
        tokio::task::spawn_blocking(move || engine.messaging().threads_local_instant())
            .await
            .unwrap_or_default()
    })
    .await
    else {
        return;
    };
    if threads.is_empty() {
        return;
    }
    cx.update(|cx| {
        if !guard.is_valid(reg.session.read(cx)) {
            return;
        }
        if !reg.conversation.read(cx).threads.is_empty() {
            return;
        }
        reg.conversation.update(cx, |c, cx| {
            c.threads = threads;
            cx.notify();
        });
        reg.sync_unread_badge(cx);
    });
}

/// Reload conversation list strictly from local SQLite without hitting remote APIs.
/// Used for progressive Sync-v2 UI updates without risking HTTP 429 rate limits.
pub fn refresh_threads_local_instant(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let Ok(mut threads) = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.messaging().threads_local_instant())
                .await
                .unwrap_or_default()
        })
        .await
        else {
            return;
        };
        if threads.is_empty() {
            return;
        }
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let active = reg.conversation.read(cx).active.clone();
            let cur_msgs = reg.chat.read(cx).messages.clone();
            if let Some(ref tid) = active {
                sync_thread_preview(&mut threads, tid, &cur_msgs);
            }
            reg.conversation.update(cx, |c, cx| {
                c.threads = threads;
                cx.notify();
            });
            reg.sync_unread_badge(cx);
        });
    })
    .detach();
}

pub fn load_threads(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let already_loading = reg.conversation.update(cx, |c, cx| {
        if c.loading_threads {
            c.threads_refresh_pending = true;
            return true;
        }
        c.loading_threads = true;
        c.threads_refresh_pending = false;
        cx.notify();
        false
    });
    if already_loading {
        return;
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.messaging().threads().await })
            .await
            .map_err(|e| e.to_string());
        match res {
            Ok(Ok(mut threads)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let active = reg.conversation.read(cx).active.clone();
                    let cur_msgs = reg.chat.read(cx).messages.clone();
                    if let Some(ref tid) = active {
                        sync_thread_preview(&mut threads, tid, &cur_msgs);
                    }
                    let rerun = reg.conversation.update(cx, |c, cx| {
                        c.threads = threads;
                        c.loading_threads = false;
                        let pending = c.threads_refresh_pending;
                        c.threads_refresh_pending = false;
                        cx.notify();
                        pending
                    });
                    reg.sync_unread_badge(cx);
                    if rerun {
                        load_threads(cx);
                    }
                });
            }
            Ok(Err(err)) | Err(err) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        let rerun = reg.conversation.update(cx, |c, cx| {
                            c.loading_threads = false;
                            let pending = c.threads_refresh_pending;
                            c.threads_refresh_pending = false;
                            cx.notify();
                            pending
                        });
                        let rate_limited = crate::actions::is_rate_limit_error(&err);
                        reg.show_toast(err, true, cx);
                        if rerun && !rate_limited {
                            load_threads(cx);
                        }
                    }
                });
            }
        }
    })
    .detach();
}

pub fn refresh_threads_now(cx: &mut App) {
    load_threads(cx);
}

pub async fn refresh_threads_async(
    reg: &AppRegistry,
    guard: &SessionSnapshotGuard,
    cx: &mut AsyncApp,
) {
    let skip = cx.update(|cx| {
        if !guard.is_valid(reg.session.read(cx)) {
            return true;
        }
        reg.conversation.update(cx, |c, _| {
            if c.loading_threads {
                c.threads_refresh_pending = true;
                true
            } else {
                c.loading_threads = true;
                c.threads_refresh_pending = false;
                false
            }
        })
    });
    if skip {
        return;
    }
    let engine = Arc::clone(&reg.engine);
    let res = spawn_bg(async move { engine.messaging().threads().await }).await;
    cx.update(|cx| {
        if !guard.is_valid(reg.session.read(cx)) {
            return;
        }
        let rerun = match res {
            Ok(Ok(mut threads)) => {
                let active = reg.conversation.read(cx).active.clone();
                let cur_msgs = reg.chat.read(cx).messages.clone();
                if let Some(ref tid) = active {
                    sync_thread_preview(&mut threads, tid, &cur_msgs);
                }
                let r = reg.conversation.update(cx, |c, cx| {
                    c.threads = threads;
                    c.loading_threads = false;
                    let pending = c.threads_refresh_pending;
                    c.threads_refresh_pending = false;
                    cx.notify();
                    pending
                });
                reg.sync_unread_badge(cx);
                r
            }
            _ => reg.conversation.update(cx, |c, cx| {
                c.loading_threads = false;
                let pending = c.threads_refresh_pending;
                c.threads_refresh_pending = false;
                cx.notify();
                pending
            }),
        };
        if rerun {
            load_threads(cx);
        }
    });
}

pub fn select_thread(tid: String, cx: &mut App) {
    select_thread_inner(tid, 0, cx);
}

pub fn select_thread_with_highlight(tid: String, flash_ts: i64, cx: &mut App) {
    select_thread_inner(tid, flash_ts, cx);
}

fn select_thread_inner(tid: String, flash_ts: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || tid.is_empty() {
        return;
    }

    let (prev_tid, is_locked_hidden, is_group) = {
        let conv = reg.conversation.read(cx);
        let locked = !conv.unlocked_hidden.contains(&tid)
            && conv
                .threads
                .iter()
                .any(|th| th.id == tid && th.pin_protected);
        let group = conv.threads.iter().any(|th| th.id == tid && th.group);
        (conv.active.clone(), locked, group)
    };
    if is_locked_hidden {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Cuộc trò chuyện đang bị ẩn — hãy nhập mã PIN trong ô tìm kiếm để mở khoá",
                "This conversation is hidden — enter its PIN in search to unlock",
            ),
            false,
            cx,
        );
        return;
    }
    let changed_thread = prev_tid.as_deref() != Some(tid.as_str());
    let cached_group = reg.info.read(cx).group_info_cache.get(&tid).cloned();

    reg.conversation.update(cx, |c, cx| {
        if changed_thread
            && let Some(prev) = prev_tid.as_deref()
            && c.unlocked_hidden.remove(prev)
        {
            c.pin_matched_tids.remove(prev);
        }
        c.active = Some(tid.clone());
        cx.notify();
    });

    if changed_thread {
        if let Some(prev) = prev_tid.as_deref()
            && let Some(prev_snap) = capture_composer_draft_snapshot(prev, cx)
        {
            flush_thread_draft_snapshot(prev_snap, cx);
        }
        let persist_fmt_open = reg.settings.read(cx).shell_settings.composer_fmt_open;
        let default_style = reg
            .settings
            .read(cx)
            .shell_settings
            .composer_default_style
            .clone();
        let tid_for_draft = tid.clone();
        let cleared_temps = reg.composer.update(cx, |c, cx| {
            c.draft.clear();
            c.reply_to = None;
            c.pending_attachments.clear();
            let temps = c.drain_tracked_paste_temps();
            c.composer_fmt.clear_content();
            c.composer_fmt
                .apply_default_style_tokens(default_style.as_deref());
            c.composer_fmt_open = persist_fmt_open;
            c.draft_thread_id = Some(tid_for_draft);
            c.draft_save_seq = c.draft_save_seq.wrapping_add(1);
            cx.emit(AppEvent::ComposerSetDraft(String::new()));
            cx.notify();
            temps
        });
        crate::runtime::cleanup_paste_temp_files_bg(cleared_temps);
        load_thread_draft(tid.clone(), cx);
        reg.info.update(cx, |i, cx| {
            i.pinned.clear();
            i.pinned_index = 0;
            i.reminders.clear();
            i.media = domain::MediaArchive::default();
            i.alias.clear();
            if is_group {
                if let Some(g) = cached_group {
                    i.group_name_draft = g.name.clone();
                    i.set_group_info(g);
                } else {
                    i.group_name_draft.clear();
                    i.set_group_info(domain::GroupInfo::default());
                }
            } else {
                i.group_name_draft.clear();
                i.set_group_info(domain::GroupInfo::default());
            }
            cx.notify();
        });
        let my_uid = reg.session.read(cx).effective_uid().to_string();
        if crate::actions::chat_send::is_thread_send_locked(
            reg.conversation.read(cx),
            reg.info.read(cx),
            &my_uid,
            &tid,
        ) {
            reg.picker.update(cx, |p, cx| {
                if p.sticker_open {
                    p.sticker_open = false;
                    cx.notify();
                }
            });
        }
        reg.chat.update(cx, |c, cx| {
            c.chat_seq = c.chat_seq.wrapping_add(1);
            c.messages.clear();
            c.loading_chat = true;
            c.has_older = true;
            c.has_newer = false;
            c.load_older_busy = false;
            c.load_older_tid = None;
            c.load_newer_busy = false;
            c.load_newer_tid = None;
            c.at_bottom = true;
            c.unread_below = 0;
            c.select_mode = false;
            c.selected_msgs.clear();
            c.reset_chat_search();
            c.flash_ts = flash_ts;
            c.hidden_msgs_cache.clear();
            c.reveal_hidden_msgs = false;
            cx.notify();
        });
    } else if flash_ts > 0 {
        reg.chat.update(cx, |c, cx| {
            c.flash_ts = flash_ts;
            cx.notify();
        });
    }

    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.compact_sidebar_open = false;
        cx.notify();
    });

    clear_unread(&tid, cx);
    load_chat(tid, cx);
    load_info_now(cx);
}

pub fn load_chat(tid: String, cx: &mut App) {
    load_chat_inner(tid, true, cx);
}

pub fn reload_chat_keep_scroll(tid: String, cx: &mut App) {
    load_chat_inner(tid, false, cx);
}

fn load_chat_inner(tid: String, scroll_bottom: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || tid.is_empty() {
        return;
    }
    let is_locked_hidden = {
        let conv = reg.conversation.read(cx);
        conv.threads.iter().any(|th| {
            th.id == tid && th.hidden && th.pin_protected && !conv.unlocked_hidden.contains(&tid)
        })
    };
    if is_locked_hidden {
        return;
    }
    let guard = reg.session_guard(cx);
    let seq = reg.chat.update(cx, |c, cx| {
        c.chat_seq = c.chat_seq.wrapping_add(1);
        c.loading_chat = true;
        cx.notify();
        c.chat_seq
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move { engine.messaging().history(&tid_bg).await })
            .await
            .map_err(|e| e.to_string());
        match res {
            Ok(Ok(msgs)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    apply_loaded_messages(&reg, &tid, seq, msgs, scroll_bottom, cx);
                });
            }
            Ok(Err(err)) | Err(err) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.chat.update(cx, |c, cx| {
                            if c.chat_seq == seq {
                                c.loading_chat = false;
                                cx.notify();
                            }
                        });
                        reg.show_toast(err, true, cx);
                    }
                });
            }
        }
    })
    .detach();
}

pub fn apply_loaded_messages(
    reg: &AppRegistry,
    tid: &str,
    seq: u64,
    mut msgs: Vec<domain::Message>,
    scroll_bottom: bool,
    cx: &mut App,
) {
    if reg.conversation.read(cx).active.as_deref() != Some(tid) {
        return;
    }
    dedupe_messages(&mut msgs);
    let has_older = msgs.len() >= 25;
    let updated = reg.chat.update(cx, |c, cx| {
        if c.chat_seq != seq {
            return false;
        }
        c.messages = msgs;
        c.prune_selected_msgs();
        c.loading_chat = false;
        c.has_older = has_older;
        c.has_newer = false;
        if scroll_bottom {
            c.at_bottom = true;
            c.unread_below = 0;
            c.scroll_seq = c.scroll_seq.wrapping_add(1);
            c.scroll_request = Some(ChatScrollRequest::Bottom);
            cx.emit(AppEvent::ScrollChatBottom);
        }
        cx.notify();
        true
    });
    if !updated {
        return;
    }

    let snapshot_msgs = reg.chat.read(cx).messages.clone();
    reg.conversation.update(cx, |c, cx| {
        if sync_thread_preview(&mut c.threads, tid, &snapshot_msgs) {
            cx.notify();
        }
    });

    // Refresh delivered/seen receipt status when the newest visible message is our own unseen send.
    let should_refresh_receipt = snapshot_msgs
        .last()
        .is_some_and(|m| m.mine && !m.seen && !m.failed && !m.pending && !m.id.is_empty());
    if should_refresh_receipt {
        refresh_active_thread_receipts(reg, tid.to_string(), seq, cx);
    }
}

fn refresh_active_thread_receipts(reg: &AppRegistry, tid: String, seq: u64, cx: &mut App) {
    let guard = reg.session_guard(cx);
    let member_ids: Vec<String> = {
        let info = reg.info.read(cx);
        if info.group_info.id == tid {
            info.group_info
                .members
                .iter()
                .map(|m| m.uid.clone())
                .collect()
        } else if let Some(cached) = info.group_info_cache.get(&tid) {
            cached.members.iter().map(|m| m.uid.clone()).collect()
        } else {
            Vec::new()
        }
    };
    let reg = reg.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(crate::actions::sleep_ms_bg(180)).await;
        let still_active = cx.update(|cx| {
            guard.is_valid(reg.session.read(cx))
                && reg.conversation.read(cx).active.as_deref() == Some(tid.as_str())
                && reg.chat.read(cx).chat_seq == seq
        });
        if !still_active {
            return;
        }
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let Ok(Ok(entries)) = spawn_bg(async move {
            engine
                .messaging()
                .get_msg_status(&tid_bg, &member_ids)
                .await
        })
        .await
        else {
            return;
        };
        if entries.is_empty() {
            return;
        }
        let max_seen = entries.iter().map(|e| e.seen_msg_id).max().unwrap_or(0);
        let max_deliv = entries
            .iter()
            .map(|e| e.deliver_msg_id.max(e.seen_msg_id))
            .max()
            .unwrap_or(0);
        if max_seen <= 0 && max_deliv <= 0 {
            return;
        }
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx))
                || reg.conversation.read(cx).active.as_deref() != Some(tid.as_str())
                || reg.chat.read(cx).chat_seq != seq
            {
                return;
            }
            reg.chat.update(cx, |c, cx| {
                let mut changed = false;
                for m in &mut c.messages {
                    if !m.mine || m.failed || m.pending {
                        continue;
                    }
                    let Ok(id_num) = m.id.parse::<i64>() else {
                        continue;
                    };
                    if max_deliv > 0 && id_num <= max_deliv && !m.delivered {
                        m.delivered = true;
                        changed = true;
                    }
                    if max_seen > 0 && id_num <= max_seen && !m.seen {
                        m.seen = true;
                        m.delivered = true;
                        changed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub(crate) fn apply_history_page_outcome(
    c: &mut crate::stores::ChatStore,
    is_older: bool,
    tid: &str,
    seq: u64,
    active_now: Option<&str>,
    res: Result<Result<Vec<domain::Message>, String>, String>,
) -> (bool, Option<usize>, Option<String>) {
    let (busy, slot_tid) = if is_older {
        (&mut c.load_older_busy, &mut c.load_older_tid)
    } else {
        (&mut c.load_newer_busy, &mut c.load_newer_tid)
    };
    if c.chat_seq != seq || active_now != Some(tid) {
        if slot_tid
            .as_ref()
            .is_some_and(|(t, s)| t == tid && *s == seq)
            && active_now == Some(tid)
        {
            *busy = false;
            *slot_tid = None;
            return (true, None, None);
        }
        return (false, None, None);
    }
    if slot_tid
        .as_ref()
        .is_some_and(|(t, s)| t == tid && *s == seq)
    {
        *slot_tid = None;
    }
    *busy = false;
    match res {
        Ok(Ok(page)) => {
            let before_len = c.messages.len();
            let added_count = page.len();
            if !page.is_empty() {
                if is_older {
                    let mut merged = page;
                    merged.append(&mut c.messages);
                    dedupe_messages(&mut merged);
                    c.messages = merged;
                } else {
                    c.messages.extend(page);
                    dedupe_messages(&mut c.messages);
                    if !c.select_mode {
                        trim_messages_vec_to_window(&mut c.messages, MSG_WINDOW_KEEP);
                    }
                }
                c.prune_selected_msgs();
            }
            if is_older {
                c.has_older = added_count >= 15;
                let anchor = (c.messages.len() > before_len)
                    .then(|| added_count.min(c.messages.len().saturating_sub(1)));
                (true, anchor, None)
            } else {
                c.has_newer = added_count >= 15;
                (true, None, None)
            }
        }
        Ok(Err(e)) | Err(e) => (true, None, Some(e)),
    }
}

pub fn load_older(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let guard = reg.session_guard(cx);

    let prep = reg.chat.update(cx, |c, cx| {
        if c.load_older_busy || !c.has_older || c.messages.is_empty() {
            return None;
        }
        let before_ts = c.messages.first().map(|m| m.ts).unwrap_or(0);
        if before_ts <= 0 {
            return None;
        }
        c.load_older_busy = true;
        c.load_older_tid = Some((tid.clone(), c.chat_seq));
        cx.notify();
        Some((before_ts, c.chat_seq))
    });
    let Some((before_ts, seq)) = prep else {
        return;
    };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res =
            spawn_bg(async move { engine.messaging().history_before(&tid_bg, before_ts).await })
                .await
                .map_err(|e| e.to_string());
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let active_now = reg.conversation.read(cx).active.clone();
            let toast_err = reg.chat.update(cx, |c, cx| {
                let (notify, anchor, err) =
                    apply_history_page_outcome(c, true, &tid, seq, active_now.as_deref(), res);
                if let Some(idx) = anchor {
                    c.scroll_seq = c.scroll_seq.wrapping_add(1);
                    c.scroll_request = Some(ChatScrollRequest::ToIndex(idx));
                    cx.emit(AppEvent::ScrollChatToIndex(idx));
                }
                if notify {
                    cx.notify();
                }
                err
            });
            if let Some(err) = toast_err {
                reg.show_toast(err, true, cx);
            }
        });
    })
    .detach();
}

pub fn load_newer(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let guard = reg.session_guard(cx);

    let prep = reg.chat.update(cx, |c, cx| {
        if c.load_newer_busy || !c.has_newer || c.messages.is_empty() {
            return None;
        }
        let after_ts = c.messages.last().map(|m| m.ts).unwrap_or(0);
        if after_ts <= 0 {
            return None;
        }
        c.load_newer_busy = true;
        c.load_newer_tid = Some((tid.clone(), c.chat_seq));
        cx.notify();
        Some((after_ts, c.chat_seq))
    });
    let Some((after_ts, seq)) = prep else {
        return;
    };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res =
            spawn_bg(async move { engine.messaging().history_newer(&tid_bg, after_ts).await })
                .await
                .map_err(|e| e.to_string());
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let active_now = reg.conversation.read(cx).active.clone();
            let toast_err = reg.chat.update(cx, |c, cx| {
                let (notify, _, err) =
                    apply_history_page_outcome(c, false, &tid, seq, active_now.as_deref(), res);
                if notify {
                    cx.notify();
                }
                err
            });
            if let Some(err) = toast_err {
                reg.show_toast(err, true, cx);
            }
        });
    })
    .detach();
}

pub fn clear_unread(tid: &str, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || tid.is_empty() {
        return;
    }
    let is_locked_hidden = {
        let conv = reg.conversation.read(cx);
        conv.threads.iter().any(|th| {
            th.id == tid && th.hidden && th.pin_protected && !conv.unlocked_hidden.contains(tid)
        })
    };
    if is_locked_hidden {
        return;
    }
    let changed = reg.conversation.update(cx, |c, cx| {
        let ch = c.clear_unread(tid);
        if ch {
            cx.notify();
        }
        ch
    });
    if changed {
        reg.sync_unread_badge(cx);
    }
    reg.platform.dismiss_read_threads(&[tid.to_string()]);

    let settings = reg.settings.read(cx).shell_settings.clone();
    let hide_delivered = settings.hide_delivered;
    let hide_seen = settings.hide_seen;
    let guard = reg.session_guard(cx);
    let tid_owned = tid.to_string();
    cx.spawn(async move |cx: &mut AsyncApp| {
        clear_unread_async(&reg, &guard, tid_owned, hide_delivered, hide_seen, cx).await;
    })
    .detach();
}

pub async fn clear_unread_async(
    reg: &AppRegistry,
    _guard: &SessionSnapshotGuard,
    tid: String,
    hide_delivered: bool,
    hide_seen: bool,
    _cx: &mut AsyncApp,
) {
    let engine = Arc::clone(&reg.engine);
    let _ = spawn_bg(async move {
        engine
            .messaging()
            .mark_seen(&tid, hide_delivered, hide_seen)
            .await
    })
    .await;
}

pub fn mark_active_read_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    clear_unread(&tid, cx);
}

pub(crate) fn is_self_uid_target(my_uid: &str, target_uid: &str) -> bool {
    let me = my_uid.trim();
    let target = target_uid.trim();
    !me.is_empty() && me == target
}

pub fn open_direct_chat(tid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || tid.trim().is_empty() {
        return;
    }
    let my_uid = reg.session.read(cx).effective_uid().trim().to_string();
    if is_self_uid_target(&my_uid, &tid) {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Không thể mở cuộc trò chuyện với chính mình",
                "Cannot open a chat with yourself",
            ),
            true,
            cx,
        );
        return;
    }
    let is_locked_hidden = {
        let conv = reg.conversation.read(cx);
        conv.threads.iter().any(|th| {
            th.id == tid && th.hidden && th.pin_protected && !conv.unlocked_hidden.contains(&tid)
        })
    };
    if is_locked_hidden {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Cuộc trò chuyện đang bị ẩn — hãy nhập mã PIN trong ô tìm kiếm để mở khoá",
                "This conversation is hidden — enter its PIN in search to unlock",
            ),
            false,
            cx,
        );
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.rail_tab = MainTab::Messages;
        o.close_overlay_modals();
        cx.notify();
    });
    select_thread(tid, cx);
}

#[cfg(test)]
mod tests {
    use super::{apply_history_page_outcome, is_self_uid_target};
    use crate::stores::ChatStore;
    use zalo_domain::model as domain;

    #[test]
    fn self_chat_and_friend_guard_matches_own_uid_but_allows_distinct_cloud_or_peer_ids() {
        assert!(is_self_uid_target("1001", "1001"));
        assert!(is_self_uid_target(" 1001 ", "1001 "));
        assert!(!is_self_uid_target("", ""));
        assert!(!is_self_uid_target("1001", "4511173271240897382"));
        assert!(!is_self_uid_target("1001", "1002"));
    }

    #[test]
    fn late_load_older_and_newer_responses_ignore_stale_thread_and_reentry() {
        let mut store = ChatStore::new();
        store.chat_seq = 2;
        store.load_older_busy = true;
        store.load_older_tid = Some(("thread-B".into(), 2));
        store.load_newer_busy = true;
        store.load_newer_tid = Some(("thread-B".into(), 2));
        store.messages.push(domain::Message {
            id: "b1".into(),
            ts: 500,
            ..Default::default()
        });

        // Stale Ok(Err) and Err responses from thread-A (seq 1) must NOT clear thread-B flags or emit toast.
        for is_older in [true, false] {
            for res in [Ok(Err("network failed".into())), Err("join failed".into())] {
                let (notify, anchor, toast) = apply_history_page_outcome(
                    &mut store,
                    is_older,
                    "thread-A",
                    1,
                    Some("thread-B"),
                    res,
                );
                assert!(!notify && anchor.is_none() && toast.is_none());
            }
        }
        assert!(store.load_older_busy && store.load_newer_busy);

        // A -> B -> A re-entry: on thread-A (seq 3), a late seq=1 response for thread-A must not clear seq=3.
        store.chat_seq = 3;
        store.load_older_tid = Some(("thread-A".into(), 3));
        store.load_newer_tid = Some(("thread-A".into(), 3));
        let (n_re, _, t_re) = apply_history_page_outcome(
            &mut store,
            true,
            "thread-A",
            1,
            Some("thread-A"),
            Ok(Err("stale err".into())),
        );
        assert!(!n_re && t_re.is_none());
        assert!(store.load_older_busy);
        assert_eq!(store.load_older_tid, Some(("thread-A".into(), 3)));

        // Matching thread-A (seq 3) error clears busy/tid and returns toast.
        let (notify_ok, _, toast_ok) = apply_history_page_outcome(
            &mut store,
            true,
            "thread-A",
            3,
            Some("thread-A"),
            Ok(Err("actual error".into())),
        );
        assert!(notify_ok);
        assert_eq!(toast_ok.as_deref(), Some("actual error"));
        assert!(!store.load_older_busy && store.load_older_tid.is_none());
    }
}
