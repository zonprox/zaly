//! Contacts, friends, friend requests, and person card actions.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat::{
    load_info_now, load_notifications_now, refresh_threads_async, select_thread,
};
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::info::CachedPersonExtra;
use crate::stores::types::ActiveModal;

pub fn load_contacts_now(cx: &mut App) {
    load_contacts_inner(false, cx);
}

pub fn hydrate_aliases_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let aliases = spawn_bg(async move {
            tokio::task::spawn_blocking(move || read_aliases_from_engine(&engine))
                .await
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            sync_aliases_across_stores(&reg, aliases, cx);
        });
    })
    .detach();
}

/// Synchronize user aliases into `SocialStore`, `InfoStore` (`group_info` + cache),
/// `ConversationStore`, and `ChatStore` so group mentions, senders, and thread titles stay consistent.
pub(crate) fn sync_aliases_across_stores(
    reg: &AppRegistry,
    aliases: HashMap<String, String>,
    cx: &mut App,
) {
    let changed = reg.social.update(cx, |s, cx| {
        let ch = s.sync_aliases(aliases.clone());
        if ch {
            cx.notify();
        }
        ch
    });
    if !changed && aliases.is_empty() {
        return;
    }
    if aliases.is_empty() {
        return;
    }
    reg.info.update(cx, |info, cx| {
        let mut info_changed = false;
        for m in &mut info.group_info.members {
            if let Some(a) = aliases.get(m.uid.trim())
                && !a.trim().is_empty()
                && m.name != *a
            {
                m.name = a.clone();
                info_changed = true;
            }
        }
        for g in info.group_info_cache.values_mut() {
            for m in &mut g.members {
                if let Some(a) = aliases.get(m.uid.trim())
                    && !a.trim().is_empty()
                    && m.name != *a
                {
                    m.name = a.clone();
                    info_changed = true;
                }
            }
        }
        if info_changed {
            cx.notify();
        }
    });
    reg.conversation.update(cx, |c, cx| {
        let mut conv_changed = false;
        for th in &mut c.threads {
            if !th.group
                && !th.cloud
                && !th.oa
                && let Some(a) = aliases.get(th.id.trim())
                && !a.trim().is_empty()
                && th.name != *a
            {
                th.name = a.clone();
                conv_changed = true;
            }
        }
        if conv_changed {
            cx.notify();
        }
    });
    reg.chat.update(cx, |c, cx| {
        let mut chat_changed = false;
        for m in &mut c.messages {
            if !m.mine
                && let Some(a) = aliases.get(m.sender_uid.trim())
                && !a.trim().is_empty()
                && m.sender != *a
            {
                m.sender = a.clone();
                chat_changed = true;
            }
            if let Some(ref mut q) = m.quote
                && let Some(a) = aliases.get(q.owner_id.trim())
                && !a.trim().is_empty()
                && q.owner != *a
            {
                q.owner = a.clone();
                chat_changed = true;
            }
        }
        if chat_changed {
            cx.notify();
        }
    });
}

fn read_aliases_from_engine(engine: &zalo_engine::ZaloEngine) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = engine
        .context()
        .db
        .setting("user_aliases")
        .and_then(|s| serde_json::from_str::<HashMap<String, String>>(&s).ok())
        .unwrap_or_default();
    map.retain(|k, v| !k.trim().is_empty() && !v.trim().is_empty());
    map
}

pub fn load_contacts_force(cx: &mut App) {
    load_contacts_inner(true, cx);
}

