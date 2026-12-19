//! Hidden/trashed/recalled message archive, clipboard copy, reply target, receipt detail, and reminders.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_engine::messaging::preview_text_of;

use crate::AppRegistry;
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::{copy_to_clipboard, spawn_bg};
use crate::stores::types::{ActiveModal, AppEvent, MsgDetailState};

pub fn toggle_msg_hidden_now(idx: usize, hidden: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine
                    .messaging()
                    .set_message_hidden(&tid_bg, &msg.id, &msg.cli_id, msg.ts, hidden)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let label = if hidden {
                    t(lang, "Đã ẩn tin nhắn", "Message hidden")
                } else {
                    t(lang, "Đã khôi phục tin nhắn", "Message restored")
                };
                toast_async_if_guard(&reg, &guard, label, false, cx);
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        refresh_hidden_msgs_now(cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn trash_msg_now(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine
                    .messaging()
                    .set_message_trashed(&tid_bg, &msg.id, &msg.cli_id, msg.ts, true)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã chuyển vào thùng rác", "Moved to Trash"),
                    false,
                    cx,
                );
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        refresh_hidden_msgs_now(cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn load_recalled_page(reset: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let before_ts = reg.chat.update(cx, |c, cx| {
        if c.recalled_loading {
            return None;
        }
        if reset {
            c.recalled_msgs.clear();
            c.recalled_total = 0;
            c.recalled_has_more = false;
        }
        let cursor = c.recalled_msgs.last().map(|m| m.ts);
        c.recalled_loading = true;
        cx.notify();
        Some(cursor)
    });
    let Some(before_ts) = before_ts else {
        return;
    };
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.messaging().recalled_messages_page(before_ts, 40)
            })
            .await
            .map_err(|e| e.to_string())
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.chat.update(cx, |c, cx| {
                c.recalled_loading = false;
                if let Ok(Ok((items, total))) = res {
                    let page_len = items.len();
                    if reset {
                        c.recalled_msgs = items;
                    } else {
                        c.recalled_msgs.extend(items);
                    }
                    c.recalled_total = total;
                    c.recalled_has_more = page_len >= 40 && c.recalled_msgs.len() < total;
                }
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn refresh_hidden_msgs_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.messaging().hidden_or_trashed_messages(200))
                .await
                .unwrap_or_default()
        })
        .await;
        if let Ok(items) = res {
            cx.update(|cx| {
                if guard.is_valid(reg.session.read(cx)) {
                    reg.chat.update(cx, |c, cx| {
                        c.hidden_msgs_cache = items;
                        cx.notify();
                    });
                }
            });
        }
    })
    .detach();
}

/// Permanently delete a single trashed message (preserving hidden and PIN-locked threads).
pub fn purge_trashed_message_now(thread_id: String, msg_id: String, cli_id: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || thread_id.trim().is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = thread_id.clone();
        let mid_bg = msg_id.clone();
        let cid_bg = cli_id.clone();
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine
                    .messaging()
                    .purge_single_trashed_message(&tid_bg, &mid_bg, &cid_bg)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;

        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let lang = reg.lang(cx);
            match res {
                Ok(Ok(true)) => {
                    reg.chat.update(cx, |c, cx| {
                        c.hidden_msgs_cache.retain(|item| {
                            !(item.thread_id == thread_id
                                && item.msg_id == msg_id
                                && item.cli_id == cli_id)
                        });
                        cx.notify();
                    });
                    reg.show_toast(t(lang, "Đã xoá vĩnh viễn", "Deleted forever"), false, cx);
                    refresh_hidden_msgs_now(cx);
                }
                Ok(Ok(false)) => {
                    reg.show_toast(
                        t(
                            lang,
                            "Không thể xoá tin nhắn trong hội thoại ẩn hoặc có mã PIN",
                            "Cannot delete item in a hidden or PIN-locked conversation",
                        ),
                        true,
                        cx,
                    );
                }
                Ok(Err(e)) => reg.show_toast(e, true, cx),
                Err(e) => reg.show_toast(e.to_string(), true, cx),
            }
        });
    })
    .detach();
}

