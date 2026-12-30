//! Authentication, QR login, boot session restoration, logout, and own profile actions.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::{SessionSnapshotGuard, spawn_bg};
use crate::stores::types::AppEvent;

pub fn boot_session(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let sess_gen = reg.session.read(cx).session_gen;

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let plat = Arc::clone(&reg.platform);
        let res = spawn_bg(async move {
            let status = engine.session().session_status().await;
            let eng_accts = Arc::clone(&engine);
            let accounts_fut = tokio::task::spawn_blocking(move || eng_accts.registered_accounts());
            let (lock_state, acct_settings) = if status.logged_in {
                let uid_bg = status.uid.clone();
                let eng_blk = Arc::clone(&engine);
                tokio::task::spawn_blocking(move || {
                    let lock = eng_blk.session().app_lock_state();
                    let settings = plat.set_active_account(uid_bg.as_deref());
                    (Some(lock), Some(settings))
                })
                .await
                .unwrap_or((None, None))
            } else {
                (None, None)
            };
            let accounts = accounts_fut.await.unwrap_or_default();
            (status, lock_state, acct_settings, accounts)
        })
        .await;

        let valid_pre_login = cx.update(|cx| {
            let s = reg.session.read(cx);
            !s.logged_in && s.session_gen == sess_gen
        });
        if !valid_pre_login {
            return;
        }

        match res {
            Ok((status, lock_state, acct_settings, accounts)) if status.logged_in => {
                let uid = status.uid.unwrap_or_default();
                let (configured, persisted_locked, failed_attempts, lockout_rem_secs) =
                    lock_state.unwrap_or((false, false, 0, 0));
                cx.update(|cx| {
                    let still_pre_login = {
                        let s = reg.session.read(cx);
                        !s.logged_in && s.session_gen == sess_gen
                    };
                    if !still_pre_login {
                        return;
                    }
                    reg.set_cached_accounts(accounts, cx);
                    if let Some(settings) = acct_settings {
                        let _ = reg.apply_loaded_shell_settings(settings, cx);
                    } else {
                        reg.switch_account_shell_settings_async(Some(uid.clone()), cx);
                    }
                    reg.session.update(cx, |s, cx| {
                        if s.logged_in || s.session_gen != sess_gen {
                            return;
                        }
                        s.logged_in = true;
                        s.my_uid = uid.clone();
                        s.account = format!("uid {uid}");
                        s.qr_busy = false;
                        s.qr_image = None;
                        s.qr_err = false;
                        s.qr_msg.clear();
                        s.app_lock_configured = configured;
                        s.app_locked = configured && persisted_locked;
                        if configured {
                            s.app_lock_failed_attempts = failed_attempts;
                            if lockout_rem_secs > 0 {
                                s.app_lock_locked_until =
                                    Some(Instant::now() + Duration::from_secs(lockout_rem_secs));
                            }
                        } else {
                            s.clear_passcode_lockout();
                        }
                        cx.emit(AppEvent::LoggedInChanged(true));
                        cx.notify();
                    });
                    if configured && persisted_locked {
                        reg.clipboard.clear();
                        reg.platform.close_incoming_call_notification();
                        crate::event_pump::emit_call_windows(&reg, cx);
                    }
                    reg.sync_tray_accounts(cx);
                    if !(configured && persisted_locked) {
                        reg.flush_pending_invite_link(cx);
                    }
                    crate::actions::media::hydrate_media_rot_from_disk(cx);
                    crate::actions::media::hydrate_saved_albums(cx);
                    crate::actions::chat::hydrate_threads_local_instant(cx);
                    crate::actions::chat::load_threads(cx);
                    load_me(cx);
                    crate::actions::picker::load_emoji(cx);
                    crate::actions::social::hydrate_aliases_now(cx);
                    crate::actions::social::load_contacts_now(cx);
                    crate::actions::chat::load_notifications_now(cx);
                });
            }
            Ok((_, _, _, accounts)) => {
                cx.update(|cx| {
                    reg.set_cached_accounts(accounts, cx);
                    start_qr(cx);
                });
            }
            Err(err) => {
                reg.session.update(cx, |s, cx| {
                    if s.logged_in || s.session_gen != sess_gen {
                        return;
                    }
                    s.qr_err = true;
                    s.qr_msg = err.to_string();
                    cx.notify();
                });
            }
        }
    })
    .detach();
}

