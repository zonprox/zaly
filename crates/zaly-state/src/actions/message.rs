//! Message-level actions: pin, star, multi-select, forward, recall, and delete.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_engine::PinMessageInput;
use zalo_engine::messaging::preview_text_of;

use crate::AppRegistry;
use crate::actions::chat::{load_info_now, refresh_threads_async};
use crate::actions::chat_helpers::{find_msg_pos, resolve_msg_owner_uid_for_protocol};
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::chat::SelectedMsgKey;
use crate::stores::types::{ActiveMenu, ActiveModal};

pub use super::message_archive::{
    copy_msg, copy_text, load_recalled_page, open_msg_detail, refresh_hidden_msgs_now, remind_msg,
    reply_to_msg, restore_hidden_msg_now, toggle_msg_hidden_now, trash_msg_now,
};

pub fn pin_msg(idx: usize, cx: &mut App) {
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
        let res = spawn_bg(async move {
            engine
                .messaging()
                .pin(PinMessageInput {
                    thread_id: &tid,
                    msg_id: &msg.id,
                    cli_msg_id: &msg.cli_id,
                    sender_uid: &msg.sender_uid,
                    sender_name: &msg.sender,
                    text: &msg.text,
                    msg_type: &msg.kind,
                })
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã ghim tin nhắn", "Message pinned"),
                    false,
                    cx,
                );
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        load_info_now(cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn unpin_msg_now(topic_id: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || topic_id.trim().is_empty() {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let topic_bg = topic_id.clone();
        let res = spawn_bg(async move { engine.messaging().unpin(&tid_bg, &topic_bg).await }).await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.info.update(cx, |i, cx| {
                        i.pinned.retain(|p| p.id != topic_id);
                        cx.notify();
                    });
                    reg.show_toast(t(lang, "Đã bỏ ghim", "Unpinned"), false, cx);
                    load_info_now(cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn star_msg(idx: usize, star: bool, cx: &mut App) {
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
    let msg_id = msg.id.clone();
    let cli_id = msg.cli_id.clone();
    let text_preview = if msg.text.trim().is_empty() {
        preview_text_of(&msg)
    } else {
        msg.text.clone()
    };

    reg.chat.update(cx, |c, cx| {
        if let Some(m) = c.messages.get_mut(idx) {
            m.starred = star;
            cx.notify();
        }
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.messaging().star(&tid, msg.ts, &text_preview)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let label = if star {
                    t(lang, "Đã đánh dấu tin nhắn", "Starred message")
                } else {
                    t(lang, "Đã bỏ đánh dấu tin nhắn", "Unstarred message")
                };
                toast_async_if_guard(&reg, &guard, label, false, cx);
            }
            Ok(Err(e)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.chat.update(cx, |c, cx| {
                            if let Some(pos) = find_msg_pos(&c.messages, &msg_id, &cli_id) {
                                c.messages[pos].starred = !star;
                                cx.notify();
                            }
                        });
                        reg.show_toast(e, true, cx);
                    }
                });
            }
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn enter_select_mode(first_idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        c.select_mode = true;
        c.selected_msgs.clear();
        c.select_anchor_idx = Some(first_idx);
        c.drag_select_active = false;
        if let Some(key) = c
            .messages
            .get(first_idx)
            .and_then(SelectedMsgKey::from_message)
        {
            c.selected_msgs.push(key);
        }
        cx.notify();
    });
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.notify();
    });
}

pub fn enter_select_mode_for_message(msg: &domain::Message, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        c.select_mode = true;
        c.selected_msgs.clear();
        c.drag_select_active = false;
        c.select_anchor_idx = c.messages.iter().position(|m| {
            (!msg.id.is_empty() && m.id == msg.id)
                || (!msg.cli_id.is_empty() && m.cli_id == msg.cli_id)
        });
        if let Some(key) = SelectedMsgKey::from_message(msg) {
            c.selected_msgs.push(key);
        }
        cx.notify();
    });
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.notify();
    });
}

pub fn toggle_select_message(msg: &domain::Message, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        let idx = c.messages.iter().position(|m| {
            (!msg.id.is_empty() && m.id == msg.id)
                || (!msg.cli_id.is_empty() && m.cli_id == msg.cli_id)
        });
        c.toggle_selected_message(msg);
        if idx.is_some() {
            c.select_anchor_idx = idx;
        }
        cx.notify();
    });
}

