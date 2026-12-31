//! Realtime message receive, deletion, recall, and reaction event handlers split from `event_pump`.

use zalo_content::reaction::{apply_reaction_event_with_lang, canonical_reaction_icon};
use zalo_domain::events::DomainEvent;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_domain::ports::platform::IncomingNotification;
use zalo_domain::ports::platform::NotificationPort;
use zalo_engine::messaging::{preview_text_of, sort_threads};

use gpui::App;

use crate::AppRegistry;
use crate::actions::chat::{clear_unread, refresh_threads_now};
use crate::actions::chat_helpers::{dedupe_messages, msg_key, trim_messages_vec_to_window};
use crate::actions::now_ms;
use crate::event_pump_calls::{ReceivedThreadFlags, upsert_thread_from_received_message};
use crate::stores::chat::{ChatStore, MSG_WINDOW_KEEP};
use crate::stores::types::{AppEvent, ChatScrollRequest};

pub(crate) struct ReactionEventInput {
    pub(crate) thread_id: String,
    pub(crate) msg_id: String,
    pub(crate) cli_msg_id: String,
    pub(crate) icon: String,
    pub(crate) uid: String,
    pub(crate) sender_name: String,
    pub(crate) removed: bool,
}

/// Apply an incoming message to [`ChatStore`], preserving all messages when `select_mode == true`
/// so older selected items are never evicted out from under an active multi-select session.
pub(crate) fn apply_received_message_to_chat_store(
    c: &mut ChatStore,
    msg: domain::Message,
    from_me: bool,
) -> (bool, bool) {
    let key = msg_key(&msg);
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
    c.messages.push(msg);
    dedupe_messages(&mut c.messages);
    if !c.select_mode {
        trim_messages_vec_to_window(&mut c.messages, MSG_WINDOW_KEEP);
    }
    c.prune_selected_msgs();
    let mut scroll_bottom = false;
    if was_at_bottom {
        c.unread_below = 0;
        c.scroll_seq = c.scroll_seq.wrapping_add(1);
        c.scroll_request = Some(ChatScrollRequest::Bottom);
        scroll_bottom = true;
    } else if !from_me && c.messages.len() > before_len {
        c.unread_below = c.unread_below.saturating_add(1);
    }
    (true, scroll_bottom)
}