pub fn start_qr(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if reg.session.read(cx).qr_busy {
        return;
    }
    let lang = reg.lang(cx);
    let sess_gen = reg.session.update(cx, |s, cx| {
        s.qr_busy = true;
        s.qr_err = false;
        s.qr_image = None;
        s.qr_name.clear();
        s.qr_avatar.clear();
        s.qr_msg = t(lang, "Đang tạo mã QR…", "Generating QR code…").to_string();
        cx.notify();
        s.session_gen
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res =
            spawn_bg(async move { engine.session().qr_start().await.map(|info| info.qr_image) })
                .await;
        let lang = lang_of(&reg, cx);
        reg.session.update(cx, |s, cx| {
            if s.logged_in || s.session_gen != sess_gen {
                s.qr_busy = false;
                return;
            }
            match res {
                Ok(Ok(img)) => {
                    s.qr_image = Some(img);
                    s.qr_msg = t(
                        lang,
                        "Quét mã bằng Zalo trên điện thoại",
                        "Scan the QR code with Zalo on your phone",
                    )
                    .to_string();
                }
                Ok(Err(e)) => {
                    s.qr_err = true;
                    s.qr_msg = e;
                }
                Err(e) => {
                    s.qr_err = true;
                    s.qr_msg = e.to_string();
                }
            }
            s.qr_busy = false;
            cx.notify();
        });
    })
    .detach();
}

pub fn cancel_qr(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let sess_gen = reg.session.read(cx).session_gen;

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let _ = spawn_bg(async move { engine.session().qr_cancel().await }).await;
        let lang = lang_of(&reg, cx);
        reg.session.update(cx, |s, cx| {
            if s.logged_in || s.session_gen != sess_gen {
                return;
            }
            s.qr_image = None;
            s.qr_msg = t(lang, "Đã huỷ đăng nhập", "Login cancelled").to_string();
            cx.notify();
        });
    })
    .detach();
}

pub fn reset_session(cx: &mut App) {
    crate::reset_session_stores(cx);
}

pub fn logout_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    crate::actions::chat_draft::flush_thread_draft_now(cx);
    let wipe = reg.session.update(cx, |s, cx| {
        s.logout_confirm = false;
        cx.notify();
        s.logout_wipe
    });
    reg.overlay.update(cx, |o, cx| {
        if matches!(
            o.active_modal,
            Some(crate::stores::types::ActiveModal::LogoutConfirm)
        ) {
            o.active_modal = None;
            cx.notify();
        }
    });

    crate::actions::media::stop_voice_playback(cx);
    reg.platform.close_incoming_call_notification();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.session().logout(wipe).await }).await;
        let lang = lang_of(&reg, cx);
        let err_msg = match res {
            Ok(Ok(())) => None,
            Ok(Err(e)) => Some(e),
            Err(e) => Some(e.to_string()),
        };
        cx.update(|cx| {
            reset_session(cx);
            if let Some(msg) = err_msg {
                reg.show_toast(msg, true, cx);
            } else {
                reg.show_toast(t(lang, "Đã đăng xuất", "Logged out"), false, cx);
            }
            start_qr(cx);
        });
    })
    .detach();
}

/// Fetch own profile (`me-v2`) for accurate display name and rail avatar.
pub fn load_me(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let eng_bg = Arc::clone(&engine);
        if let Ok(me) = spawn_bg(async move {
            let me = eng_bg.social().own_profile().await;
            if !me.uid.trim().is_empty() {
                let uid_m = me.uid.clone();
                let name_m = me.name.clone();
                let av_m = me.avatar.clone();
                let eng_upd = Arc::clone(&eng_bg);
                let _ = tokio::task::spawn_blocking(move || {
                    eng_upd
                        .session()
                        .update_account_profile(&uid_m, &name_m, &av_m);
                })
                .await;
            }
            me
        })
        .await
        {
            cx.update(|cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                reg.session.update(cx, |s, cx| {
                    if !me.uid.is_empty() && s.my_uid.is_empty() {
                        s.my_uid = me.uid.clone();
                    }
                    s.me = me;
                    cx.notify();
                });
                reg.sync_tray_accounts(cx);
            });
        }
    })
    .detach();
}

pub fn update_own_profile_now(name: String, gender: i64, dob: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let guard: SessionSnapshotGuard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            engine
                .social()
                .update_own_profile(&name, gender, &dob)
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã cập nhật hồ sơ cá nhân", "Profile updated"),
                    false,
                    cx,
                );
                cx.update(load_me);
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn upload_own_avatar_now(path: String, zoom: f32, off_x: f32, off_y: f32, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            engine
                .social()
                .upload_profile_avatar(&path, zoom, off_x, off_y)
                .await?;
            Ok::<domain::MeProfile, String>(engine.social().own_profile().await)
        })
        .await;
        match res {
            Ok(Ok(fresh)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.session.update(cx, |s, cx| {
                        if !fresh.uid.is_empty() || !fresh.avatar.is_empty() {
                            s.me = fresh;
                        }
                        cx.notify();
                    });
                    reg.show_toast(
                        t(lang, "Đã cập nhật ảnh đại diện", "Profile photo updated"),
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
