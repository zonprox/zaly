//! Per-account media rotation persistence and rich/ZInstant/bankcard/link-preview hydration.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_content::text::bank_card::parse_bankcard_html;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat_helpers::{load_media_rot_from_disk, save_media_rot_to_disk};
use crate::runtime::spawn_bg;

pub fn hydrate_media_rot_from_disk(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Ok(acct_dir) = reg.engine.context().try_account_data_dir() else {
        return;
    };
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let Ok(Ok(rot)) = spawn_bg(async move {
            tokio::task::spawn_blocking(move || load_media_rot_from_disk(&acct_dir)).await
        })
        .await
        else {
            return;
        };
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.overlay.update(cx, |o, cx| {
                o.media_rot = rot;
                cx.notify();
            });
        });
    })
    .detach();
}

pub fn set_media_rot(key: String, deg: u32, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Ok(acct_dir) = reg.engine.context().try_account_data_dir() else {
        return;
    };
    let snapshot = reg.overlay.update(cx, |o, cx| {
        o.set_media_rot(&key, deg);
        cx.notify();
        o.media_rot.clone()
    });
    spawn_bg(async move {
        let _ =
            tokio::task::spawn_blocking(move || save_media_rot_to_disk(&acct_dir, &snapshot)).await;
    });
}

pub fn fetch_zinstant_payload(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let skip = reg.chat.update(cx, |c, _| {
        if c.zinstant_payloads.contains_key(&url) || c.zinstant_inflight.contains(&url) {
            true
        } else {
            c.zinstant_inflight.insert(url.clone());
            false
        }
    });
    if skip {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = url.clone();
        let payload = spawn_bg(async move {
            engine
                .messaging()
                .fetch_zinstant_payload(&url_bg)
                .await
                .ok()
        })
        .await
        .ok()
        .flatten();
        cx.update(|cx| {
            reg.chat.update(cx, |c, cx| {
                c.zinstant_inflight.remove(&url);
                if guard.is_valid(reg.session.read(cx)) {
                    c.cache_zinstant_payload(url, payload);
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub fn resolve_bankcard(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let skip = reg.chat.update(cx, |c, _| {
        if c.bankcards.contains_key(&url) || c.bankcards_inflight.contains(&url) {
            true
        } else {
            c.bankcards_inflight.insert(url.clone());
            false
        }
    });
    if skip {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = url.clone();
        let info = spawn_bg(async move {
            let html = engine
                .messaging()
                .fetch_zinstant_payload(&url_bg)
                .await
                .ok()?;
            parse_bankcard_html(&html, lang)
        })
        .await
        .ok()
        .flatten();

        cx.update(|cx| {
            reg.chat.update(cx, |c, cx| {
                c.bankcards_inflight.remove(&url);
                if guard.is_valid(reg.session.read(cx)) {
                    c.cache_bankcard(url, info);
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub fn resolve_hydrated_rich(key: String, rich_msg: domain::RichMessage, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || key.trim().is_empty() {
        return;
    }
    let skip = reg.chat.update(cx, |c, _| {
        if c.hydrated_rich.contains_key(&key) || c.hydrated_rich_inflight.contains(&key) {
            true
        } else {
            c.hydrated_rich_inflight.insert(key.clone());
            false
        }
    });
    if skip {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.messaging().hydrate_rich(&rich_msg).await }).await;
        cx.update(|cx| {
            reg.chat.update(cx, |c, cx| {
                c.hydrated_rich_inflight.remove(&key);
                if guard.is_valid(reg.session.read(cx)) {
                    let parsed = match res {
                        Ok(Ok(v)) => Ok(v),
                        _ => Err(()),
                    };
                    c.cache_hydrated_rich(key, parsed);
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

pub fn resolve_link_preview(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let skip = reg.chat.update(cx, |c, _| {
        if c.link_previews.contains_key(&url) || c.link_previews_inflight.contains(&url) {
            true
        } else {
            c.link_previews_inflight.insert(url.clone());
            false
        }
    });
    if skip {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = url.clone();
        let meta =
            spawn_bg(async move { engine.messaging().parse_link_preview(&url_bg).await.ok() })
                .await
                .ok()
                .flatten();
        cx.update(|cx| {
            reg.chat.update(cx, |c, cx| {
                c.link_previews_inflight.remove(&url);
                if guard.is_valid(reg.session.read(cx)) {
                    c.cache_link_preview(url, meta);
                    cx.notify();
                }
            });
        });
    })
    .detach();
}

/// Compute the stable persistence key `<msg_id>:<action_hash>` for an interactive OA button.
pub fn oa_action_key(msg_id: &str, action: &str, payload: &str, cx: &App) -> String {
    AppRegistry::get(cx)
        .engine
        .messaging()
        .oa_action_key(msg_id, action, payload)
}

/// Return `true` when the interactive OA action is currently executing in flight.
pub fn is_oa_action_in_flight(msg_id: &str, action: &str, payload: &str, cx: &App) -> bool {
    let reg = AppRegistry::get(cx);
    let key = reg
        .engine
        .messaging()
        .oa_action_key(msg_id, action, payload);
    reg.chat.read(cx).is_oa_action_in_flight(&key)
}

/// Return `true` if the interactive OA action is already known consumed in `ChatStore`,
/// seeding from encrypted local storage off the UI thread on the first miss.
pub fn is_oa_action_consumed(msg_id: &str, action: &str, payload: &str, cx: &mut App) -> bool {
    let reg = AppRegistry::cloned(cx);
    let key = reg
        .engine
        .messaging()
        .oa_action_key(msg_id, action, payload);
    if reg.chat.read(cx).is_oa_action_consumed(&key) {
        return true;
    }
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || msg_id.trim().is_empty() {
        return false;
    }
    let should_probe = reg
        .chat
        .update(cx, |c, _| c.record_oa_action_checked(key.clone()));
    if should_probe {
        let guard = reg.session_guard(cx);
        let engine = Arc::clone(&reg.engine);
        let mid = msg_id.to_string();
        let act = action.to_string();
        let pl = payload.to_string();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let consumed = spawn_bg(async move {
                tokio::task::spawn_blocking(move || {
                    engine.messaging().is_oa_action_consumed(&mid, &act, &pl)
                })
                .await
                .unwrap_or(false)
            })
            .await
            .unwrap_or(false);
            if consumed {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.chat.update(cx, |c, cx| {
                        c.mark_oa_action_consumed(key);
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }
    false
}

/// Execute an interactive ZInstant OA button action off the UI thread, guarded by `session_gen`.
pub fn execute_oa_action(
    thread_id: String,
    msg_id: String,
    action: String,
    payload: String,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let key = reg
        .engine
        .messaging()
        .oa_action_key(&msg_id, &action, &payload);
    let skip = reg.chat.update(cx, |c, cx| {
        if c.is_oa_action_consumed(&key) || !c.oa_actions_in_flight.insert(key.clone()) {
            true
        } else {
            cx.notify();
            false
        }
    });
    if skip {
        return;
    }

    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = thread_id.clone();
        let mid_bg = msg_id.clone();
        let act_bg = action.clone();
        let pl_bg = payload.clone();
        let res = spawn_bg(async move {
            engine
                .messaging()
                .execute_oa_action(&tid_bg, &mid_bg, &act_bg, &pl_bg)
                .await
        })
        .await;

        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                reg.chat.update(cx, |c, _| {
                    c.oa_actions_in_flight.remove(&key);
                });
                return;
            }
            match res {
                Ok(Ok(msg)) => {
                    reg.chat.update(cx, |c, cx| {
                        c.mark_oa_action_consumed(key);
                        cx.notify();
                    });
                    if !msg.trim().is_empty() && msg.trim() != "ok" {
                        reg.show_toast(msg, false, cx);
                    }
                }
                Ok(Err(err)) => {
                    reg.chat.update(cx, |c, cx| {
                        c.oa_actions_in_flight.remove(&key);
                        cx.notify();
                    });
                    let lang = reg.lang(cx);
                    let prefix = t(lang, "Không thể thực hiện thao tác", "Action failed");
                    reg.show_toast(format!("{prefix}: {err}"), true, cx);
                }
                Err(err) => {
                    reg.chat.update(cx, |c, cx| {
                        c.oa_actions_in_flight.remove(&key);
                        cx.notify();
                    });
                    let lang = reg.lang(cx);
                    let prefix = t(lang, "Không thể thực hiện thao tác", "Action failed");
                    reg.show_toast(format!("{prefix}: {err}"), true, cx);
                }
            }
        });
    })
    .detach();
}