fn load_contacts_inner(force: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let already_loading = reg.social.update(cx, |s, cx| {
        if s.friends_loading {
            return true;
        }
        s.friends_loading = true;
        cx.notify();
        false
    });
    if already_loading {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            let list_res = engine.social().friends_list_refresh(force).await;
            let aliases = tokio::task::spawn_blocking({
                let eng = Arc::clone(&engine);
                move || read_aliases_from_engine(&eng)
            })
            .await
            .unwrap_or_default();
            (list_res, aliases)
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            match res {
                Ok((Ok(list), aliases)) => {
                    if !list.is_empty() {
                        reg.conversation.update(cx, |c, cx| {
                            for th in &mut c.threads {
                                if !th.group
                                    && !th.oa
                                    && !th.cloud
                                    && let Some(f) = list.iter().find(|x| x.uid == th.id)
                                {
                                    if !f.name.trim().is_empty() && th.name != f.name {
                                        th.name = f.name.clone();
                                    }
                                    if !f.avatar.is_empty() && th.avatar != f.avatar {
                                        th.avatar = f.avatar.clone();
                                    }
                                    if f.online && th.presence != "online" {
                                        th.presence = "online".to_string();
                                    }
                                }
                            }
                            cx.notify();
                        });
                    }
                    reg.social.update(cx, |s, cx| {
                        s.friends = list;
                        s.friends_loading = false;
                        cx.notify();
                    });
                    sync_aliases_across_stores(&reg, aliases, cx);
                }
                Ok((Err(e), aliases)) => {
                    reg.social.update(cx, |s, cx| {
                        s.friends_loading = false;
                        cx.notify();
                    });
                    sync_aliases_across_stores(&reg, aliases, cx);
                    reg.show_toast(e, true, cx);
                }
                Err(e) => {
                    reg.social.update(cx, |s, cx| {
                        s.friends_loading = false;
                        cx.notify();
                    });
                    reg.show_toast(e.to_string(), true, cx);
                }
            }
        });
    })
    .detach();

    load_friend_requests_now(cx);
}

pub fn load_friend_requests_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let already_loading = reg.social.update(cx, |s, cx| {
        if s.reqs_loading {
            return true;
        }
        s.reqs_loading = true;
        cx.notify();
        false
    });
    if already_loading {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            let soc = engine.social();
            tokio::join!(soc.friend_requests_incoming(), soc.friend_requests_sent())
        })
        .await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.social.update(cx, |s, cx| {
                if let Ok((inc, sent)) = res {
                    if let Ok(list) = inc {
                        s.incoming_reqs = list;
                    }
                    if let Ok(list) = sent {
                        s.sent_reqs = list;
                    }
                }
                s.reqs_loading = false;
                cx.notify();
            });
            load_notifications_now(cx);
        });
    })
    .detach();
}

pub fn refresh_friends_silent(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let should_skip = reg.social.update(cx, |s, _| {
        if s.friends_silent_inflight {
            return true;
        }
        if s.friends_silent_last_at
            .is_some_and(|at| at.elapsed() < Duration::from_secs(10))
        {
            return true;
        }
        s.friends_silent_inflight = true;
        s.friends_silent_last_at = Some(Instant::now());
        false
    });
    if should_skip {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            let soc = engine.social();
            let friends = soc.friends_list().await;
            let (inc, sent) =
                tokio::join!(soc.friend_requests_incoming(), soc.friend_requests_sent());
            let aliases = tokio::task::spawn_blocking({
                let eng = Arc::clone(&engine);
                move || read_aliases_from_engine(&eng)
            })
            .await
            .unwrap_or_default();
            (friends, inc, sent, aliases)
        })
        .await;
        cx.update(|cx| {
            reg.social.update(cx, |s, _| {
                s.friends_silent_inflight = false;
            });
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            if let Ok((friends, inc, sent, aliases)) = res {
                if let Ok(ref list) = friends
                    && !list.is_empty()
                {
                    reg.conversation.update(cx, |c, cx| {
                        let mut changed = false;
                        for th in &mut c.threads {
                            if !th.group
                                && !th.oa
                                && !th.cloud
                                && let Some(f) = list.iter().find(|x| x.uid == th.id)
                            {
                                if !f.name.trim().is_empty() && th.name != f.name {
                                    th.name = f.name.clone();
                                    changed = true;
                                }
                                if !f.avatar.is_empty() && th.avatar != f.avatar {
                                    th.avatar = f.avatar.clone();
                                    changed = true;
                                }
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    });
                }
                reg.social.update(cx, |s, cx| {
                    if let Ok(list) = friends {
                        s.friends = list;
                    }
                    if let Ok(list) = inc {
                        s.incoming_reqs = list;
                    }
                    if let Ok(list) = sent {
                        s.sent_reqs = list;
                    }
                    cx.notify();
                });
                sync_aliases_across_stores(&reg, aliases, cx);
            }
        });
    })
    .detach();
}