/// Permanently empty all non-PIN-locked locally trashed messages and refresh the archive view.
pub fn empty_trash_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.messaging().purge_trashed_messages())
                .await
                .map_err(|e| e.to_string())?
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let lang = reg.lang(cx);
            match res {
                Ok(Ok(count)) => {
                    let msg = if count > 0 {
                        if lang.is_en() {
                            format!("Emptied {count} trashed items")
                        } else {
                            format!("Đã dọn sạch {count} mục trong thùng rác")
                        }
                    } else {
                        t(lang, "Thùng rác đã trống", "Trash is already empty").to_string()
                    };
                    reg.overlay.update(cx, |o, cx| {
                        o.show_toast(msg, false, cx);
                    });
                    refresh_hidden_msgs_now(cx);
                }
                Ok(Err(e)) => {
                    reg.overlay.update(cx, |o, cx| {
                        o.show_toast(
                            format!(
                                "{}: {e}",
                                t(lang, "Không thể dọn thùng rác", "Could not empty Trash")
                            ),
                            true,
                            cx,
                        );
                    });
                }
                Err(e) => {
                    reg.overlay.update(cx, |o, cx| {
                        o.show_toast(
                            format!(
                                "{}: {e}",
                                t(lang, "Không thể dọn thùng rác", "Could not empty Trash")
                            ),
                            true,
                            cx,
                        );
                    });
                }
            }
        });
    })
    .detach();
}

pub fn restore_hidden_msg_now(item: domain::HiddenMsgItem, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                if item.trashed {
                    engine.messaging().set_message_trashed(
                        &item.thread_id,
                        &item.msg_id,
                        &item.cli_id,
                        item.ts,
                        false,
                    )?;
                }
                if item.hidden {
                    engine.messaging().set_message_hidden(
                        &item.thread_id,
                        &item.msg_id,
                        &item.cli_id,
                        item.ts,
                        false,
                    )?;
                }
                Ok::<(), String>(())
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã khôi phục tin nhắn", "Message restored"),
                    false,
                    cx,
                );
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        refresh_hidden_msgs_now(cx);
                        load_recalled_page(true, cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn copy_text(text: &str, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let lang = reg.lang(cx);
    if copy_to_clipboard(text) {
        reg.show_toast(t(lang, "Đã sao chép", "Copied"), false, cx);
    } else {
        reg.show_toast(
            t(
                lang,
                "Không thể sao chép vào clipboard",
                "Failed to copy to clipboard",
            ),
            true,
            cx,
        );
    }
}

pub fn reply_to_msg(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    reg.composer.update(cx, |c, cx| {
        c.reply_to = Some(msg);
        cx.emit(AppEvent::FocusComposer);
        cx.notify();
    });
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.notify();
    });
}

pub fn open_msg_detail(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if idx >= reg.chat.read(cx).messages.len() {
        return;
    }
    let member_ids: Vec<String> = reg
        .info
        .read(cx)
        .group_info
        .members
        .iter()
        .map(|m| m.uid.clone())
        .collect();
    let guard = reg.session_guard(cx);

    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.open_modal(ActiveModal::MsgDetail(MsgDetailState {
            idx,
            loading: true,
            entries: Vec::new(),
            error: None,
        }));
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_cached = Arc::clone(&reg.engine);
        let tid_cached = tid.clone();
        if let Ok(cached) = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                eng_cached.messaging().get_msg_status_cached(&tid_cached)
            })
            .await
            .unwrap_or_default()
        })
        .await
            && !cached.is_empty()
        {
            cx.update(|cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                reg.overlay.update(cx, |o, cx| {
                    if let Some(ActiveModal::MsgDetail(ref mut d)) = o.active_modal
                        && d.idx == idx
                        && d.entries.is_empty()
                    {
                        d.entries = cached;
                        d.loading = false;
                        cx.notify();
                    }
                });
            });
        }

        let engine = Arc::clone(&reg.engine);
        let res =
            spawn_bg(async move { engine.messaging().get_msg_status(&tid, &member_ids).await })
                .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.overlay.update(cx, |o, cx| {
                if let Some(ActiveModal::MsgDetail(ref mut d)) = o.active_modal
                    && d.idx == idx
                {
                    d.loading = false;
                    match res {
                        Ok(Ok(entries)) => d.entries = entries,
                        Ok(Err(err)) => d.error = Some(err),
                        Err(err) => d.error = Some(err.to_string()),
                    }
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub fn copy_msg(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    let text = if !msg.text.trim().is_empty() {
        msg.text
    } else {
        preview_text_of(&msg)
    };
    if !text.trim().is_empty() {
        copy_text(&text, cx);
    }
}

pub fn remind_msg(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    let title = {
        let s = preview_text_of(&msg);
        if s.trim().is_empty() { msg.text } else { s }
    };
    let trimmed = title.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    reg.info.update(cx, |i, cx| {
        i.reminder_title = trimmed;
        i.show_info = true;
        i.info_tab = 2;
        cx.notify();
    });
    crate::actions::productivity::reminder_now(cx);
}