/// Handle multi-select click with `Shift` (range select from anchor) or `Ctrl/Cmd` (toggle/enter).
pub fn handle_select_click(idx: usize, shift: bool, ctrl_or_cmd: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        let Some(msg) = c.messages.get(idx).cloned() else {
            return;
        };
        if shift {
            let anchor = c.select_anchor_idx.unwrap_or(idx);
            c.apply_selected_range(anchor, idx, true);
            c.select_anchor_idx = Some(idx);
        } else if ctrl_or_cmd || c.select_mode {
            c.toggle_selected_message(&msg);
            c.select_anchor_idx = Some(idx);
        }
        cx.notify();
    });
}

/// Begin drag-sweep selection across chat messages starting at `idx`.
pub fn begin_drag_select(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        if !c.select_mode {
            return;
        }
        let Some(msg) = c.messages.get(idx).cloned() else {
            return;
        };
        let added = c.toggle_selected_message(&msg);
        c.select_anchor_idx = Some(idx);
        c.drag_select_active = true;
        c.drag_select_additive = added;
        cx.notify();
    });
}

/// Extend an active drag-sweep selection to `idx` without any 50-message cap.
pub fn extend_drag_select(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        if !c.select_mode || !c.drag_select_active {
            return;
        }
        let anchor = c.select_anchor_idx.unwrap_or(idx);
        c.apply_selected_range(anchor, idx, c.drag_select_additive);
        cx.notify();
    });
}

/// Finish an active drag-sweep selection when the mouse button is released.
pub fn end_drag_select(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        if c.drag_select_active {
            c.drag_select_active = false;
            cx.notify();
        }
    });
}

pub fn exit_select_mode(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        c.select_mode = false;
        c.selected_msgs.clear();
        c.select_anchor_idx = None;
        c.drag_select_active = false;
        cx.notify();
    });
}

/// Format copied messages: single message copies clean body; multiple messages prefix each line
/// with local `[dd/mm/yyyy HH:MM] Sender: content` matching Zalo PC conventions.
pub fn format_copied_messages(
    snapshot: &[domain::Message],
    aliases: &std::collections::HashMap<String, String>,
    lang: zalo_domain::i18n::Lang,
    offset: time::UtcOffset,
) -> String {
    let mut ordered: Vec<&domain::Message> = snapshot.iter().collect();
    ordered.sort_by(|a, b| a.ts.cmp(&b.ts).then_with(|| a.id.cmp(&b.id)));
    if ordered.len() <= 1 {
        return ordered
            .first()
            .map(|m| {
                let s = preview_text_of(m);
                if s.is_empty() { m.text.clone() } else { s }
            })
            .unwrap_or_default();
    }
    let self_label = t(lang, "Bạn", "You");
    let mut lines = Vec::with_capacity(ordered.len());
    for m in ordered {
        let body = {
            let s = preview_text_of(m);
            if s.is_empty() { m.text.clone() } else { s }
        };
        let body = body.trim();
        if body.is_empty() {
            continue;
        }
        let sender = if m.mine {
            self_label.to_string()
        } else if !m.sender_uid.is_empty()
            && let Some(al) = aliases.get(&m.sender_uid).filter(|s| !s.trim().is_empty())
        {
            al.trim().to_string()
        } else if !m.sender.trim().is_empty() {
            m.sender.trim().to_string()
        } else {
            t(lang, "Người gửi", "Sender").to_string()
        };
        let ts_prefix = if m.ts > 0 {
            let secs = if m.ts > 10_000_000_000 {
                m.ts / 1000
            } else {
                m.ts
            };
            time::OffsetDateTime::from_unix_timestamp(secs)
                .ok()
                .map(|dt| {
                    let loc = dt.to_offset(offset);
                    format!(
                        "[{:02}/{:02}/{:04} {:02}:{:02}] ",
                        loc.day(),
                        loc.month() as u8,
                        loc.year(),
                        loc.hour(),
                        loc.minute()
                    )
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        lines.push(format!("{ts_prefix}{sender}: {body}"));
    }
    lines.join("\n")
}

pub fn copy_selected_msgs(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let snapshot = reg.chat.read(cx).selected_messages_snapshot();
    let aliases = reg.social.read(cx).aliases.clone();
    let lang = reg.lang(cx);
    let offset = time::UtcOffset::current_local_offset()
        .unwrap_or_else(|_| time::UtcOffset::from_hms(7, 0, 0).expect("valid UTC+7"));
    let text = format_copied_messages(&snapshot, &aliases, lang, offset);
    if text.trim().is_empty() {
        return;
    }
    if crate::runtime::copy_to_clipboard_with_cx(&text, cx) {
        exit_select_mode(cx);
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

fn dedup_indices_preserving_order(indices: &[usize]) -> Vec<usize> {
    let mut seen = std::collections::HashSet::with_capacity(indices.len());
    let mut out = Vec::with_capacity(indices.len());
    for &idx in indices {
        if seen.insert(idx) {
            out.push(idx);
        }
    }
    out
}

fn build_forward_snapshot_from_indices(
    from_tid: &str,
    messages: &[domain::Message],
    indices: &[usize],
) -> Option<(String, Vec<domain::Message>)> {
    let uniq = dedup_indices_preserving_order(indices);
    let snapshot: Vec<domain::Message> = uniq
        .into_iter()
        .filter_map(|i| messages.get(i).cloned())
        .collect();
    if snapshot.is_empty() {
        None
    } else {
        Some((from_tid.to_string(), snapshot))
    }
}

/// Open the Forward modal for an ordered slice of message indices (e.g. an entire photo album),
/// deduplicating while preserving exact caller order.
pub fn open_forward_for_indices(indices: &[usize], cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let from_tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !from_tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
        return;
    }
    let ordered = dedup_indices_preserving_order(indices);
    let snap = {
        let c = reg.chat.read(cx);
        build_forward_snapshot_from_indices(&from_tid, &c.messages, &ordered)
    };
    let Some((tid, msgs)) = snap else {
        return;
    };
    let valid_indices: Vec<usize> = ordered
        .into_iter()
        .filter(|&i| i < reg.chat.read(cx).messages.len())
        .collect();
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::Forward {
            msg_idx: None,
            batch: Some(valid_indices),
            search: String::new(),
        });
        o.forward_snapshot = Some((tid, msgs));
        cx.notify();
    });
}

/// Open the message context menu scoped to a single album tile (`single_tile: true`).
pub fn open_message_menu_single_tile(idx: usize, x: f64, y: f64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.active_menu = Some(ActiveMenu::Message {
            idx,
            x,
            y,
            more: false,
            single_tile: true,
        });
        cx.notify();
    });
}

