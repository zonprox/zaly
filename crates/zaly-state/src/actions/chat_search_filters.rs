//! In-conversation message search, structured media/sender/time filters, and jump-to-message actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat_helpers::{dedupe_messages, find_msg_pos};
use crate::runtime::spawn_bg;
use crate::stores::types::{AppEvent, ChatScrollRequest};

pub fn set_chat_search_filter(filter: domain::ChatSearchFilter, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let query = reg.chat.update(cx, |c, cx| {
        c.chat_search_filter = filter;
        cx.notify();
        c.chat_search_q.clone()
    });
    run_chat_search(query, cx);
}

pub fn close_chat_search(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.chat.update(cx, |c, cx| {
        c.reset_chat_search();
        cx.notify();
    });
}

pub fn load_chat_search_senders(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let (already_loaded, seq) = reg.chat.update(cx, |c, _| {
        if c.chat_search_senders_tid.as_deref() == Some(tid.as_str())
            && !c.chat_search_senders.is_empty()
        {
            return (true, c.chat_search_senders_seq);
        }
        c.chat_search_senders_seq = c.chat_search_senders_seq.wrapping_add(1);
        c.chat_search_senders_tid = Some(tid.clone());
        (false, c.chat_search_senders_seq)
    });
    if already_loaded {
        return;
    }

    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let senders =
            spawn_bg(async move { engine.messaging().list_thread_senders(&tid_bg).await })
                .await
                .unwrap_or_default();
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            if reg.conversation.read(cx).active.as_deref() != Some(tid.as_str()) {
                return;
            }
            reg.chat.update(cx, |c, cx| {
                if c.chat_search_senders_seq == seq
                    && c.chat_search_senders_tid.as_deref() == Some(tid.as_str())
                {
                    c.chat_search_senders = senders;
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub fn run_chat_search(query: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let q = query.trim().to_string();
    let (filter, seq, is_empty_default) = reg.chat.update(cx, |c, cx| {
        c.chat_search_q = query;
        c.chat_search_seq = c.chat_search_seq.wrapping_add(1);
        let empty_default = q.is_empty() && c.chat_search_filter.is_default();
        if empty_default {
            c.chat_search_hits.clear();
            c.chat_search_idx = 0;
        }
        cx.notify();
        (
            c.chat_search_filter.clone(),
            c.chat_search_seq,
            empty_default,
        )
    });
    if is_empty_default {
        return;
    }

    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let q_bg = q.clone();
        let filter_bg = filter.clone();
        let res = spawn_bg(async move {
            engine
                .messaging()
                .search_messages_filtered(&tid_bg, &q_bg, &filter_bg, 60)
                .await
        })
        .await;
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            if reg.conversation.read(cx).active.as_deref() != Some(tid.as_str()) {
                return;
            }
            match res {
                Ok(Ok(hits)) => {
                    let first_hit = hits
                        .first()
                        .map(|h| (h.ts, h.msg_id.clone(), h.cli_id.clone()));
                    let applied = reg.chat.update(cx, |c, cx| {
                        if c.chat_search_seq == seq
                            && c.chat_search_q.trim() == q
                            && c.chat_search_filter == filter
                        {
                            c.chat_search_hits = hits;
                            c.chat_search_idx = 0;
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    });
                    if applied && let Some((ts, mid, cid)) = first_hit {
                        jump_to_msg(ts, mid, cid, cx);
                    }
                }
                Ok(Err(e)) => reg.show_toast(e, true, cx),
                Err(e) => reg.show_toast(e.to_string(), true, cx),
            }
        });
    })
    .detach();
}

pub fn chat_search_step(delta: isize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let target = reg.chat.update(cx, |c, cx| {
        let len = c.chat_search_hits.len();
        if len == 0 {
            return None;
        }
        let next = ((c.chat_search_idx as isize + delta).rem_euclid(len as isize)) as usize;
        c.chat_search_idx = next;
        cx.notify();
        let h = &c.chat_search_hits[next];
        Some((h.ts, h.msg_id.clone(), h.cli_id.clone()))
    });
    if let Some((ts, mid, cid)) = target {
        jump_to_msg(ts, mid, cid, cx);
    }
}

pub fn jump_to(ts: i64, cx: &mut App) {
    jump_to_msg(ts, String::new(), String::new(), cx);
}

pub fn jump_to_msg(ts: i64, msg_id: String, cli_id: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || (ts <= 0 && msg_id.is_empty() && cli_id.is_empty()) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };

    let existing_idx = {
        let c = reg.chat.read(cx);
        find_msg_pos(&c.messages, &msg_id, &cli_id).or_else(|| {
            if ts > 0 {
                c.messages.iter().position(|m| m.ts == ts)
            } else {
                None
            }
        })
    };
    if let Some(idx) = existing_idx {
        reg.chat.update(cx, |c, cx| {
            c.flash_ts = ts;
            c.scroll_seq = c.scroll_seq.wrapping_add(1);
            c.scroll_request = Some(ChatScrollRequest::ToIndex(idx));
            cx.emit(AppEvent::ScrollChatToIndex(idx));
            cx.notify();
        });
        return;
    }

    let guard = reg.session_guard(cx);
    let seq = reg.chat.update(cx, |c, cx| {
        c.loading_chat = true;
        cx.notify();
        c.chat_seq
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res =
            spawn_bg(async move { engine.messaging().history_around(&tid_bg, ts, 40, 40).await })
                .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let active_now = reg.conversation.read(cx).active.clone();
            match res {
                Ok(Ok((mut msgs, has_older, has_newer))) => {
                    dedupe_messages(&mut msgs);
                    let target = find_msg_pos(&msgs, &msg_id, &cli_id)
                        .or_else(|| msgs.iter().position(|m| m.ts == ts))
                        .unwrap_or_else(|| {
                            msgs.iter()
                                .enumerate()
                                .min_by_key(|(_, m)| (m.ts - ts).abs())
                                .map(|(i, _)| i)
                                .unwrap_or(0)
                        });
                    reg.chat.update(cx, |c, cx| {
                        if c.chat_seq != seq || active_now.as_deref() != Some(tid.as_str()) {
                            c.loading_chat = false;
                            return;
                        }
                        c.messages = msgs;
                        c.loading_chat = false;
                        c.has_older = has_older;
                        c.has_newer = has_newer;
                        c.at_bottom = !has_newer;
                        c.flash_ts = ts;
                        c.scroll_seq = c.scroll_seq.wrapping_add(1);
                        c.scroll_request = Some(ChatScrollRequest::ToIndex(target));
                        cx.emit(AppEvent::ScrollChatToIndex(target));
                        cx.notify();
                    });
                }
                Ok(Err(e)) => {
                    reg.chat.update(cx, |c, cx| {
                        c.loading_chat = false;
                        cx.notify();
                    });
                    reg.show_toast(e, true, cx);
                }
                Err(e) => {
                    reg.chat.update(cx, |c, cx| {
                        c.loading_chat = false;
                        cx.notify();
                    });
                    reg.show_toast(e.to_string(), true, cx);
                }
            }
        });
    })
    .detach();
}