pub fn accept_friend_now(uid: String, name: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let uid_bg = uid.clone();
        let res = spawn_bg(async move { engine.social().accept_friend(&uid_bg).await }).await;
        match res {
            Ok(Ok(())) => {
                let valid = cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    reg.social.update(cx, |s, cx| {
                        let accepted_avatar = s
                            .incoming_reqs
                            .iter()
                            .find(|r| r.uid == uid)
                            .map(|r| r.avatar.clone())
                            .unwrap_or_default();
                        s.incoming_reqs.retain(|r| r.uid != uid);
                        if !s.friends.iter().any(|f| f.uid == uid) {
                            s.friends.push(domain::FriendItem {
                                uid: uid.clone(),
                                name: name.clone(),
                                avatar: accepted_avatar,
                                ..Default::default()
                            });
                            s.friends.sort_by_key(|a| a.name.to_lowercase());
                        }
                        cx.notify();
                    });
                    let msg = if lang.is_en() {
                        format!("Accepted friend request from {name}")
                    } else {
                        format!("Đã đồng ý kết bạn với {name}")
                    };
                    reg.show_toast(msg, false, cx);
                    load_contacts_now(cx);
                    true
                });
                if !valid {
                    return;
                }
                refresh_threads_async(&reg, &guard, cx).await;
                let _ = spawn_bg(async move {
                    tokio::time::sleep(Duration::from_millis(700)).await;
                })
                .await;
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        refresh_friends_silent(cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn reject_friend_now(uid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let uid_bg = uid.clone();
        let res = spawn_bg(async move { engine.social().reject_friend(&uid_bg).await }).await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.social.update(cx, |s, cx| {
                        s.incoming_reqs.retain(|r| r.uid != uid);
                        cx.notify();
                    });
                    reg.show_toast(
                        t(
                            lang,
                            "Đã từ chối lời mời kết bạn",
                            "Declined friend request",
                        ),
                        false,
                        cx,
                    );
                    load_notifications_now(cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn undo_friend_req_now(uid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let uid_bg = uid.clone();
        let res = spawn_bg(async move { engine.social().undo_friend_request(&uid_bg).await }).await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.social.update(cx, |s, cx| {
                        s.sent_reqs.retain(|r| r.uid != uid);
                        cx.notify();
                    });
                    reg.show_toast(
                        t(
                            lang,
                            "Đã thu hồi lời mời kết bạn",
                            "Withdrew friend request",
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

pub const MAX_FRIEND_GREETING_CHARS: usize = 150;

/// Clamp a friend-request greeting to [`MAX_FRIEND_GREETING_CHARS`] Unicode scalar characters.
pub fn clamp_friend_greeting(msg: &str) -> String {
    let trimmed = msg.trim();
    if trimmed.chars().count() <= MAX_FRIEND_GREETING_CHARS {
        trimmed.to_string()
    } else {
        trimmed.chars().take(MAX_FRIEND_GREETING_CHARS).collect()
    }
}

pub fn send_friend_req_now(uid: String, name: String, msg: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || uid.trim().is_empty() {
        return;
    }
    let my_uid = reg.session.read(cx).effective_uid().trim().to_string();
    if !my_uid.is_empty() && uid.trim() == my_uid {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Không thể gửi lời mời kết bạn cho chính mình",
                "Cannot send a friend request to yourself",
            ),
            true,
            cx,
        );
        return;
    }
    let msg = clamp_friend_greeting(&msg);
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res =
            spawn_bg(async move { engine.social().send_friend_request(&uid, &msg).await }).await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let text = if lang.is_en() {
                    format!("Sent friend request to {name}")
                } else {
                    format!("Đã gửi lời mời kết bạn tới {name}")
                };
                toast_async_if_guard(&reg, &guard, text, false, cx);
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        load_friend_requests_now(cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

/// Send a friend request to `uid` with a greeting clamped to [`MAX_FRIEND_GREETING_CHARS`].
pub fn send_friend_request_with_greeting(uid: String, msg: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let resolved_name = match &reg.overlay.read(cx).active_modal {
        Some(ActiveModal::AddFriendGreeting {
            uid: modal_uid,
            name,
            ..
        }) if modal_uid == &uid && !name.trim().is_empty() => name.clone(),
        _ => reg
            .conversation
            .read(cx)
            .threads
            .iter()
            .find(|th| th.id == uid && !th.name.trim().is_empty())
            .map(|th| th.name.clone())
            .or_else(|| {
                reg.social
                    .read(cx)
                    .friends
                    .iter()
                    .find(|f| f.uid == uid && !f.name.trim().is_empty())
                    .map(|f| f.name.clone())
            })
            .unwrap_or_else(|| uid.clone()),
    };
    send_friend_req_now(uid, resolved_name, clamp_friend_greeting(&msg), cx);
}

pub fn remove_friend_now(uid: String, name: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let uid_bg = uid.clone();
        let res = spawn_bg(async move { engine.social().remove_friend(&uid_bg).await }).await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.social.update(cx, |s, cx| {
                        s.friends.retain(|f| f.uid != uid);
                        cx.notify();
                    });
                    let text = if lang.is_en() {
                        format!("Unfriended {name}")
                    } else {
                        format!("Đã huỷ kết bạn với {name}")
                    };
                    reg.show_toast(text, false, cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn block_friend_now(uid: String, block: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || uid.trim().is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let uid_bg = uid.clone();
        let res =
            spawn_bg(async move { engine.social().set_block_friend(&uid_bg, block).await }).await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    if !block {
                        reg.social.update(cx, |s, cx| {
                            s.blocked_users.retain(|u| u.uid != uid);
                            cx.notify();
                        });
                    }
                    let lang = reg.lang(cx);
                    let msg = if block {
                        t(lang, "Đã chặn người dùng", "User blocked")
                    } else {
                        t(lang, "Đã bỏ chặn người dùng", "User unblocked")
                    };
                    reg.show_toast(msg, false, cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn load_blocked_users_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let already_loading = reg.social.update(cx, |s, cx| {
        if s.blocked_loading {
            return true;
        }
        s.blocked_loading = true;
        cx.notify();
        false
    });
    if already_loading {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.social().blocked_list().await }).await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                reg.social.update(cx, |s, _| {
                    s.blocked_loading = false;
                });
                return;
            }
            match res {
                Ok(Ok(list)) => {
                    reg.social.update(cx, |s, cx| {
                        s.blocked_users = list;
                        s.blocked_loading = false;
                        cx.notify();
                    });
                }
                Ok(Err(e)) => {
                    reg.social.update(cx, |s, cx| {
                        s.blocked_loading = false;
                        cx.notify();
                    });
                    reg.show_toast(e, true, cx);
                }
                Err(e) => {
                    reg.social.update(cx, |s, cx| {
                        s.blocked_loading = false;
                        cx.notify();
                    });
                    reg.show_toast(e.to_string(), true, cx);
                }
            }
        });
    })
    .detach();
}

pub fn unblock_friend_now(uid: String, cx: &mut App) {
    block_friend_now(uid, false, cx);
}

pub fn block_feed_now(uid: String, block: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.social().set_block_feed(&uid, block).await }).await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let msg = if block {
                    t(lang, "Đã chặn xem Nhật ký", "Blocked from viewing Moments")
                } else {
                    t(lang, "Đã bỏ chặn xem Nhật ký", "Unblocked Moments")
                };
                toast_async_if_guard(&reg, &guard, msg, false, cx);
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn open_person_card(member: domain::GroupMember, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let uid = member.uid.clone();
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::PersonCard(member));
        cx.notify();
    });
    if !uid.is_empty() {
        ensure_person_extra(uid, cx);
    }
}