fn resolve_forward_batch_from_snapshot(
    snapshot: Option<(String, Vec<domain::Message>)>,
) -> Option<(String, Vec<domain::Message>)> {
    match snapshot {
        Some((tid, msgs)) if !msgs.is_empty() => Some((tid, msgs)),
        _ => None,
    }
}

pub fn prepare_forward_snapshot_for_indices(indices: &[usize], cx: &mut App) -> bool {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return false;
    }
    let from_tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !from_tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
        return false;
    }
    let snap = {
        let c = reg.chat.read(cx);
        build_forward_snapshot_from_indices(&from_tid, &c.messages, indices)
    };
    let Some((tid, msgs)) = snap else {
        return false;
    };
    reg.overlay.update(cx, |o, _| {
        o.forward_snapshot = Some((tid, msgs));
    });
    true
}

pub fn open_forward_for_msg(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    open_forward_for_message(msg, Some(idx), cx);
}

pub fn open_forward_for_message(msg: domain::Message, idx_hint: Option<usize>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let from_tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !from_tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::Forward {
            msg_idx: idx_hint,
            batch: None,
            search: String::new(),
        });
        o.forward_snapshot = Some((from_tid, vec![msg]));
        cx.notify();
    });
}

pub fn forward_selected_msgs(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let from_tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !from_tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
        return;
    }
    let (batch, snapshot) = {
        let c = reg.chat.read(cx);
        (c.selected_indices(), c.selected_messages_snapshot())
    };
    if snapshot.is_empty() {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::Forward {
            msg_idx: None,
            batch: Some(batch),
            search: String::new(),
        });
        o.forward_snapshot = Some((from_tid, snapshot));
        cx.notify();
    });
}

pub fn forward_snapshot_now(targets: Vec<String>, cx: &mut App) {
    forward_batch_now(Vec::new(), targets, cx);
}

pub fn forward_message_now(msg: domain::Message, targets: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || targets.is_empty() {
        return;
    }
    let from_tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !from_tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
        return;
    }
    reg.overlay.update(cx, |o, _| {
        o.forward_snapshot = Some((from_tid, vec![msg]));
    });
    forward_batch_now(Vec::new(), targets, cx);
}

