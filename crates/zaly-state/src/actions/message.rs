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
use crate::runtime::{copy_to_clipboard, spawn_bg};
use crate::stores::chat::SelectedMsgKey;
use crate::stores::types::ActiveModal;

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

pub fn toggle_select_msg(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        if let Some(msg) = c.messages.get(idx).cloned() {
            c.toggle_selected_message(&msg);
            cx.notify();
        }
    });
}

pub fn toggle_select_message(msg: &domain::Message, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        c.toggle_selected_message(msg);
        cx.notify();
    });
}

pub fn exit_select_mode(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        c.select_mode = false;
        c.selected_msgs.clear();
        cx.notify();
    });
}

pub fn copy_selected_msgs(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let snapshot = reg.chat.read(cx).selected_messages_snapshot();
    let text = snapshot
        .iter()
        .map(|m| {
            let s = preview_text_of(m);
            if s.is_empty() { m.text.clone() } else { s }
        })
        .filter(|s| !s.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if text.trim().is_empty() {
        return;
    }
    let lang = reg.lang(cx);
    if copy_to_clipboard(&text) {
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

fn build_forward_snapshot_from_indices(
    from_tid: &str,
    messages: &[domain::Message],
    indices: &[usize],
) -> Option<(String, Vec<domain::Message>)> {
    let mut uniq = indices.to_vec();
    uniq.sort_unstable();
    uniq.dedup();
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
}
