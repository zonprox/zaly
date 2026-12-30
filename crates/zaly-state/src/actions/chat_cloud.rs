//! Direct navigation to My Documents (`send2me_id`) with async discovery fallback.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;

use crate::AppRegistry;
use crate::actions::chat_helpers::sync_thread_preview;
use crate::actions::{lang_of, sanitize_toast_message};
use crate::runtime::spawn_bg;
use crate::stores::types::MainTab;

fn show_hidden_pin_locked_toast(reg: &AppRegistry, cx: &mut App) {
    let lang = reg.lang(cx);
    reg.show_toast(
        t(
            lang,
            "Cuộc trò chuyện đang bị ẩn — hãy nhập mã PIN trong ô tìm kiếm để mở khoá",
            "This conversation is hidden — enter its PIN in search to unlock",
        ),
        false,
        cx,
    );
}

fn open_verified_unlocked_cloud_thread(reg: &AppRegistry, tid: String, cx: &mut App) {
    reg.conversation.update(cx, |c, cx| {
        c.ensure_cloud_thread_present(&tid);
        c.stranger_filter = false;
        cx.notify();
    });
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.rail_tab = MainTab::Messages;
        o.compact_sidebar_open = false;
        o.dock_peek_open = false;
        cx.notify();
    });
    super::chat::select_thread(tid, cx);
}

fn open_resolved_cloud_thread(reg: &AppRegistry, tid: String, cx: &mut App) {
    let tid = tid.trim().to_string();
    if tid.is_empty() || tid == "0" {
        return;
    }
    let (in_memory, unlocked, is_locked_in_mem) = {
        let conv = reg.conversation.read(cx);
        let unlocked = conv.unlocked_hidden.contains(&tid);
        let found = conv.threads.iter().find(|th| th.id == tid);
        let locked = !unlocked && found.is_some_and(|th| th.pin_protected);
        (found.is_some(), unlocked, locked)
    };
    if is_locked_in_mem {
        show_hidden_pin_locked_toast(reg, cx);
        return;
    }
    if in_memory || unlocked {
        open_verified_unlocked_cloud_thread(reg, tid, cx);
        return;
    }

    // Thread list has not hydrated `tid` yet: verify SQLite PIN status off the UI thread
    // (fail closed on lock or DB error) before inserting/opening a placeholder Cloud row.
    let reg_bg = reg.clone();
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg_bg.engine);
        let tid_check = tid.clone();
        let db_locked = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                match engine
                    .context()
                    .db
                    .verify_conversation_pin_status(&tid_check)
                {
                    Ok(None) => false,
                    Ok(Some(_)) | Err(_) => true,
                }
            })
            .await
            .unwrap_or(true)
        })
        .await
        .unwrap_or(true);

        cx.update(|cx| {
            let s = reg_bg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            let still_unlocked = reg_bg.conversation.read(cx).unlocked_hidden.contains(&tid);
            if db_locked && !still_unlocked {
                show_hidden_pin_locked_toast(&reg_bg, cx);
                return;
            }
            open_verified_unlocked_cloud_thread(&reg_bg, tid, cx);
        });
    })
    .detach();
}

/// Open the active account's My Documents conversation directly.
///
/// If the conversation ID is not yet cached locally, refreshes threads and discovers the
/// authoritative ID asynchronously, then opens it automatically instead of leaving the
/// user stranded on the message list.
pub fn open_cloud_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if let Some(tid) = reg.resolve_cloud_id(cx) {
        open_resolved_cloud_thread(&reg, tid, cx);
        return;
    }

    let already_busy = reg.conversation.update(cx, |c, _| {
        if c.cloud_open_busy {
            true
        } else {
            c.cloud_open_busy = true;
            false
        }
    });
    if already_busy {
        return;
    }

    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        // Fast path: check local DB / cached getfriends for the authoritative My Documents ID
        // before triggering a full threads refresh.
        let engine_fast = Arc::clone(&reg.engine);
        if let Ok(Ok(Some(tid))) =
            spawn_bg(async move { engine_fast.messaging().resolve_cloud_id_fast().await }).await
        {
            cx.update(|cx| {
                reg.conversation.update(cx, |c, _| {
                    c.cloud_open_busy = false;
                });
                let s = reg.session.read(cx);
                if guard.is_valid(s) && !s.app_locked {
                    open_resolved_cloud_thread(&reg, tid, cx);
                }
            });
            return;
        }

        let engine_threads = Arc::clone(&reg.engine);
        let threads_res = spawn_bg(async move { engine_threads.messaging().threads().await }).await;

        let resolved_after_threads = cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                reg.conversation.update(cx, |c, _| {
                    c.cloud_open_busy = false;
                });
                return Some(None);
            }
            if let Ok(Ok(mut threads)) = threads_res {
                let active = reg.conversation.read(cx).active.clone();
                let cur_msgs = reg.chat.read(cx).messages.clone();
                if let Some(ref tid) = active {
                    sync_thread_preview(&mut threads, tid, &cur_msgs);
                }
                reg.conversation.update(cx, |c, cx| {
                    c.threads = threads;
                    cx.notify();
                });
                reg.sync_unread_badge(cx);
            }
            reg.resolve_cloud_id(cx).map(Some)
        });

        match resolved_after_threads {
            Some(Some(tid)) => {
                cx.update(|cx| {
                    reg.conversation.update(cx, |c, _| {
                        c.cloud_open_busy = false;
                    });
                    let s = reg.session.read(cx);
                    if guard.is_valid(s) && !s.app_locked {
                        open_resolved_cloud_thread(&reg, tid, cx);
                    }
                });
                return;
            }
            Some(None) => return,
            None => {}
        }

        let engine_cloud = Arc::clone(&reg.engine);
        let resolve_res =
            spawn_bg(async move { engine_cloud.messaging().resolve_cloud_id_for_open().await })
                .await;
        let lang = lang_of(&reg, cx);

        cx.update(|cx| {
            reg.conversation.update(cx, |c, _| {
                c.cloud_open_busy = false;
            });
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            match resolve_res {
                Ok(Ok(tid)) => open_resolved_cloud_thread(&reg, tid, cx),
                Ok(Err(err)) => {
                    let clean = sanitize_toast_message(&err, true, lang);
                    let msg = if clean.is_empty() {
                        t(
                            lang,
                            "Không tìm thấy cuộc trò chuyện My Documents",
                            "My Documents conversation not found",
                        )
                        .to_string()
                    } else {
                        clean
                    };
                    reg.show_toast(msg, true, cx);
                }
                Err(err) => {
                    reg.show_toast(err.to_string(), true, cx);
                }
            }
        });
    })
    .detach();
}