pub fn forward_batch_now(_indices: Vec<usize>, targets: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || targets.is_empty() {
        return;
    }
    // Consume the frozen snapshot only; never fall back to positional c.messages.get(idx).
    let Some((from_tid, msgs)) = resolve_forward_batch_from_snapshot(
        reg.overlay.update(cx, |o, _| o.forward_snapshot.take()),
    ) else {
        reg.overlay.update(cx, |o, cx| {
            if matches!(o.active_modal, Some(ActiveModal::Forward { .. })) {
                o.close_modal();
                cx.notify();
            }
        });
        return;
    };
    reg.overlay.update(cx, |o, cx| {
        if matches!(o.active_modal, Some(ActiveModal::Forward { .. })) {
            o.close_modal();
            cx.notify();
        }
    });
    exit_select_mode(cx);
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let mut ok_count = 0usize;
        let mut last_err: Option<String> = None;
        for m in msgs {
            let allow = cx.update(|cx| {
                let s = reg.session.read(cx);
                guard.is_valid(s) && !s.app_locked
            });
            if !allow {
                break;
            }
            let eng = Arc::clone(&engine);
            let tgts = targets.clone();
            let from_bg = from_tid.clone();
            match spawn_bg(async move { eng.messaging().forward_many(&from_bg, &tgts, &m).await })
                .await
            {
                Ok(Ok(())) => ok_count += 1,
                Ok(Err(e)) => last_err = Some(e),
                Err(e) => last_err = Some(e.to_string()),
            }
        }
        let allow_finish = cx.update(|cx| {
            let s = reg.session.read(cx);
            guard.is_valid(s) && !s.app_locked
        });
        if !allow_finish {
            return;
        }
        let lang = lang_of(&reg, cx);
        if ok_count > 0 && last_err.is_none() {
            toast_async_if_guard(
                &reg,
                &guard,
                t(lang, "Đã chuyển tiếp tin nhắn", "Forwarded messages"),
                false,
                cx,
            );
            refresh_threads_async(&reg, &guard, cx).await;
        } else if let Some(err) = last_err {
            toast_async_if_guard(&reg, &guard, err, true, cx);
        }
    })
    .detach();
}

pub fn recall_selected_msgs(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let msgs = reg.chat.read(cx).selected_messages_snapshot();
    exit_select_mode(cx);
    for msg in msgs {
        recall_msg_snapshot(tid.clone(), msg, cx);
    }
}

pub fn delete_selected_msgs(only_me: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let msgs = reg.chat.read(cx).selected_messages_snapshot();
    exit_select_mode(cx);
    for msg in msgs {
        delete_msg_snapshot(tid.clone(), msg, only_me, cx);
    }
}

pub fn recall_msg(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    recall_msg_snapshot(tid, msg, cx);
}

