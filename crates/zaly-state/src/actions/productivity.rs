//! Productivity actions: group polls, reminders, and to-do items.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_engine::productivity::CreatePollRequest;

use crate::AppRegistry;
use crate::actions::chat::{load_chat, load_notifications_now};
use crate::actions::{lang_of, now_ms, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::types::ActiveModal;

#[derive(Clone, Debug)]
pub struct PollCreateInput {
    pub group_id: String,
    pub question: String,
    pub options: Vec<String>,
    pub allow_multi: bool,
    pub allow_add: bool,
    pub is_anonymous: bool,
}

fn active_modal_poll_id(reg: &AppRegistry, cx: &App) -> i64 {
    match &reg.overlay.read(cx).active_modal {
        Some(ActiveModal::PollDetail { modal, .. }) => modal.poll.poll_id,
        _ => 0,
    }
}

fn sync_poll_into_stores(reg: &AppRegistry, poll_id: i64, poll: domain::PollInfo, cx: &mut App) {
    let active_pid = active_modal_poll_id(reg, cx);
    reg.chat.update(cx, |c, cx| {
        c.cache_poll_info(poll_id, poll.clone(), active_pid);
        c.poll_rev = c.poll_rev.wrapping_add(1);
        cx.notify();
    });
    reg.overlay.update(cx, |o, cx| {
        if let Some(ActiveModal::PollDetail { modal, .. }) = o.active_modal.as_mut()
            && modal.poll.poll_id == poll_id
        {
            modal.poll = poll;
            cx.notify();
        }
    });
}

pub fn poll_create_now(input: PollCreateInput, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let q = input.question.trim().to_string();
    let clean_opts: Vec<String> = input
        .options
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if q.is_empty() || clean_opts.len() < 2 {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Nhập câu hỏi và ít nhất 2 lựa chọn",
                "Enter a question and at least 2 options",
            ),
            true,
            cx,
        );
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let gid_bg = input.group_id.clone();
        let res = spawn_bg(async move {
            engine
                .productivity()
                .poll_create(CreatePollRequest {
                    group_id: gid_bg,
                    question: q,
                    options: clean_opts,
                    allow_multi: input.allow_multi,
                    allow_add: input.allow_add,
                    hide_preview: false,
                    is_anonymous: input.is_anonymous,
                    expired_time: 0,
                })
                .await
        })
        .await;
        match res {
            Ok(Ok(_)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.overlay.update(cx, |o, cx| {
                        o.poll_copy_detail.clear();
                        if matches!(o.active_modal, Some(ActiveModal::PollCreate { .. })) {
                            o.close_modal();
                        }
                        cx.notify();
                    });
                    reg.chat.update(cx, |c, cx| {
                        c.poll_rev = c.poll_rev.wrapping_add(1);
                        cx.notify();
                    });
                    reg.show_toast(
                        t(
                            lang,
                            "Đã tạo bình chọn mới trong nhóm",
                            "Created new group poll",
                        ),
                        false,
                        cx,
                    );
                    load_chat(input.group_id, cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn poll_copy_new(poll: domain::PollInfo, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let pid = poll.poll_id;
    let initial = if pid > 0 {
        reg.chat
            .read(cx)
            .poll_cache
            .get(&pid)
            .cloned()
            .unwrap_or(poll)
    } else {
        poll
    };
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::PollCreate {
            prefill: Some(initial),
        });
        cx.notify();
    });
    if pid <= 0 {
        return;
    }
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Ok(fresh)) =
            spawn_bg(async move { engine.productivity().poll_detail(pid).await }).await
            && !fresh.options.is_empty()
        {
            cx.update(|cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                let active_pid = active_modal_poll_id(&reg, cx);
                reg.chat.update(cx, |c, cx| {
                    c.cache_poll_info(pid, fresh.clone(), active_pid);
                    cx.notify();
                });
                reg.overlay.update(cx, |o, cx| {
                    if let Some(ActiveModal::PollCreate { prefill }) = o.active_modal.as_mut() {
                        *prefill = Some(fresh);
                        cx.notify();
                    }
                });
            });
        }
    })
    .detach();
}

