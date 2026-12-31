//! Conversation settings, pin/mute/hide/archive, hidden-chat PIN, labels, history deletion, and alias actions.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_domain::ports::platform::NotificationPort as _;

use crate::AppRegistry;
use crate::actions::chat::{load_info_now, refresh_threads_async};
use crate::actions::conv_pin::purge_hidden_thread_caches;
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::types::AppEvent;

pub use crate::actions::conv_pin::{hide_conv_now, unhide_conv_now};

pub fn conv_now(kind: &'static str, on: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    conv_for_thread(tid, kind, on, cx);
}

pub fn conv_for_thread(tid: String, kind: &'static str, on: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if kind == "hide" && on {
        purge_hidden_thread_caches(&reg, &tid, cx);
    }
    let guard = reg.session_guard(cx);
    reg.conversation.update(cx, |c, cx| {
        if kind == "pin" && on {
            for item in c.threads.iter_mut() {
                if let Some(ord) = item.pin_order {
                    item.pin_order = Some(ord.saturating_add(1));
                }
            }
        }
        if let Some(th) = c.threads.iter_mut().find(|x| x.id == tid) {
            match kind {
                "pin" => {
                    th.pinned = on;
                    th.pin_order = if on { Some(0) } else { None };
                }
                "mute" => th.muted = on,
                "hide" => th.hidden = on,
                "archive" => th.archived = on,
                "unread" => th.unread = if on { th.unread.max(1) } else { 0 },
                _ => {}
            }
        }
        zalo_engine::messaging::sort_threads(&mut c.threads);
        cx.notify();
    });
    reg.sync_unread_badge(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.messaging().conv(&tid, kind, on).await }).await;
        if !cx.update(|cx| guard.is_valid(reg.session.read(cx))) {
            return;
        }
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let msg = match (kind, on) {
                    ("pin", true) => t(lang, "Đã ghim hội thoại", "Conversation pinned"),
                    ("pin", false) => t(lang, "Đã bỏ ghim hội thoại", "Conversation unpinned"),
                    ("mute", true) => t(lang, "Đã tắt thông báo", "Notifications muted"),
                    ("mute", false) => t(lang, "Đã bật thông báo", "Notifications enabled"),
                    ("hide", true) => t(lang, "Đã ẩn hội thoại", "Conversation hidden"),
                    ("hide", false) => t(lang, "Đã khôi phục hội thoại", "Conversation unhidden"),
                    ("archive", true) => t(lang, "Đã chuyển sang mục Khác", "Moved to Other"),
                    ("archive", false) => t(lang, "Đã chuyển về mục Ưu tiên", "Moved to Focused"),
                    ("unread", true) => t(lang, "Đã đánh dấu chưa đọc", "Marked as unread"),
                    ("unread", false) => t(lang, "Đã đánh dấu đã đọc", "Marked as read"),
                    _ => t(lang, "Đã cập nhật", "Updated"),
                };
                toast_async_if_guard(&reg, &guard, msg, false, cx);
                refresh_threads_async(&reg, &guard, cx).await;
                cx.update(load_info_now);
            }
            Ok(Err(e)) => {
                toast_async_if_guard(&reg, &guard, e, true, cx);
                refresh_threads_async(&reg, &guard, cx).await;
            }
            Err(e) => {
                toast_async_if_guard(&reg, &guard, e.to_string(), true, cx);
                refresh_threads_async(&reg, &guard, cx).await;
            }
        }
    })
    .detach();
}

pub fn mute_thread_duration(
    tid: String,
    mute: bool,
    duration_sec: i64,
    label: &'static str,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    reg.conversation.update(cx, |c, cx| {
        if let Some(th) = c.threads.iter_mut().find(|x| x.id == tid) {
            th.muted = mute;
        }
        cx.notify();
    });
    reg.sync_unread_badge(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            engine
                .messaging()
                .set_mute_duration(&tid, mute, duration_sec)
                .await
        })
        .await;
        if !cx.update(|cx| guard.is_valid(reg.session.read(cx))) {
            return;
        }
        match res {
            Ok(Ok(())) => {
                toast_async_if_guard(&reg, &guard, label, false, cx);
                refresh_threads_async(&reg, &guard, cx).await;
            }
            Ok(Err(e)) => {
                toast_async_if_guard(&reg, &guard, e, true, cx);
                refresh_threads_async(&reg, &guard, cx).await;
            }
            Err(e) => {
                toast_async_if_guard(&reg, &guard, e.to_string(), true, cx);
                refresh_threads_async(&reg, &guard, cx).await;
            }
        }
    })
    .detach();
}