/// Apply a recall event to [`ChatStore`], preserving all non-recalled selected messages and
/// pruning only the recalled items from `selected_msgs` (exiting `select_mode` only if empty).
pub(crate) fn apply_recalled_messages_to_chat_store(
    c: &mut ChatStore,
    ids: &[String],
    recalled_ts: i64,
) -> bool {
    let mut changed = false;
    for m in &mut c.messages {
        if ids.iter().any(|id| id == &m.id || id == &m.cli_id)
            && (!m.recalled || m.kind != "chat.undo")
        {
            if m.recalled_original.is_none() && m.kind != "chat.undo" && m.kind != "recall" {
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
        c.prune_recalled_selected_msgs();
    }
    changed
}

pub(crate) fn handle_message_deleted(
    reg: &AppRegistry,
    thread_id: &str,
    ids: &[String],
    cx: &mut App,
) {
    if reg.conversation.read(cx).active.as_deref() == Some(thread_id) {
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

pub(crate) fn handle_message_recalled(
    reg: &AppRegistry,
    thread_id: &str,
    ids: &[String],
    cx: &mut App,
) {
    if reg.conversation.read(cx).active.as_deref() == Some(thread_id) {
        let recalled_ts = now_ms();
        reg.chat.update(cx, |c, cx| {
            if apply_recalled_messages_to_chat_store(c, ids, recalled_ts) {
                cx.notify();
            }
        });
    }
    if reg.logged_in(cx) {
        refresh_threads_now(cx);
    }
}

pub(crate) struct IncomingNotifyContext<'a> {
    pub thread_id: &'a str,
    pub thread_name: &'a str,
    pub sender: &'a str,
    pub sender_uid: &'a str,
    pub my_uid: &'a str,
    pub preview: &'a str,
    pub msg_ts: i64,
    pub boot_ms: i64,
    pub startup_grace_active: bool,
    pub from_me: bool,
    pub muted: bool,
    pub hidden: bool,
    pub is_group: bool,
    pub is_viewing: bool,
    pub app_locked: bool,
    pub is_replay: bool,
    pub lang: zalo_domain::i18n::Lang,
}

pub(crate) fn build_incoming_notification_if_eligible(
    ctx: IncomingNotifyContext<'_>,
) -> Option<IncomingNotification> {
    // Suppress offline queue replays and stale historical messages replayed around startup.
    let is_stale_startup_msg =
        ctx.boot_ms > 0 && ctx.msg_ts > 0 && ctx.msg_ts < ctx.boot_ms.saturating_sub(60_000);
    if ctx.from_me
        || ctx.muted
        || ctx.hidden
        || ctx.is_replay
        || is_stale_startup_msg
        || ctx.startup_grace_active
    {
        return None;
    }
    let resolved_sender = if !ctx.sender.is_empty() {
        ctx.sender.to_string()
    } else if !ctx.my_uid.is_empty() && ctx.sender_uid == ctx.my_uid {
        String::new()
    } else {
        ctx.thread_name.to_string()
    };
    Some(IncomingNotification {
        thread_id: if ctx.app_locked {
            String::new()
        } else {
            ctx.thread_id.to_string()
        },
        thread_name: if ctx.app_locked {
            "Zaly".to_string()
        } else {
            ctx.thread_name.to_string()
        },
        sender: if ctx.app_locked {
            String::new()
        } else {
            resolved_sender
        },
        text: if ctx.app_locked {
            t(ctx.lang, "Tin nhắn mới", "New message").to_string()
        } else {
            ctx.preview.to_string()
        },
        is_group: !ctx.app_locked && ctx.is_group,
        mine: ctx.from_me,
        muted: ctx.muted,
        is_active_chat: ctx.is_viewing,
    })
}

pub(crate) fn handle_message_received(reg: &AppRegistry, ev: &DomainEvent, cx: &mut App) {
    let DomainEvent::MessageReceived {
        thread_id,
        from_me,
        sender,
        sender_uid,
        is_group,
        is_hidden,
        is_muted,
        is_replay,
        ..
    } = ev
    else {
        return;
    };
    let thread_id = thread_id.clone();
    let from_me = *from_me;
    let sender = sender.clone();
    let sender_uid = sender_uid.clone();
    let is_group = *is_group;
    let is_hidden = *is_hidden;
    let is_muted = *is_muted;
    let is_replay = *is_replay;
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
        reg.chat.update(cx, |c, cx| {
            let (_, scroll_bottom) = apply_received_message_to_chat_store(c, msg.clone(), from_me);
            if scroll_bottom {
                cx.emit(AppEvent::ScrollChatBottom);
            }
            cx.notify();
        });
        if is_viewing {
            clear_unread(&thread_id, cx);
        }
    }

    let mut need_refresh_threads = false;
    let (thread_name, is_group, muted, hidden) = reg.conversation.update(cx, |c, cx| {
        let unread_inc = !is_viewing && !from_me;
        let (known, name, group, muted, hidden) = upsert_thread_from_received_message(
            &mut c.threads,
            &thread_id,
            &msg,
            unread_inc,
            &my_uid,
            ReceivedThreadFlags {
                is_group,
                is_hidden,
                is_muted,
            },
            &sender,
        );
        if !known {
            need_refresh_threads = true;
        }
        sort_threads(&mut c.threads);
        cx.notify();
        (name, group, muted, hidden)
    });
    reg.sync_unread_badge(cx);

    if need_refresh_threads {
        refresh_threads_now(cx);
    }

    let lang = reg.lang(cx);
    if let Some(notification) = build_incoming_notification_if_eligible(IncomingNotifyContext {
        thread_id: &thread_id,
        thread_name: &thread_name,
        sender: &sender,
        sender_uid: &sender_uid,
        my_uid: &my_uid,
        preview: &preview,
        msg_ts: msg.ts,
        boot_ms: reg.platform.boot_ms(),
        startup_grace_active: reg.platform.startup_grace_active(),
        from_me,
        muted,
        hidden,
        is_group,
        is_viewing,
        app_locked,
        is_replay,
        lang,
    }) {
        reg.platform.notify_incoming(notification);
    }

    crate::actions::media::maybe_auto_download_incoming_message(
        reg,
        &thread_id,
        &thread_name,
        &msg,
        from_me,
        is_replay,
        cx,
    );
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

pub(crate) fn handle_reaction_event(reg: &AppRegistry, ev: ReactionEventInput, cx: &mut App) {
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
    use crate::stores::chat::MSG_WINDOW_MAX;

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

    #[test]
    fn message_received_does_not_trim_selected_older_messages_while_select_mode_active() {
        let mut store = ChatStore::new();
        for i in 0..=MSG_WINDOW_MAX {
            store.messages.push(domain::Message {
                id: format!("m-{i}"),
                ts: (i as i64 + 1) * 100,
                text: format!("msg {i}"),
                ..Default::default()
            });
        }
        // Select the oldest message (index 0) and stay in select_mode.
        let oldest = store.messages[0].clone();
        assert!(store.toggle_selected_message(&oldest));
        assert!(store.select_mode);

        // Receiving a new message while select_mode == true must NOT trim index 0 away.
        apply_received_message_to_chat_store(
            &mut store,
            domain::Message {
                id: "m-new".into(),
                ts: 999_999,
                text: "incoming".into(),
                ..Default::default()
            },
            false,
        );
        assert!(store.messages.iter().any(|m| m.id == "m-0"));
        assert_eq!(store.selected_count(), 1);
        assert_eq!(store.selected_messages_snapshot()[0].id, "m-0");

        // Once select_mode is turned off, a subsequent incoming message trims back to window.
        store.select_mode = false;
        store.selected_msgs.clear();
        apply_received_message_to_chat_store(
            &mut store,
            domain::Message {
                id: "m-new-2".into(),
                ts: 1_000_000,
                text: "incoming 2".into(),
                ..Default::default()
            },
            false,
        );
        assert!(store.messages.len() <= MSG_WINDOW_KEEP);
    }

    #[test]
    fn message_recalled_preserves_other_selections_and_exits_select_mode_only_when_empty() {
        let mut store = ChatStore::new();
        let m1 = domain::Message {
            id: "m1".into(),
            ts: 100,
            text: "keep me".into(),
            ..Default::default()
        };
        let m2 = domain::Message {
            id: "m2".into(),
            ts: 200,
            text: "recall me".into(),
            ..Default::default()
        };
        store.messages = vec![m1.clone(), m2.clone()];
        store.toggle_selected_message(&m1);
        store.toggle_selected_message(&m2);
        assert!(store.select_mode);
        assert_eq!(store.selected_count(), 2);

        // Recalling m2 keeps m1 selected and stays in select_mode.
        assert!(apply_recalled_messages_to_chat_store(
            &mut store,
            &["m2".into()],
            500
        ));
        assert!(store.select_mode);
        assert_eq!(store.selected_count(), 1);
        assert_eq!(store.selected_messages_snapshot()[0].id, "m1");

        // Recalling m1 leaves selected_msgs empty -> exits select_mode cleanly.
        assert!(apply_recalled_messages_to_chat_store(
            &mut store,
            &["m1".into()],
            600
        ));
        assert!(!store.select_mode);
        assert_eq!(store.selected_count(), 0);
    }

    #[test]
    fn provisional_thread_insertion_increments_unread_total_immediately() {
        let mut store = crate::stores::ConversationStore::default();
        assert_eq!(store.unread_total(), 0);

        let msg = domain::Message {
            id: "m-stranger-1".into(),
            sender: "Stranger".into(),
            sender_uid: "u-900".into(),
            text: "Hello from stranger".into(),
            ts: 1_700_000_000_500,
            mine: false,
            mentions: vec![domain::MentionSpan {
                uid: "me-1".into(),
                pos: 0,
                len: 4,
            }],
            ..Default::default()
        };
        let (known, name, is_group, muted, hidden) = upsert_thread_from_received_message(
            &mut store.threads,
            "u-900",
            &msg,
            true,
            "me-1",
            ReceivedThreadFlags {
                is_group: false,
                is_hidden: false,
                is_muted: false,
            },
            "Stranger",
        );
        assert!(!known);
        assert_eq!(name, "Stranger");
        assert!(!is_group);
        assert!(!muted);
        assert!(!hidden);
        assert_eq!(store.threads.len(), 1);
        assert_eq!(store.threads[0].id, "u-900");
        assert_eq!(store.threads[0].unread, 1);
        assert!(store.threads[0].unread_mention);
        assert_eq!(store.threads[0].last, "Hello from stranger");
        assert_eq!(store.threads[0].last_sender, "Stranger");
        assert_eq!(store.unread_total(), 1);

        // Hidden or muted provisional threads are inserted but excluded from unread_total().
        let hidden_msg = domain::Message {
            id: "m-hidden-1".into(),
            sender: "Secret".into(),
            text: "psst".into(),
            ts: 1_700_000_000_600,
            mine: false,
            ..Default::default()
        };
        let (known_h, _, _, muted_h, hidden_h) = upsert_thread_from_received_message(
            &mut store.threads,
            "u-hidden",
            &hidden_msg,
            true,
            "me-1",
            ReceivedThreadFlags {
                is_group: true,
                is_hidden: true,
                is_muted: true,
            },
            "Secret",
        );
        assert!(!known_h);
        assert!(muted_h);
        assert!(hidden_h);
        assert_eq!(store.unread_total(), 1);
    }

    #[test]
    fn incoming_notification_gates_hidden_muted_and_redacts_when_app_locked() {
        use zalo_domain::i18n::Lang;

        let base = IncomingNotifyContext {
            thread_id: "u-stranger",
            thread_name: "Stranger",
            sender: "Stranger",
            sender_uid: "u-stranger",
            my_uid: "me-1",
            preview: "Ping!",
            msg_ts: 1_700_000_100_000,
            boot_ms: 1_700_000_000_000,
            startup_grace_active: false,
            from_me: false,
            muted: false,
            hidden: false,
            is_group: true,
            is_viewing: false,
            app_locked: false,
            is_replay: false,
            lang: Lang::En,
        };

        let notif = build_incoming_notification_if_eligible(IncomingNotifyContext { ..base })
            .expect("unseen visible stranger thread must notify");
        assert_eq!(notif.thread_id, "u-stranger");
        assert_eq!(notif.thread_name, "Stranger");
        assert_eq!(notif.sender, "Stranger");
        assert_eq!(notif.text, "Ping!");
        assert!(notif.is_group);

        // Suppressed for offline queue replays (`is_replay: true`), hidden, muted, from_me, or startup grace.
        assert!(
            build_incoming_notification_if_eligible(IncomingNotifyContext {
                is_replay: true,
                ..base
            })
            .is_none()
        );
        assert!(
            build_incoming_notification_if_eligible(IncomingNotifyContext {
                hidden: true,
                ..base
            })
            .is_none()
        );
        assert!(
            build_incoming_notification_if_eligible(IncomingNotifyContext {
                muted: true,
                ..base
            })
            .is_none()
        );
        assert!(
            build_incoming_notification_if_eligible(IncomingNotifyContext {
                from_me: true,
                ..base
            })
            .is_none()
        );
        assert!(
            build_incoming_notification_if_eligible(IncomingNotifyContext {
                startup_grace_active: true,
                ..base
            })
            .is_none()
        );

        // Redacted when app_locked == true.
        let locked = build_incoming_notification_if_eligible(IncomingNotifyContext {
            app_locked: true,
            lang: Lang::Vi,
            ..base
        })
        .expect("locked app still fires redacted notification");
        assert_eq!(locked.thread_id, "");
        assert_eq!(locked.thread_name, "Zaly");
        assert_eq!(locked.sender, "");
        assert_eq!(locked.text, "Tin nhắn mới");
        assert!(!locked.is_group);
    }
}