pub fn open_poll_detail(mut state: domain::PollModalState, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let pid = state.poll.poll_id;
    let guard = reg.session_guard(cx);

    if pid > 0 {
        let cached = reg.chat.read(cx).poll_cache.get(&pid).cloned();
        if let Some(cached) = cached {
            if cached.options.len() >= state.poll.options.len() {
                state.poll = cached;
            }
        } else {
            let poll_clone = state.poll.clone();
            reg.chat.update(cx, |c, _| {
                c.cache_poll_info(pid, poll_clone, pid);
            });
        }
    }
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::PollDetail {
            modal: Box::new(state),
            edit: false,
        });
        cx.notify();
    });

    let tid_now = reg.conversation.read(cx).active.clone().unwrap_or_default();
    let is_group = reg.logged_in(cx)
        && !tid_now.is_empty()
        && reg
            .conversation
            .read(cx)
            .threads
            .iter()
            .any(|th| th.id == tid_now && th.group);
    let need_group_info = {
        let info = reg.info.read(cx);
        is_group && (info.group_info.members.is_empty() || info.group_info.id != tid_now)
    };
    if need_group_info {
        let reg_g = reg.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let engine = Arc::clone(&reg_g.engine);
            let tid_bg = tid_now.clone();
            if let Ok(g) = spawn_bg(async move { engine.social().group_info(&tid_bg).await }).await
                && (!g.id.is_empty() || !g.members.is_empty() || g.total > 0)
            {
                cx.update(|cx| {
                    if !guard.is_valid(reg_g.session.read(cx)) {
                        return;
                    }
                    let active_tid = reg_g.conversation.read(cx).active.clone();
                    reg_g.info.update(cx, |i, cx| {
                        i.cache_group_info(tid_now.clone(), g.clone(), active_tid.as_deref());
                        if active_tid.as_deref() == Some(tid_now.as_str()) {
                            i.set_group_info(g);
                            cx.notify();
                        }
                    });
                });
            }
        })
        .detach();
    }

    if pid > 0 {
        poll_refresh_cache(pid, cx);
    }
}

pub fn poll_refresh_cache(poll_id: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || poll_id <= 0 {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Ok(fresh)) =
            spawn_bg(async move { engine.productivity().poll_detail(poll_id).await }).await
        {
            cx.update(|cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                let changed = reg.chat.read(cx).poll_cache.get(&poll_id) != Some(&fresh);
                let active_pid = active_modal_poll_id(&reg, cx);
                reg.chat.update(cx, |c, cx| {
                    c.cache_poll_info(poll_id, fresh.clone(), active_pid);
                    if changed {
                        c.poll_rev = c.poll_rev.wrapping_add(1);
                    }
                    cx.notify();
                });
                reg.overlay.update(cx, |o, cx| {
                    if let Some(ActiveModal::PollDetail { modal, .. }) = o.active_modal.as_mut()
                        && modal.poll.poll_id == poll_id
                    {
                        modal.poll = fresh;
                        cx.notify();
                    }
                });
            });
        }
    })
    .detach();
}