fn recall_msg_snapshot(tid: String, msg: domain::Message, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let msg_id = msg.id.clone();
    let cli_id = msg.cli_id.clone();
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let mid_bg = msg_id.clone();
        let cid_bg = cli_id.clone();
        let res =
            spawn_bg(async move { engine.messaging().recall(&tid_bg, &mid_bg, &cid_bg).await })
                .await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.chat.update(cx, |c, cx| {
                        if let Some(pos) = find_msg_pos(&c.messages, &msg_id, &cli_id) {
                            c.messages[pos].kind = "chat.undo".into();
                            cx.notify();
                        }
                    });
                    reg.show_toast(
                        t(lang, "Đã thu hồi tin nhắn", "Message recalled"),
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

pub fn delete_msg(idx: usize, only_me: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    delete_msg_snapshot(tid, msg, only_me, cx);
}

fn delete_msg_snapshot(tid: String, msg: domain::Message, only_me: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let owner_uid = resolve_msg_owner_uid_for_protocol(&msg, &tid, &my_uid);
    let msg_id = msg.id.clone();
    let cli_id = msg.cli_id.clone();
    let guard = reg.session_guard(cx);
    let _ = only_me;

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let mid_bg = msg_id.clone();
        let cid_bg = cli_id.clone();
        let res = spawn_bg(async move {
            engine
                .messaging()
                .delete_for_me(&tid_bg, &mid_bg, &cid_bg, &owner_uid)
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.chat.update(cx, |c, cx| {
                        if let Some(pos) = find_msg_pos(&c.messages, &msg_id, &cli_id) {
                            c.messages.remove(pos);
                            c.prune_selected_msgs();
                            cx.notify();
                        }
                    });
                    reg.show_toast(t(lang, "Đã xoá tin nhắn", "Message deleted"), false, cx);
                });
                refresh_threads_async(&reg, &guard, cx).await;
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn forward_many_now(idx: usize, targets: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let (has_snapshot, modal_open) = {
        let ov = reg.overlay.read(cx);
        (
            ov.forward_snapshot.is_some(),
            matches!(ov.active_modal, Some(ActiveModal::Forward { .. })),
        )
    };
    if has_snapshot {
        forward_batch_now(vec![idx], targets, cx);
        return;
    }
    if modal_open {
        // Fail closed when Forward modal was opened without freezing a snapshot.
        reg.overlay.update(cx, |o, cx| {
            o.close_modal();
            cx.notify();
        });
        return;
    }
    if prepare_forward_snapshot_for_indices(&[idx], cx) {
        forward_snapshot_now(targets, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_batch_never_falls_back_to_shifted_indices_when_snapshot_is_missing() {
        assert!(resolve_forward_batch_from_snapshot(None).is_none());
        assert!(resolve_forward_batch_from_snapshot(Some(("t1".into(), Vec::new()))).is_none());

        let msg = domain::Message {
            id: "m-target".into(),
            text: "exact payload".into(),
            ..Default::default()
        };
        let (tid, list) =
            resolve_forward_batch_from_snapshot(Some(("t1".into(), vec![msg]))).unwrap();
        assert_eq!(tid, "t1");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "m-target");
    }

    #[test]
    fn build_forward_snapshot_captures_single_msg_before_stream_prepend() {
        let mut messages = vec![
            domain::Message {
                id: "m1".into(),
                text: "first".into(),
                ts: 10,
                ..Default::default()
            },
            domain::Message {
                id: "m2".into(),
                text: "target".into(),
                ts: 20,
                ..Default::default()
            },
        ];
        let snap = build_forward_snapshot_from_indices("t1", &messages, &[1]).unwrap();
        // Simulate load_older prepending older messages at index 0..2:
        messages.insert(
            0,
            domain::Message {
                id: "m0".into(),
                text: "older".into(),
                ts: 5,
                ..Default::default()
            },
        );
        assert_ne!(messages[1].id, "m2");
        assert_eq!(snap.0, "t1");
        assert_eq!(snap.1.len(), 1);
        assert_eq!(snap.1[0].id, "m2");
        assert_eq!(snap.1[0].text, "target");
    }

    #[test]
    fn format_copied_messages_prefixes_multi_selection_with_timestamp_and_alias() {
        let mut aliases = std::collections::HashMap::new();
        aliases.insert("u2".to_string(), "Team Lead".to_string());
        let offset = time::UtcOffset::from_hms(7, 0, 0).expect("utc+7");
        // 2026-12-20 09:30:00 UTC+7 = 2026-12-20 02:30:00 UTC
        let ts1 = time::Date::from_calendar_date(2026, time::Month::December, 20)
            .unwrap()
            .with_hms(2, 30, 0)
            .unwrap()
            .assume_utc()
            .unix_timestamp()
            * 1000;
        let m1 = domain::Message {
            id: "1".into(),
            ts: ts1,
            mine: false,
            sender_uid: "u2".into(),
            sender: "Raw Name".into(),
            text: "Hello team".into(),
            ..Default::default()
        };
        let m2 = domain::Message {
            id: "2".into(),
            ts: ts1 + 60_000,
            mine: true,
            sender_uid: "me".into(),
            sender: "Me".into(),
            text: "On it!".into(),
            ..Default::default()
        };

        // Single message copies clean body without timestamp prefix.
        assert_eq!(
            format_copied_messages(
                std::slice::from_ref(&m1),
                &aliases,
                zalo_domain::i18n::Lang::En,
                offset
            ),
            "Hello team"
        );
        // Multi-message copies chronologically with `[dd/mm/yyyy HH:MM] Sender: content`.
        let multi =
            format_copied_messages(&[m2, m1], &aliases, zalo_domain::i18n::Lang::En, offset);
        assert_eq!(
            multi,
            "[20/12/2026 09:30] Team Lead: Hello team\n[20/12/2026 09:31] You: On it!"
        );
    }

    #[test]
    fn forward_indices_preserves_caller_order_and_deduplicates() {
        let messages = vec![
            domain::Message {
                id: "m0".into(),
                text: "zero".into(),
                ..Default::default()
            },
            domain::Message {
                id: "m1".into(),
                text: "one".into(),
                ..Default::default()
            },
            domain::Message {
                id: "m2".into(),
                text: "two".into(),
                ..Default::default()
            },
            domain::Message {
                id: "m3".into(),
                text: "three".into(),
                ..Default::default()
            },
        ];
        let (tid, snap) =
            build_forward_snapshot_from_indices("t1", &messages, &[3, 1, 3, 2, 1, 99]).unwrap();
        assert_eq!(tid, "t1");
        let ids: Vec<&str> = snap.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["m3", "m1", "m2"]);
    }

    #[test]
    fn multi_select_range_supports_more_than_50_messages() {
        let mut store = crate::stores::ChatStore::default();
        for i in 0..80 {
            store.messages.push(domain::Message {
                id: format!("m-{i}"),
                text: format!("msg {i}"),
                ..Default::default()
            });
        }
        store.apply_selected_range(0, 79, true);
        assert_eq!(store.selected_msgs.len(), 80);
    }
}