pub fn ensure_person_extra(uid: String, cx: &mut App) -> CachedPersonExtra {
    let reg = AppRegistry::cloned(cx);
    if uid.trim().is_empty()
        || !reg.logged_in(cx)
        || reg.session.read(cx).app_locked
        || !reg.conversation.read(cx).is_thread_unlocked(&uid)
    {
        return CachedPersonExtra::default();
    }
    if let Some(hit) = reg.info.read(cx).person_cache.get(&uid).cloned() {
        return hit;
    }
    let should_fetch = reg
        .info
        .update(cx, |i, _| i.person_inflight.insert(uid.clone()));
    if !should_fetch {
        return CachedPersonExtra::default();
    }

    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let uid_bg = uid.clone();
        let extra = spawn_bg(async move {
            let soc = engine.social();
            let med = engine.media();
            let (prof, media_res, groups) = tokio::join!(
                soc.user_profile(&uid_bg),
                med.thread_media(&uid_bg),
                soc.related_groups(&uid_bg),
            );
            CachedPersonExtra {
                detail: prof.ok(),
                shared_photos: media_res.unwrap_or_default().photos,
                related_gids: groups.unwrap_or_default(),
            }
        })
        .await
        .unwrap_or_default();

        cx.update(|cx| {
            reg.info.update(cx, |i, cx| {
                i.person_inflight.remove(&uid);
                if guard.is_valid(reg.session.read(cx)) {
                    i.cache_person_extra(uid, extra);
                    cx.notify();
                }
            });
        });
    })
    .detach();

    CachedPersonExtra::default()
}