pub fn poll_vote_now(poll_id: i64, option_ids: Vec<i64>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || poll_id <= 0 {
        return;
    }
    let guard = reg.session_guard(cx);
    let current = match &reg.overlay.read(cx).active_modal {
        Some(ActiveModal::PollDetail { modal, .. }) if modal.poll.poll_id == poll_id => {
            Some(modal.poll.clone())
        }
        _ => reg.chat.read(cx).poll_cache.get(&poll_id).cloned(),
    };
    if let Some(ref cur) = current {
        let mut next = cur.clone();
        zalo_engine::productivity::poll_apply_vote(&mut next, &option_ids);
        sync_poll_into_stores(&reg, poll_id, next, cx);
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            match engine.productivity().poll_vote(poll_id, &option_ids).await {
                Ok(Some(updated)) => Ok(Some(updated)),
                Ok(None) => Ok(engine.productivity().poll_detail(poll_id).await.ok()),
                Err(e) => Err(e),
            }
        })
        .await;
        match res {
            Ok(Ok(Some(updated))) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        sync_poll_into_stores(&reg, poll_id, updated, cx);
                    }
                });
            }
            Ok(Ok(None)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.chat.update(cx, |c, cx| {
                            c.poll_rev = c.poll_rev.wrapping_add(1);
                            cx.notify();
                        });
                    }
                });
            }
            Ok(Err(err)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    if let Some(prev) = current {
                        sync_poll_into_stores(&reg, poll_id, prev, cx);
                    } else {
                        reg.chat.update(cx, |c, cx| {
                            c.poll_rev = c.poll_rev.wrapping_add(1);
                            cx.notify();
                        });
                    }
                    reg.show_toast(err, true, cx);
                });
            }
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn poll_add_option_now(poll_id: i64, text: String, voted_ids: Vec<i64>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let trimmed = text.trim().to_string();
    if !reg.logged_in(cx) || poll_id <= 0 || trimmed.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);
    let current = match &reg.overlay.read(cx).active_modal {
        Some(ActiveModal::PollDetail { modal, .. }) if modal.poll.poll_id == poll_id => {
            Some(modal.poll.clone())
        }
        _ => reg.chat.read(cx).poll_cache.get(&poll_id).cloned(),
    };
    if let Some(ref cur) = current {
        let mut next = cur.clone();
        next.options.push(domain::PollOption {
            id: -1,
            content: trimmed.clone(),
            votes: 0,
            voted: false,
            voters: Vec::new(),
        });
        sync_poll_into_stores(&reg, poll_id, next, cx);
    }

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            match engine
                .productivity()
                .poll_add_option(poll_id, &[trimmed], &voted_ids)
                .await
            {
                Ok(Some(updated)) => Ok(Some(updated)),
                Ok(None) => Ok(engine.productivity().poll_detail(poll_id).await.ok()),
                Err(e) => Err(e),
            }
        })
        .await;
        match res {
            Ok(Ok(Some(updated))) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        sync_poll_into_stores(&reg, poll_id, updated, cx);
                    }
                });
            }
            Ok(Ok(None)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.chat.update(cx, |c, cx| {
                            c.poll_rev = c.poll_rev.wrapping_add(1);
                            cx.notify();
                        });
                    }
                });
            }
            Ok(Err(err)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    if let Some(prev) = current {
                        sync_poll_into_stores(&reg, poll_id, prev, cx);
                    }
                    reg.show_toast(err, true, cx);
                });
            }
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn poll_lock_now(poll_id: i64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || poll_id <= 0 {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.productivity().poll_lock(poll_id).await }).await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.chat.update(cx, |c, cx| {
                        if let Some(cached) = c.poll_cache.get_mut(&poll_id) {
                            cached.closed = true;
                        }
                        c.poll_rev = c.poll_rev.wrapping_add(1);
                        cx.notify();
                    });
                    reg.overlay.update(cx, |o, cx| {
                        if matches!(
                            o.active_modal,
                            Some(ActiveModal::PollDetail { ref modal, .. })
                                if modal.poll.poll_id == poll_id
                        ) {
                            o.close_modal();
                        }
                        cx.notify();
                    });
                    reg.show_toast(t(lang, "Đã khoá bình chọn", "Poll closed"), false, cx);
                });
            }
            Ok(Err(err)) => toast_async_if_guard(&reg, &guard, err, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn reminder_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let (title, delay_mins) = {
        let i = reg.info.read(cx);
        (
            i.reminder_title.trim().to_string(),
            i.reminder_delay_mins.max(1),
        )
    };
    if title.is_empty() {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(lang, "Nhập nội dung nhắc hẹn", "Enter reminder content"),
            true,
            cx,
        );
        return;
    }
    let guard = reg.session_guard(cx);
    let start_ms = now_ms() + delay_mins * 60_000;

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            engine
                .productivity()
                .reminder_create_at(&tid_bg, &title, start_ms, "⏰")
                .await?;
            Ok::<Vec<domain::Reminder>, String>(engine.productivity().reminders(&tid_bg).await)
        })
        .await;
        match res {
            Ok(Ok(list)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    let active_tid = reg.conversation.read(cx).active.clone();
                    reg.info.update(cx, |i, cx| {
                        i.reminder_title.clear();
                        if active_tid.as_deref() == Some(tid.as_str()) {
                            i.reminders = list;
                        }
                        cx.notify();
                    });
                    reg.show_toast(t(lang, "Đã tạo nhắc hẹn", "Reminder created"), false, cx);
                    load_notifications_now(cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn reminder_remove_now(rid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            engine.productivity().reminder_remove(&tid_bg, &rid).await?;
            Ok::<Vec<domain::Reminder>, String>(engine.productivity().reminders(&tid_bg).await)
        })
        .await;
        match res {
            Ok(Ok(list)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    let active_tid = reg.conversation.read(cx).active.clone();
                    reg.info.update(cx, |i, cx| {
                        if active_tid.as_deref() == Some(tid.as_str()) {
                            i.reminders = list;
                        }
                        cx.notify();
                    });
                    reg.show_toast(t(lang, "Đã xoá nhắc hẹn", "Reminder deleted"), false, cx);
                    load_notifications_now(cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn load_todos_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let already_loading = reg.info.update(cx, |i, cx| {
        if i.todo_loading {
            return true;
        }
        i.todo_loading = true;
        cx.notify();
        false
    });
    if already_loading {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.productivity().todo_list().await }).await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let lang = reg.lang(cx);
            let mut err_toast: Option<String> = None;
            reg.info.update(cx, |i, cx| {
                match res {
                    Ok(Ok(list)) => i.todos = list,
                    Ok(Err(e)) if e.contains("-69") => i.todos.clear(),
                    Ok(Err(e)) => {
                        err_toast = Some(format!(
                            "{}: {e}",
                            t(lang, "Tải giao việc", "Load tasks failed")
                        ));
                    }
                    Err(e) => err_toast = Some(e.to_string()),
                }
                i.todo_loading = false;
                cx.notify();
            });
            if let Some(msg) = err_toast {
                reg.show_toast(msg, true, cx);
            }
        });
    })
    .detach();
}

