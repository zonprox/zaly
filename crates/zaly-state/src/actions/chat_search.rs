//! Hidden-chat PIN verification, in-chat search, message jump, typing ping, thread info, and notifications.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp};
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat_helpers::{dedupe_messages, find_msg_pos};
use crate::actions::{sleep_ms_bg, toast_async_if_guard};
use crate::runtime::{SessionSnapshotGuard, spawn_bg};
use crate::stores::{
    ConversationStore,
    types::{AppEvent, ChatScrollRequest},
};

pub fn schedule_pin_search_verify(query: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let q = query.trim().to_string();
    if q.len() != 4 || !q.bytes().all(|b| b.is_ascii_digit()) {
        reg.conversation.update(cx, |c, cx| {
            let had_any = !c.pin_check_query.is_empty() || !c.pin_matched_tids.is_empty();
            c.pin_check_query.clear();
            c.pin_matched_tids.clear();
            c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
            if had_any {
                cx.notify();
            }
        });
        return;
    }

    let cooldown_rem = reg
        .conversation
        .read(cx)
        .hidden_pin_cooldown_remaining_secs(Instant::now());
    if cooldown_rem > 0 {
        let lang = reg.lang(cx);
        let msg = if lang.is_en() {
            format!("Too many incorrect PIN attempts. Try again in {cooldown_rem}s")
        } else {
            format!("Nhập sai mã PIN quá nhiều lần. Thử lại sau {cooldown_rem} giây")
        };
        reg.show_toast(msg, true, cx);
        return;
    }

    let guard = reg.session_guard(cx);
    let logged_in = reg.logged_in(cx);
    let (generation, candidate_tids) = reg.conversation.update(cx, |c, cx| {
        c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
        if c.pin_check_query != q {
            let had_any = !c.pin_check_query.is_empty() || !c.pin_matched_tids.is_empty();
            c.pin_check_query.clear();
            c.pin_matched_tids.clear();
            if had_any {
                cx.notify();
            }
        }
        let candidates: Vec<String> = if logged_in {
            c.threads
                .iter()
                .filter(|th| th.hidden && th.pin_protected && !c.unlocked_hidden.contains(&th.id))
                .map(|th| th.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        (c.pin_check_gen, candidates)
    });

    if candidate_tids.is_empty() {
        reg.conversation.update(cx, |c, cx| {
            if logged_in && c.pin_check_gen == generation && c.search.trim() == q {
                c.pin_check_query = q;
                c.pin_matched_tids.clear();
                cx.notify();
            }
        });
        return;
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor()
            .timer(Duration::from_millis(150))
            .await;
        let can_start = cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return false;
            }
            reg.conversation.update(cx, |c, _| {
                if c.pin_check_gen != generation
                    || c.pin_verify_busy
                    || c.hidden_pin_cooldown_remaining_secs(Instant::now()) > 0
                {
                    false
                } else {
                    c.pin_verify_busy = true;
                    true
                }
            })
        });
        if !can_start {
            return;
        }
        let q_bg = q.clone();
        let engine = Arc::clone(&reg.engine);
        let matched: HashSet<String> = spawn_bg(async move {
            let mut set = HashSet::new();
            for tid in candidate_tids {
                if engine
                    .messaging()
                    .verify_thread_pin_async(tid.clone(), q_bg.clone())
                    .await
                {
                    set.insert(tid);
                }
            }
            set
        })
        .await
        .unwrap_or_default();

        cx.update(|cx| {
            let lockout_secs = reg.conversation.update(cx, |c, cx| {
                c.pin_verify_busy = false;
                if !guard.is_valid(reg.session.read(cx)) {
                    return 0;
                }
                if !matched.is_empty() {
                    c.clear_hidden_pin_lockout();
                } else if c.pin_check_gen == generation && c.search.trim() == q {
                    let secs = c.record_hidden_pin_failure(Instant::now());
                    if secs > 0 {
                        cx.notify();
                        return secs;
                    }
                }
                if c.pin_check_gen == generation && c.search.trim() == q {
                    c.pin_check_query = q;
                    c.pin_matched_tids = matched;
                    cx.notify();
                }
                0
            });
            if lockout_secs > 0 {
                let lang = reg.lang(cx);
                let msg = if lang.is_en() {
                    format!("Too many incorrect PIN attempts. Try again in {lockout_secs}s")
                } else {
                    format!("Nhập sai mã PIN quá nhiều lần. Thử lại sau {lockout_secs} giây")
                };
                reg.show_toast(msg, true, cx);
            }
        });
    })
    .detach();
}