pub fn toggle_thread_label_now(tid: String, is_group: bool, label_id: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            engine
                .productivity()
                .toggle_thread_label(&tid_bg, is_group, label_id)
                .await
        })
        .await;
        match res {
            Ok(Ok(state)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.conversation.update(cx, |c, cx| {
                        c.conv_labels = state.labels;
                        if let Some(th) = c.threads.iter_mut().find(|x| x.id == tid) {
                            if let Some(pos) = th.label_ids.iter().position(|&x| x == label_id) {
                                th.label_ids.remove(pos);
                            } else {
                                th.label_ids.push(label_id);
                            }
                        }
                        cx.notify();
                    });
                    reg.show_toast(
                        t(
                            lang,
                            "Đã cập nhật phân loại hội thoại",
                            "Updated conversation label",
                        ),
                        false,
                        cx,
                    );
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn delete_thread_now(tid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res =
            spawn_bg(async move { engine.messaging().delete_conversation(&tid_bg).await }).await;
        match res {
            Ok(Ok(())) => {
                let eng_draft = Arc::clone(&reg.engine);
                let tid_draft = tid.clone();
                let draft_gen = guard.session_gen;
                spawn_bg(async move {
                    let _ = tokio::task::spawn_blocking(move || {
                        if eng_draft.current_session_gen() == draft_gen {
                            let _ = eng_draft.messaging().delete_thread_draft(&tid_draft);
                        }
                    })
                    .await;
                });
                let valid = cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    let was_active = reg.conversation.update(cx, |c, cx| {
                        if c.active.as_deref() == Some(tid.as_str()) {
                            c.active = None;
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    });
                    if was_active {
                        reg.chat.update(cx, |c, cx| {
                            c.chat_seq = c.chat_seq.wrapping_add(1);
                            c.messages.clear();
                            c.loading_chat = false;
                            c.has_older = false;
                            c.has_newer = false;
                            c.load_older_busy = false;
                            c.load_newer_busy = false;
                            c.select_mode = false;
                            c.selected_msgs.clear();
                            c.chat_search_open = false;
                            c.chat_search_q.clear();
                            c.chat_search_hits.clear();
                            c.chat_search_idx = 0;
                            cx.notify();
                        });
                        let default_style = reg
                            .settings
                            .read(cx)
                            .shell_settings
                            .composer_default_style
                            .clone();
                        let cleared_temps = reg.composer.update(cx, |c, cx| {
                            c.draft.clear();
                            c.reply_to = None;
                            c.pending_attachments.clear();
                            let temps = c.drain_tracked_paste_temps();
                            c.composer_fmt.clear_content();
                            c.composer_fmt
                                .apply_default_style_tokens(default_style.as_deref());
                            c.draft_thread_id = None;
                            c.draft_save_seq = c.draft_save_seq.wrapping_add(1);
                            cx.emit(AppEvent::ComposerSetDraft(String::new()));
                            cx.notify();
                            temps
                        });
                        crate::runtime::cleanup_paste_temp_files_bg(cleared_temps);
                        reg.info.update(cx, |i, cx| {
                            i.pinned.clear();
                            i.pinned_index = 0;
                            i.reminders.clear();
                            i.media = domain::MediaArchive::default();
                            i.alias.clear();
                            i.group_name_draft.clear();
                            i.set_group_info(domain::GroupInfo::default());
                            cx.notify();
                        });
                    }
                    reg.show_toast(
                        t(
                            lang,
                            "Đã xoá lịch sử hội thoại",
                            "Deleted conversation history",
                        ),
                        false,
                        cx,
                    );
                    true
                });
                if valid {
                    refresh_threads_async(&reg, &guard, cx).await;
                }
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn alias_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let alias = reg.info.read(cx).alias.trim().to_string();
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let alias_bg = alias.clone();
        let res =
            spawn_bg(async move { engine.messaging().set_alias(&tid_bg, &alias_bg).await }).await;
        if !cx.update(|cx| guard.is_valid(reg.session.read(cx))) {
            return;
        }
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.info.update(cx, |info, cx| {
                        info.person_cache.remove(&tid);
                        if !alias.is_empty() {
                            for m in &mut info.group_info.members {
                                if m.uid == tid {
                                    m.name = alias.clone();
                                }
                            }
                            for g in info.group_info_cache.values_mut() {
                                for m in &mut g.members {
                                    if m.uid == tid {
                                        m.name = alias.clone();
                                    }
                                }
                            }
                        } else {
                            // Invalidate cached group member display names when alias is removed.
                            info.group_info_cache.clear();
                        }
                        cx.notify();
                    });
                    if !alias.is_empty() {
                        reg.conversation.update(cx, |c, cx| {
                            if let Some(th) = c
                                .threads
                                .iter_mut()
                                .find(|t| !t.group && !t.cloud && t.id == tid)
                            {
                                th.name = alias.clone();
                                cx.notify();
                            }
                        });
                        reg.social.update(cx, |s, cx| {
                            s.aliases.insert(tid.clone(), alias.clone());
                            if let Some(f) = s.friends.iter_mut().find(|f| f.uid == tid) {
                                f.name = alias.clone();
                            }
                            cx.notify();
                        });
                        reg.chat.update(cx, |c, cx| {
                            let mut changed = false;
                            for m in &mut c.messages {
                                if !m.mine && m.sender_uid == tid {
                                    m.sender = alias.clone();
                                    changed = true;
                                }
                                if let Some(ref mut q) = m.quote
                                    && q.owner_id == tid
                                {
                                    q.owner = alias.clone();
                                    changed = true;
                                }
                            }
                            if changed {
                                cx.notify();
                            }
                        });
                    } else {
                        reg.social.update(cx, |s, cx| {
                            if s.aliases.remove(&tid).is_some() {
                                cx.notify();
                            }
                        });
                    }
                    crate::actions::social::refresh_friends_silent(cx);
                });
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã lưu biệt danh", "Alias saved"),
                    false,
                    cx,
                );
                refresh_threads_async(&reg, &guard, cx).await;
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContactsBatchAction {
    DeleteChats,
    Unfriend,
    LeaveGroups,
}

pub async fn execute_contacts_batch_step(
    reg: &AppRegistry,
    action: ContactsBatchAction,
    id: String,
    also_delete: bool,
    silent: bool,
) -> Result<(), String> {
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        match action {
            ContactsBatchAction::DeleteChats => engine.messaging().delete_conversation(&id).await,
            ContactsBatchAction::Unfriend => {
                engine.social().remove_friend(&id).await?;
                if also_delete {
                    engine.messaging().delete_conversation(&id).await?;
                }
                Ok(())
            }
            ContactsBatchAction::LeaveGroups => {
                engine.social().group_leave(&id, silent).await?;
                if also_delete {
                    engine.messaging().delete_conversation(&id).await?;
                }
                Ok(())
            }
        }
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()))
}

