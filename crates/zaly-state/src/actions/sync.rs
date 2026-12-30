//! Sync-v2 message history synchronization actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;

use crate::AppRegistry;
use crate::actions::chat_helpers::sync_summary;
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::spawn_bg;

pub fn sync_check(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.sync().status() }).await;
        match res {
            Ok(Ok(info)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    let msg = sync_summary(lang, &info);
                    reg.conversation.update(cx, |c, cx| {
                        c.sync_msg = msg;
                        c.sync_progress = info;
                        cx.notify();
                    });
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn sync_start_now(cx: &mut App) {
    sync_start_inner(false, cx);
}

pub fn sync_start_full_now(cx: &mut App) {
    sync_start_inner(true, cx);
}

fn sync_start_inner(full: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);

    reg.conversation.update(cx, |c, cx| {
        c.sync_progress.running = true;
        c.sync_progress.error = None;
        c.sync_msg = if full {
            t(
                lang,
                "Đang bắt đầu đồng bộ toàn bộ lịch sử…",
                "Starting full history sync…",
            )
            .to_string()
        } else {
            t(lang, "Đang bắt đầu đồng bộ…", "Starting sync…").to_string()
        };
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            if full {
                engine.sync().start_full().await
            } else {
                engine.sync().start().await
            }
        })
        .await;
        match res {
            Ok(Ok(info)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    let msg = sync_summary(lang, &info);
                    reg.conversation.update(cx, |c, cx| {
                        c.sync_msg = msg;
                        c.sync_progress = info;
                        cx.notify();
                    });
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn sync_cancel_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.sync().cancel().await }).await;
        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.conversation.update(cx, |c, cx| {
                        c.sync_progress.running = false;
                        c.sync_msg = t(lang, "Đã huỷ đồng bộ", "Sync cancelled").to_string();
                        cx.notify();
                    });
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}