pub fn run_chat_search(query: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let q = query.trim().to_string();
    reg.chat.update(cx, |c, cx| {
        c.chat_search_q = query;
        if q.is_empty() {
            c.chat_search_hits.clear();
            c.chat_search_idx = 0;
        }
        cx.notify();
    });
    if q.is_empty() {
        return;
    }

    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let q_bg = q.clone();
        let res = spawn_bg(async move {
            engine
                .messaging()
                .search_messages(Some(&tid), &q_bg, 60)
                .await
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            if let Ok(hits) = res {
                let first_ts = hits.first().map(|h| h.ts);
                reg.chat.update(cx, |c, cx| {
                    if c.chat_search_q.trim() == q {
                        c.chat_search_hits = hits;
                        c.chat_search_idx = 0;
                        cx.notify();
                    }
                });
                if let Some(ts) = first_ts {
                    jump_to(ts, cx);
                }
            }
        });
    })
    .detach();
}

pub fn chat_search_step(delta: isize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let target_ts = reg.chat.update(cx, |c, cx| {
        let len = c.chat_search_hits.len();
        if len == 0 {
            return None;
        }
        let next = ((c.chat_search_idx as isize + delta).rem_euclid(len as isize)) as usize;
        c.chat_search_idx = next;
        cx.notify();
        Some(c.chat_search_hits[next].ts)
    });
    if let Some(ts) = target_ts {
        jump_to(ts, cx);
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

pub fn typing_ping(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let hide_typing = reg.settings.read(cx).shell_settings.hide_typing;
    cx.spawn(async move |_: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let _ = spawn_bg(async move { engine.messaging().typing(&tid, hide_typing).await }).await;
    })
    .detach();
}

pub fn load_info_coalesced(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    {
        let info = reg.info.read(cx);
        if info.info_loading {
            return;
        }
        if info.info_last_tid == tid
            && info
                .info_last_at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(2))
        {
            return;
        }
    }
    load_info_now(cx);
}

pub fn load_info_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !reg.conversation.read(cx).is_thread_unlocked(&tid) {
        return;
    }
    reg.info.update(cx, |i, _| {
        i.info_loading = true;
        i.info_last_tid = tid.clone();
        i.info_last_at = Some(Instant::now());
    });
    let is_group = reg
        .conversation
        .read(cx)
        .threads
        .iter()
        .any(|th| th.id == tid && th.group);
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            let media = engine.media();
            let msg = engine.messaging();
            let prod = engine.productivity();
            let soc = engine.social();
            let (media_res, pins, reminders, group) = tokio::join!(
                media.thread_media(&tid_bg),
                msg.pinned(&tid_bg),
                prod.reminders(&tid_bg),
                async {
                    if is_group {
                        soc.group_info(&tid_bg).await
                    } else {
                        domain::GroupInfo::default()
                    }
                }
            );
            (media_res.unwrap_or_default(), pins, reminders, group)
        })
        .await;

        if let Ok((archive, pins, reminders, mut group)) = res {
            cx.update(|cx| {
                reg.info.update(cx, |i, _| {
                    i.info_loading = false;
                });
                if !guard.is_valid(reg.session.read(cx))
                    || reg.conversation.read(cx).active.as_deref() != Some(tid.as_str())
                {
                    return;
                }
                reg.info.update(cx, |i, cx| {
                    i.media = domain::Media {
                        photos: archive.photos,
                        files: archive.files,
                        links: archive.links,
                    };
                    i.pinned = pins;
                    i.reminders = reminders;
                    if is_group {
                        let has_data =
                            !group.id.is_empty() || !group.members.is_empty() || group.total > 0;
                        if has_data {
                            if group.members.is_empty()
                                && let Some(prev) = i.group_info_cache.get(&tid)
                                && !prev.members.is_empty()
                            {
                                group.members = prev.members.clone();
                            }
                            i.group_name_draft = group.name.clone();
                            i.cache_group_info(tid.clone(), group.clone(), Some(tid.as_str()));
                            i.set_group_info(group);
                        }
                    } else {
                        i.set_group_info(group);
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
            });
        }
    })
    .detach();
}

