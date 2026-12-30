//! Message forwarding snapshot preparation and batch forward dispatch.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat::refresh_threads_async;
use crate::actions::message::exit_select_mode;
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::types::ActiveModal;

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

pub(crate) fn resolve_forward_batch_from_snapshot(
    snapshot: Option<(String, Vec<domain::Message>)>,
) -> Option<(String, Vec<domain::Message>)> {
    match snapshot {
        Some((tid, msgs)) if !msgs.is_empty() => Some((tid, msgs)),
        _ => None,
    }
}

/// Open the Forward modal for an ordered slice of message indices (e.g. an entire photo album),
/// deduplicating while preserving exact caller order.
pub fn open_forward_for_indices(indices: &[usize], cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(from_tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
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
    let Some(from_tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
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

/// Pure eligibility check for opening the multi-select Forward modal.
pub(crate) fn can_open_forward_for_selection(
    active_thread: Option<&str>,
    snapshot: &[domain::Message],
) -> bool {
    active_thread.is_some_and(|t| !t.trim().is_empty()) && !snapshot.is_empty()
}

pub fn forward_selected_msgs(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(from_tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !reg.conversation.read(cx).is_thread_unlocked(&from_tid) {
        return;
    }
    let (batch, snapshot) = {
        let c = reg.chat.read(cx);
        (c.selected_indices(), c.selected_messages_snapshot())
    };
    if !can_open_forward_for_selection(Some(&from_tid), &snapshot) {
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
    fn forward_selected_msgs_requires_active_thread_and_non_empty_snapshot() {
        let single = vec![domain::Message {
            id: "m1".into(),
            text: "one".into(),
            ..Default::default()
        }];
        assert!(!can_open_forward_for_selection(None, &single));
        assert!(!can_open_forward_for_selection(Some(""), &single));
        assert!(!can_open_forward_for_selection(Some("t1"), &[]));
        assert!(can_open_forward_for_selection(Some("t1"), &single));
    }
}