pub fn todo_create_now(content: String, tid: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let content = content.trim().to_string();
    if content.is_empty() {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(lang, "Nhập nội dung công việc", "Enter task content"),
            true,
            cx,
        );
        return;
    }
    let guard = reg.session_guard(cx);
    let me = reg.session.read(cx).effective_uid().to_string();
    let assignees = if me.is_empty() { vec![] } else { vec![me] };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            engine
                .productivity()
                .todo_create(&content, &assignees, 0, tid.as_deref())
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
                    reg.info.update(cx, |i, cx| {
                        i.todo_draft.clear();
                        cx.notify();
                    });
                    reg.show_toast(t(lang, "Đã giao việc mới", "Task created"), false, cx);
                    load_todos_now(cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn todo_toggle_now(id: String, done: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    reg.info.update(cx, |i, cx| {
        if let Some(item) = i.todos.iter_mut().find(|x| x.id == id) {
            item.done = done;
        }
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res =
            spawn_bg(async move { engine.productivity().todo_set_done(&id, done).await }).await;
        if let Ok(Err(e)) = res {
            toast_async_if_guard(&reg, &guard, e, true, cx);
            cx.update(|cx| {
                if guard.is_valid(reg.session.read(cx)) {
                    load_todos_now(cx);
                }
            });
        }
    })
    .detach();
}

pub fn todo_delete_now(id: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    reg.info.update(cx, |i, cx| {
        i.todos.retain(|x| x.id != id);
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.productivity().todo_delete(&id).await }).await;
        if !cx.update(|cx| guard.is_valid(reg.session.read(cx))) {
            return;
        }
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã xoá công việc", "Task deleted"),
                    false,
                    cx,
                );
            }
            Ok(Err(e)) => {
                toast_async_if_guard(&reg, &guard, e, true, cx);
                cx.update(load_todos_now);
            }
            Err(e) => {
                toast_async_if_guard(&reg, &guard, e.to_string(), true, cx);
                cx.update(load_todos_now);
            }
        }
    })
    .detach();
}