pub fn open_thread_profile(tid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let found = reg
        .conversation
        .read(cx)
        .threads
        .iter()
        .find(|th| th.id == tid)
        .cloned();
    if let Some(th) = found {
        if th.group {
            select_thread(tid, cx);
            load_info_now(cx);
            reg.overlay.update(cx, |o, cx| {
                o.open_modal(ActiveModal::GroupPopup {
                    settings: false,
                    members: false,
                });
                cx.notify();
            });
            return;
        }
        if !th.oa && !th.cloud {
            open_person_card(
                domain::GroupMember {
                    uid: th.id.clone(),
                    global: th.id,
                    name: th.name,
                    avatar: th.avatar,
                    ..Default::default()
                },
                cx,
            );
            return;
        }
    }
    select_thread(tid, cx);
    reg.info.update(cx, |i, cx| {
        i.info_tab = 0;
        i.show_info = true;
        cx.notify();
    });
    load_info_now(cx);
}

pub fn resolve_voter_profiles(missing_voters: Vec<String>, cx: &mut App) {
    if missing_voters.is_empty() {
        return;
    }
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let fetched = spawn_bg(async move {
            engine
                .social()
                .resolve_user_profiles_batch(missing_voters)
                .await
        })
        .await
        .unwrap_or_default();
        if !fetched.is_empty() {
            cx.update(|cx| {
                if guard.is_valid(reg.session.read(cx)) {
                    reg.chat.update(cx, |_, cx| cx.notify());
                }
            });
        }
    })
    .detach();
}

pub fn find_user_by_phone(
    phone: String,
    on_done: impl FnOnce(Option<Result<domain::UserProfileDetail, String>>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { engine.social().find_user_by_phone(&phone).await })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| {
            let out = guard.is_valid(reg.session.read(cx)).then_some(res);
            on_done(out, cx);
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friend_greeting_enforces_150_unicode_scalar_char_limit() {
        assert_eq!(MAX_FRIEND_GREETING_CHARS, 150);
        assert_eq!(clamp_friend_greeting("  Xin chào bạn!  "), "Xin chào bạn!");

        let exact_vi = "á".repeat(150);
        let clamped_exact = clamp_friend_greeting(&exact_vi);
        assert_eq!(clamped_exact.chars().count(), 150);
        assert_eq!(clamped_exact, exact_vi);

        let over_emoji = format!("{}🎉{}", "ấ".repeat(149), "x".repeat(20));
        let clamped_over = clamp_friend_greeting(&over_emoji);
        assert_eq!(clamped_over.chars().count(), 150);
        assert!(clamped_over.ends_with('🎉'));
    }
}