pub fn load_thread_interaction_stats(
    on_done: impl FnOnce(Option<HashMap<String, domain::ThreadInteractionStat>>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let map = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.messaging().thread_interaction_stats())
                .await
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        cx.update(|cx| {
            let out = guard.is_valid(reg.session.read(cx)).then_some(map);
            on_done(out, cx);
        });
    })
    .detach();
}

pub fn set_auto_delete_ttl(
    tid: String,
    val: i64,
    vi_label: &'static str,
    en_label: &'static str,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { engine.messaging().set_auto_delete_ttl(&tid, val).await })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let l = reg.lang(cx);
            match res {
                Ok(()) => reg.show_toast(
                    format!(
                        "{}: {}",
                        t(l, "Đã đặt tin nhắn tự xóa", "Disappearing messages set to"),
                        t(l, vi_label, en_label),
                    ),
                    false,
                    cx,
                ),
                Err(e) => reg.show_toast(e, true, cx),
            }
        });
    })
    .detach();
}

pub fn fetch_auto_delete_ttl(
    tid: String,
    on_done: impl FnOnce(i64, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let ttl = spawn_bg(async move { engine.messaging().thread_auto_delete_ttl(&tid).await })
            .await
            .unwrap_or(0);
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) {
                on_done(ttl, cx);
            }
        });
    })
    .detach();
}