pub fn todo_from_msg(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(m) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    let content: String = if m.text.trim().is_empty() {
        zalo_engine::messaging::preview_text_of(&m)
    } else {
        m.text.chars().take(180).collect()
    };
    let tid = reg.conversation.read(cx).active.clone();
    todo_create_now(content, tid, cx);
}

pub fn hydrate_board_polls(need_hyd: Vec<i64>, cx: &mut App) {
    if need_hyd.is_empty() {
        return;
    }
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let fresh_list = spawn_bg(async move {
            let mut out = Vec::new();
            for pid in need_hyd.into_iter().take(12) {
                if let Ok(fresh) = engine.productivity().poll_detail(pid).await {
                    out.push((pid, fresh));
                }
            }
            out
        })
        .await
        .unwrap_or_default();

        if fresh_list.is_empty() {
            return;
        }
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let active_poll_id = match &reg.overlay.read(cx).active_modal {
                Some(ActiveModal::PollDetail { modal, .. }) => modal.poll.poll_id,
                _ => 0,
            };
            reg.chat.update(cx, |c, cx| {
                for (pid, p) in fresh_list {
                    c.cache_poll_info(pid, p, active_poll_id);
                }
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn load_poll_events(active_tid: String, poll_id: i64, poll_rev: u64, cx: &mut App) {
    if poll_id <= 0 || active_tid.is_empty() {
        return;
    }
    let key = (active_tid.clone(), poll_id, poll_rev);
    let reg = AppRegistry::cloned(cx);
    let seq = {
        let ov = reg.overlay.read(cx);
        if ov.poll_events_key == key {
            return;
        }
        reg.overlay.update(cx, |o, _| {
            o.poll_events_key = key.clone();
            o.poll_events_seq = o.poll_events_seq.wrapping_add(1);
            o.poll_events_seq
        })
    };
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let events = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine
                    .productivity()
                    .poll_events_for_thread(&active_tid, poll_id, 6)
            })
            .await
            .unwrap_or_default()
        })
        .await
        .unwrap_or_default();

        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.overlay.update(cx, |o, cx| {
                if o.poll_events_seq == seq && o.poll_events_key == key {
                    o.poll_events_cache = events;
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub fn load_poll_profiles(poll_id: i64, mut missing_uids: Vec<String>, cx: &mut App) {
    if missing_uids.is_empty() {
        return;
    }
    missing_uids.sort();
    missing_uids.dedup();
    let pkey = format!("{poll_id}:{}", missing_uids.join(","));

    let reg = AppRegistry::cloned(cx);
    let seq = {
        let ov = reg.overlay.read(cx);
        if ov.poll_profile_fetch_key == pkey {
            return;
        }
        reg.overlay.update(cx, |o, _| {
            o.poll_profile_fetch_key = pkey.clone();
            o.poll_profiles_seq = o.poll_profiles_seq.wrapping_add(1);
            o.poll_profiles_seq
        })
    };
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let fetched = spawn_bg(async move {
            engine
                .social()
                .resolve_user_profiles_batch(missing_uids)
                .await
        })
        .await
        .unwrap_or_default();

        if fetched.is_empty() {
            return;
        }
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.overlay.update(cx, |o, cx| {
                if o.poll_profiles_seq != seq {
                    return;
                }
                let mut changed = false;
                for (k, v) in fetched {
                    if o.poll_resolved_profiles.get(&k) != Some(&v)
                        && o.cache_poll_resolved_profile(k, v)
                    {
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