pub fn load_notifications_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let already_loading = reg.social.update(cx, |s, cx| {
        if s.notifs_loading {
            return true;
        }
        s.notifs_loading = true;
        cx.notify();
        false
    });
    if already_loading {
        return;
    }

    let guard = reg.session_guard(cx);
    let my_name = {
        let s = reg.session.read(cx);
        if !s.me.name.trim().is_empty() {
            s.me.name.clone()
        } else {
            s.account.clone()
        }
    };
    let threads = reg.conversation.read(cx).threads.clone();
    let incoming_reqs = reg.social.read(cx).incoming_reqs.clone();
    let need_state = !reg.social.read(cx).notifs_state_loaded;

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            let persisted = if need_state {
                let eng_blk = Arc::clone(&engine);
                Some(
                    tokio::task::spawn_blocking(move || eng_blk.social().load_notif_read_state())
                        .await
                        .unwrap_or_default(),
                )
            } else {
                None
            };
            let items = engine
                .social()
                .load_notifications(&my_name, &threads, &incoming_reqs)
                .await;
            (items, persisted)
        })
        .await;

        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.social.update(cx, |s, cx| {
                if let Ok((items, persisted)) = res {
                    if let Some((seen_ts, read_ids)) = persisted {
                        s.notifs_seen_ts = s.notifs_seen_ts.max(seen_ts);
                        s.clamp_notifs_seen_ts(crate::actions::now_ms());
                        s.extend_notif_read_ids(read_ids);
                        s.notifs_state_loaded = true;
                    }
                    s.notifications = items;
                }
                s.notifs_loading = false;
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn toggle_info(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let opened = reg.info.update(cx, |i, cx| {
        i.show_info = !i.show_info;
        cx.notify();
        i.show_info
    });
    if opened {
        load_info_now(cx);
    }
}

pub fn toast_msg_error(
    reg: &AppRegistry,
    guard: &SessionSnapshotGuard,
    msg: String,
    cx: &mut AsyncApp,
) {
    toast_async_if_guard(reg, guard, msg, true, cx);
}

pub(crate) fn apply_global_search_results_with_guard_result(
    guard_valid: bool,
    conv: &mut ConversationStore,
    seq: u64,
    hits: Vec<(String, domain::Message)>,
) -> bool {
    if !guard_valid || conv.global_search_seq != seq {
        return false;
    }
    conv.global_search_loading = false;
    conv.global_msg_search_hits = hits;
    true
}

#[cfg(test)]
pub(crate) fn apply_global_search_results_if_valid(
    guard: &SessionSnapshotGuard,
    session: &crate::stores::SessionStore,
    conv: &mut ConversationStore,
    seq: u64,
    hits: Vec<(String, domain::Message)>,
) -> bool {
    apply_global_search_results_with_guard_result(guard.is_valid(session), conv, seq, hits)
}

pub fn cancel_global_search(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.conversation.update(cx, |c, cx| {
        c.global_search_seq = c.global_search_seq.wrapping_add(1);
        c.global_search_loading = false;
        c.global_msg_search_hits.clear();
        cx.notify();
    });
}

pub fn verify_and_open_hidden_thread(q: String, candidates: Vec<String>, cx: &mut App) {
    let q_trimmed = q.trim().to_string();
    if q_trimmed.is_empty() || candidates.is_empty() {
        return;
    }
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let rem = reg
        .conversation
        .read(cx)
        .hidden_pin_cooldown_remaining_secs(Instant::now());
    if rem > 0 {
        let lang = reg.lang(cx);
        let msg = if lang.is_en() {
            format!("Too many incorrect PIN attempts. Try again in {rem}s")
        } else {
            format!("Nhập sai mã PIN quá nhiều lần. Thử lại sau {rem} giây")
        };
        reg.show_toast(msg, true, cx);
        return;
    }
    let can_verify = reg.conversation.update(cx, |c, _| {
        if c.pin_verify_busy {
            false
        } else {
            c.pin_verify_busy = true;
            true
        }
    });
    if !can_verify {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let q_bg = q_trimmed.clone();
        let engine = Arc::clone(&reg.engine);
        let found = spawn_bg(async move {
            for tid in candidates {
                if engine
                    .messaging()
                    .verify_thread_pin_async(tid.clone(), q_bg.clone())
                    .await
                {
                    return Some(tid);
                }
            }
            None
        })
        .await
        .ok()
        .flatten();

        let Some(tid) = found else {
            cx.update(|cx| {
                let lockout_secs = reg.conversation.update(cx, |c, cx| {
                    c.pin_verify_busy = false;
                    let secs = c.record_hidden_pin_failure(Instant::now());
                    cx.notify();
                    secs
                });
                if lockout_secs > 0 {
                    let lang = reg.lang(cx);
                    let msg = if lang.is_en() {
                        format!("Too many incorrect PIN attempts. Try again in {lockout_secs}s")
                    } else {
                        format!("Nhập sai mã PIN quá nhiều lần. Thử lại sau {lockout_secs} giây")
                    };
                    reg.show_toast(msg, true, cx);
                }
            });
            return;
        };

        cx.update(|cx| {
            reg.conversation.update(cx, |c, _| {
                c.pin_verify_busy = false;
            });
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            let accepted = reg.conversation.update(cx, |c, cx| {
                if c.search.trim() != q_trimmed {
                    return false;
                }
                c.clear_hidden_pin_lockout();
                c.unlocked_hidden.insert(tid.clone());
                c.search_open = false;
                c.search.clear();
                c.pin_check_query.clear();
                c.pin_matched_tids.clear();
                c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                c.search_scope = 0;
                c.search_msg_filter = None;
                c.global_msg_search_hits.clear();
                c.global_msg_search_limit = 20;
                c.global_search_seq = c.global_search_seq.wrapping_add(1);
                c.global_search_loading = false;
                cx.notify();
                true
            });
            if accepted {
                crate::actions::chat::select_thread(tid, cx);
            }
        });
    })
    .detach();
}

pub fn search_messages_global(raw_query: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let q = raw_query.trim().to_string();
    let seq = reg.conversation.update(cx, |c, cx| {
        c.global_search_seq = c.global_search_seq.wrapping_add(1);
        let seq = c.global_search_seq;
        if q.is_empty() {
            c.global_search_loading = false;
            c.global_msg_search_hits.clear();
        } else {
            c.global_search_loading = true;
        }
        cx.notify();
        seq
    });
    if q.is_empty() {
        return;
    }

    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(sleep_ms_bg(160)).await;
        let still_current = cx.update(|cx| {
            guard.is_valid(reg.session.read(cx))
                && reg.conversation.read(cx).global_search_seq == seq
        });
        if !still_current {
            return;
        }

        let q_bg = q.clone();
        let engine = Arc::clone(&reg.engine);
        let hits = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.messaging().search_messages_global(&q_bg, 80)
            })
            .await
            .unwrap_or_default()
        })
        .await
        .unwrap_or_default();

        cx.update(|cx| {
            let guard_valid = guard.is_valid(reg.session.read(cx));
            reg.conversation.update(cx, |conv, cx| {
                if apply_global_search_results_with_guard_result(guard_valid, conv, seq, hits) {
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub fn filter_messages_global(mode: Option<&'static str>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let seq = reg.conversation.update(cx, |c, cx| {
        c.global_search_seq = c.global_search_seq.wrapping_add(1);
        c.search_msg_filter = mode;
        c.global_msg_search_limit = 20;
        if mode.is_none() {
            c.global_search_loading = false;
            c.global_msg_search_hits.clear();
        } else {
            c.global_search_loading = true;
        }
        cx.notify();
        c.global_search_seq
    });

    let Some(mode_str) = mode else {
        return;
    };

    let guard = reg.session_guard(cx);
    let (own_uid, own_name) = {
        let sess = reg.session.read(cx);
        (sess.effective_uid().to_string(), sess.me.name.clone())
    };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let hits = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine
                    .messaging()
                    .filter_messages_global(mode_str, &own_uid, &own_name, 60)
            })
            .await
            .unwrap_or_default()
        })
        .await
        .unwrap_or_default();

        cx.update(|cx| {
            let guard_valid = guard.is_valid(reg.session.read(cx));
            reg.conversation.update(cx, |conv, cx| {
                if apply_global_search_results_with_guard_result(guard_valid, conv, seq, hits) {
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::SessionStore;

    fn sample_hit(id: &str) -> (String, domain::Message) {
        (
            "t1".into(),
            domain::Message {
                id: id.into(),
                text: "hello".into(),
                ..Default::default()
            },
        )
    }

    #[test]
    fn session_snapshot_guard_rejects_stale_async_search_results_after_logout_or_switch() {
        let mut session = SessionStore::new(1);
        session.logged_in = true;
        session.my_uid = "user_a".into();
        let guard = SessionSnapshotGuard::from_store(&session);

        let mut conv = ConversationStore {
            global_search_seq: 3,
            global_search_loading: true,
            ..Default::default()
        };

        // Matching session_gen, owner_uid, and seq applies results.
        assert!(apply_global_search_results_if_valid(
            &guard,
            &session,
            &mut conv,
            3,
            vec![sample_hit("m1")],
        ));
        assert!(!conv.global_search_loading);
        assert_eq!(conv.global_msg_search_hits.len(), 1);

        // Simulate logout / account switch incrementing session_gen.
        session.reset(2);
        session.logged_in = true;
        session.my_uid = "user_b".into();
        conv.global_search_seq = 4;
        conv.global_search_loading = true;

        assert!(!apply_global_search_results_if_valid(
            &guard,
            &session,
            &mut conv,
            4,
            vec![sample_hit("m_stale")],
        ));
        assert!(conv.global_search_loading);
        assert_eq!(conv.global_msg_search_hits.len(), 1);
        assert_eq!(conv.global_msg_search_hits[0].1.id, "m1");

        // Even if uid matches again, bumped session_gen must remain rejected.
        session.my_uid = "user_a".into();
        assert!(!apply_global_search_results_if_valid(
            &guard,
            &session,
            &mut conv,
            4,
            vec![sample_hit("m_stale_gen")],
        ));
        assert_eq!(conv.global_msg_search_hits[0].1.id, "m1");
    }

    #[test]
    fn global_search_seq_rejects_superseded_search_results() {
        let mut session = SessionStore::new(7);
        session.logged_in = true;
        session.my_uid = "user_a".into();
        let guard = SessionSnapshotGuard::from_store(&session);

        let mut conv = ConversationStore {
            global_search_seq: 5,
            global_search_loading: true,
            ..Default::default()
        };

        assert!(!apply_global_search_results_if_valid(
            &guard,
            &session,
            &mut conv,
            4,
            vec![sample_hit("old_query")],
        ));
        assert!(conv.global_search_loading);
        assert!(conv.global_msg_search_hits.is_empty());
    }
}