pub fn save_conversation_labels(
    next_labels: Vec<domain::ConvLabel>,
    on_done: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            engine
                .productivity()
                .save_conversation_labels(next_labels)
                .await
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));

        cx.update(|cx| {
            on_done(cx);
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            match res {
                Ok(state) => {
                    let lang = reg.lang(cx);
                    let updated = state.labels;
                    reg.conversation.update(cx, |conv, cx| {
                        for th in &mut conv.threads {
                            let tid_key = if th.group {
                                format!("g{}", th.id)
                            } else {
                                th.id.clone()
                            };
                            th.label_ids = updated
                                .iter()
                                .filter(|lb| {
                                    lb.conversations
                                        .iter()
                                        .any(|c| c == &th.id || c == &tid_key)
                                })
                                .map(|lb| lb.id)
                                .collect();
                        }
                        if let Some(active_lid) = conv.label_filter
                            && !updated.iter().any(|l| l.id == active_lid)
                        {
                            conv.label_filter = None;
                        }
                        conv.conv_labels = updated;
                        cx.notify();
                    });
                    reg.show_toast(
                        t(lang, "Đã cập nhật thẻ phân loại", "Labels updated"),
                        false,
                        cx,
                    );
                }
                Err(err) => {
                    reg.show_toast(err, true, cx);
                }
            }
        });
    })
    .detach();
}

/// Mark all visible (non-locked-hidden) conversations as read and sync receipts off the UI thread.
pub fn mark_all_threads_read(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let guard = reg.session_guard(cx);
    let unread_tids = reg.conversation.update(cx, |c, cx| {
        let cleared = c.clear_all_visible_unread();
        if !cleared.is_empty() {
            cx.notify();
        }
        cleared
    });
    reg.sync_unread_badge(cx);

    let lang = reg.lang(cx);
    reg.show_toast(
        t(
            lang,
            "Đã đánh dấu tất cả cuộc trò chuyện đã đọc",
            "Marked all conversations as read",
        ),
        false,
        cx,
    );

    if unread_tids.is_empty() {
        return;
    }
    reg.platform.dismiss_read_threads(&unread_tids);
    let settings = reg.settings.read(cx).shell_settings.clone();
    let hide_delivered = settings.hide_delivered;
    let hide_seen = settings.hide_seen;
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let sess_gen = guard.session_gen;
        let _ = spawn_bg(async move {
            if engine.current_session_gen() == sess_gen {
                let _ = engine
                    .messaging()
                    .mark_all_threads_read(&unread_tids, hide_delivered, hide_seen)
                    .await;
            }
        })
        .await;
        let _ = cx.update(|cx| guard.is_valid(reg.session.read(cx)));
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use crate::stores::ConversationStore;
    use zalo_domain::model as domain;

    #[test]
    fn clear_all_visible_unread_clears_visible_threads_and_preserves_locked_hidden() {
        let mut store = ConversationStore {
            threads: vec![
                domain::Thread {
                    id: "t1".into(),
                    unread: 4,
                    unread_mention: true,
                    last_reaction: Some(("👍".into(), "u2".into())),
                    ..Default::default()
                },
                domain::Thread {
                    id: "t_hidden_locked".into(),
                    hidden: true,
                    pin_protected: true,
                    unread: 2,
                    ..Default::default()
                },
                domain::Thread {
                    id: "t_hidden_unlocked".into(),
                    hidden: true,
                    pin_protected: true,
                    unread: 1,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        store.unlocked_hidden.insert("t_hidden_unlocked".into());

        let cleared = store.clear_all_visible_unread();
        assert_eq!(cleared, vec!["t1", "t_hidden_unlocked"]);
        assert_eq!(store.unread_total(), 0);
        assert_eq!(store.threads[0].unread, 0);
        assert!(!store.threads[0].unread_mention);
        assert!(store.threads[0].last_reaction.is_none());
        assert_eq!(store.threads[1].unread, 2);
        assert_eq!(store.threads[2].unread, 0);
    }
}
