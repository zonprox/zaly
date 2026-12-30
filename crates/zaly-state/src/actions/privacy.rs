//! Anti-peek screen privacy and Zalo-style screen-lock actions updating
//! [`crate::SettingsStore`], [`crate::SessionStore`], and SQLCipher-backed passcode storage.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::App;
use zalo_domain::i18n::t;
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch};
use zalo_engine::session::is_valid_app_lock_pin;

use crate::event_pump::emit_call_windows;
use crate::runtime::spawn_session_task;
use crate::stores::session::MAX_PASSCODE_FAIL_ATTEMPTS;
use crate::{AppRegistry, SettingsTab};

/// Returns `true` if native OS authentication (Windows Hello, Touch ID, Polkit) is supported.
pub fn is_os_unlock_supported() -> bool {
    zaly_platform::os_auth::is_supported()
}

fn mask_exposed_overlays_on_anti_peek(reg: &AppRegistry, next: &ShellSettings, cx: &mut App) {
    if !next.privacy_hide_chat_content {
        return;
    }
    reg.picker.update(cx, |p, cx| {
        if p.sticker_open {
            p.sticker_open = false;
            cx.notify();
        }
    });
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.lightbox = None;
        o.active_modal = None;
        o.forward_snapshot = None;
        o.clear_poll_detail_caches();
        o.doc_preview.close_active();
        cx.notify();
    });
}

/// Toggle ZaDark-style anti-peek privacy mode ON/OFF, preserving partial presets across toggles.
pub fn toggle_anti_peek_mode(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let (patch, saved_preset) = reg.settings.update(cx, |s, _| {
        let patch = s.compute_anti_peek_toggle_patch();
        (patch, s.saved_anti_peek_preset)
    });
    let next = reg.update_shell_settings(&patch, cx);
    reg.settings.update(cx, |s, cx| {
        s.saved_anti_peek_preset = saved_preset;
        cx.notify();
    });
    mask_exposed_overlays_on_anti_peek(&reg, &next, cx);
    let lang = reg.lang(cx);
    let msg = if next.is_anti_peek_active() {
        t(
            lang,
            "Đã bật chế độ chống nhìn trộm",
            "Anti-peek privacy mode enabled",
        )
    } else {
        t(
            lang,
            "Đã tắt chế độ chống nhìn trộm",
            "Anti-peek privacy mode disabled",
        )
    };
    reg.show_toast(msg, false, cx);
}

/// Apply an individual anti-peek setting patch and clear any saved toggle preset.
pub fn set_anti_peek_patch(patch: ShellSettingsPatch, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    reg.settings.update(cx, |s, _| {
        s.saved_anti_peek_preset = None;
    });
    let next = reg.update_shell_settings(&patch, cx);
    mask_exposed_overlays_on_anti_peek(&reg, &next, cx);
}

/// Query SQLCipher in the background to refresh whether the active account has a screen-lock PIN,
/// persisted active lock state, and brute-force lockout state.
pub fn refresh_app_lock_status(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let engine = Arc::clone(&reg.engine);
    let reg_done = reg.clone();
    spawn_session_task(
        reg.session.clone(),
        async move { engine.session().app_lock_state() },
        move |(configured, persisted_locked, failed_attempts, lockout_rem_secs), cx| {
            let locked_changed = reg_done.session.update(cx, |s, cx| {
                let mut changed = false;
                let mut newly_locked = false;
                if s.app_lock_configured != configured {
                    s.app_lock_configured = configured;
                    changed = true;
                }
                if !configured {
                    if s.app_locked || !s.app_lock_err.is_empty() || s.app_lock_failed_attempts > 0
                    {
                        changed = true;
                    }
                    s.app_locked = false;
                    s.app_lock_err.clear();
                    s.clear_passcode_lockout();
                } else {
                    if persisted_locked && !s.app_locked {
                        s.app_locked = true;
                        newly_locked = true;
                        changed = true;
                    }
                    if failed_attempts > s.app_lock_failed_attempts {
                        s.app_lock_failed_attempts = failed_attempts;
                        changed = true;
                    }
                    if lockout_rem_secs > 0 {
                        let until = Instant::now() + Duration::from_secs(lockout_rem_secs);
                        if s.app_lock_locked_until
                            .map(|cur| until > cur)
                            .unwrap_or(true)
                        {
                            s.app_lock_locked_until = Some(until);
                            changed = true;
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
                newly_locked
            });
            if locked_changed {
                crate::actions::call_devices::stop_all_device_tests(cx);
                reg_done.clipboard.clear();
                reg_done.platform.close_incoming_call_notification();
                emit_call_windows(&reg_done, cx);
            }
        },
        cx,
    );
}

/// Immediately engage the full-window screen lock if a passcode is configured.
pub fn lock_app_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let (logged_in, configured) = {
        let s = reg.session.read(cx);
        (s.logged_in, s.app_lock_configured)
    };
    if !logged_in {
        return;
    }
    if !configured {
        let lang = reg.lang(cx);
        reg.overlay.update(cx, |o, cx| {
            o.close_popovers();
            cx.emit(crate::AppEvent::OpenSettingsWindow(Some(
                SettingsTab::Privacy,
            )));
            cx.notify();
        });
        reg.show_toast(
            t(
                lang,
                "Hãy tạo mã khoá màn hình (4, 6 hoặc 8 số) trước",
                "Set a 4, 6, or 8-digit screen lock passcode first",
            ),
            false,
            cx,
        );
        return;
    }
    crate::actions::chat_draft::flush_thread_draft_now(cx);
    crate::actions::call_devices::stop_all_device_tests(cx);
    reg.settings.update(cx, |s, cx| {
        s.audio_devices_loading = false;
        s.devices_req_seq = s.devices_req_seq.wrapping_add(1);
        s.device_test_gen = s.device_test_gen.wrapping_add(1);
        cx.notify();
    });
    reg.call.update(cx, |c, _| {
        c.devices.loading = false;
        c.devices_req_seq = c.devices_req_seq.wrapping_add(1);
    });
    reg.clipboard.clear();
    crate::actions::media::stop_voice_playback(cx);
    reg.picker.update(cx, |p, cx| {
        if p.sticker_open {
            p.sticker_open = false;
            cx.notify();
        }
    });
    reg.overlay.update(cx, |o, cx| {
        o.close_overlay_modals();
        cx.emit(crate::AppEvent::CloseSettingsWindow);
        cx.notify();
    });
    // Re-lock all unlocked hidden conversations and scrub exposed search/hidden caches.
    let cleared_hidden_active = reg.conversation.update(cx, |c, cx| {
        c.unlocked_hidden.clear();
        c.pin_matched_tids.clear();
        c.pin_check_query.clear();
        c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
        c.global_msg_search_hits.clear();
        c.global_search_seq = c.global_search_seq.wrapping_add(1);
        c.global_search_loading = false;
        let mut cleared = false;
        if let Some(aid) = c.active.clone()
            && c.threads.iter().any(|th| th.id == aid && th.hidden)
        {
            c.active = None;
            cleared = true;
        }
        cx.notify();
        cleared
    });
    if cleared_hidden_active {
        reg.chat.update(cx, |c, cx| {
            c.reset();
            cx.notify();
        });
        let temps = reg.composer.update(cx, |c, cx| {
            let temps = c.drain_tracked_paste_temps();
            c.reset();
            cx.notify();
            temps
        });
        crate::runtime::cleanup_paste_temp_files_bg(temps);
        reg.info.update(cx, |i, cx| {
            i.reset();
            cx.notify();
        });
    } else {
        reg.chat.update(cx, |c, cx| {
            c.chat_search_open = false;
            c.chat_search_q.clear();
            c.chat_search_hits.clear();
            c.hidden_msgs_cache.clear();
            c.recalled_msgs.clear();
            c.reveal_hidden_msgs = false;
            cx.notify();
        });
    }
    reg.session.update(cx, |s, cx| {
        s.app_locked = true;
        s.app_lock_busy = false;
        s.app_lock_err.clear();
        cx.notify();
    });
    reg.platform.close_incoming_call_notification();
    emit_call_windows(&reg, cx);
    let engine = Arc::clone(&reg.engine);
    spawn_session_task(
        reg.session.clone(),
        async move { engine.session().set_app_lock_locked(true) },
        |(), _| {},
        cx,
    );
}

/// Verify a 4, 6, or 8-digit passcode asynchronously and unlock the screen on success.
pub fn unlock_app_with_pin(pin: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_lock_busy {
        return;
    }
    let rem = reg
        .session
        .read(cx)
        .app_lock_cooldown_remaining_secs(Instant::now());
    if rem > 0 {
        let lang = reg.lang(cx);
        reg.session.update(cx, |s, cx| {
            s.app_lock_err = if lang.is_en() {
                format!("Too many incorrect attempts. Try again in {rem}s")
            } else {
                format!("Nhập sai quá {MAX_PASSCODE_FAIL_ATTEMPTS} lần. Thử lại sau {rem} giây")
            };
            cx.notify();
        });
        return;
    }
    let pin = pin.trim().to_string();
    if !is_valid_app_lock_pin(&pin) {
        let lang = reg.lang(cx);
        reg.session.update(cx, |s, cx| {
            s.app_lock_err = t(
                lang,
                "Mã khoá phải gồm 4, 6 hoặc 8 chữ số",
                "Passcode must be 4, 6, or 8 digits",
            )
            .to_string();
            cx.notify();
        });
        return;
    }
    reg.session.update(cx, |s, cx| {
        s.app_lock_busy = true;
        s.app_lock_err.clear();
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    let reg_done = reg.clone();
    spawn_session_task(
        reg.session.clone(),
        async move { engine.session().verify_app_lock_pin(pin).await },
        move |ok, cx| {
            let lang = reg_done.lang(cx);
            let (persist_unlock, persist_lockout) = reg_done.session.update(cx, |s, cx| {
                s.app_lock_busy = false;
                let mut unlocked = false;
                let mut lockout_pair: Option<(u8, u64)> = None;
                if ok {
                    s.app_locked = false;
                    s.app_lock_err.clear();
                    s.clear_passcode_lockout();
                    reg_done.touch_user_activity();
                    unlocked = true;
                } else {
                    let cooldown = s.record_passcode_failure(Instant::now());
                    lockout_pair = Some((s.app_lock_failed_attempts, cooldown));
                    if cooldown > 0 {
                        s.app_lock_err = if lang.is_en() {
                            format!("Too many incorrect attempts. Try again in {cooldown}s")
                        } else {
                            format!(
                                "Nhập sai quá {MAX_PASSCODE_FAIL_ATTEMPTS} lần. Thử lại sau {cooldown} giây"
                            )
                        };
                    } else {
                        let left = MAX_PASSCODE_FAIL_ATTEMPTS
                            .saturating_sub(s.app_lock_failed_attempts);
                        s.app_lock_err = if lang.is_en() {
                            format!("Incorrect passcode ({left} attempts left)")
                        } else {
                            format!("Mã khoá không đúng (còn {left} lần thử)")
                        };
                    }
                }
                cx.notify();
                (unlocked, lockout_pair)
            });
            if persist_unlock {
                emit_call_windows(&reg_done, cx);
                reg_done.flush_pending_invite_link(cx);
                let eng = Arc::clone(&reg_done.engine);
                spawn_session_task(
                    reg_done.session.clone(),
                    async move {
                        eng.session().set_app_lock_locked(false);
                        eng.session().set_app_lock_lockout(0, 0);
                    },
                    |(), _| {},
                    cx,
                );
            } else if let Some((attempts, cooldown)) = persist_lockout {
                let eng = Arc::clone(&reg_done.engine);
                spawn_session_task(
                    reg_done.session.clone(),
                    async move {
                        eng.session().set_app_lock_lockout(attempts, cooldown);
                    },
                    |(), _| {},
                    cx,
                );
            }
        },
        cx,
    );
}

/// Prompt native OS authentication (Windows Hello / Touch ID / Polkit) off the UI thread to unlock App Lock.
pub fn unlock_app_with_os_auth(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    {
        let s = reg.session.read(cx);
        if !s.logged_in || !s.app_locked || s.app_lock_busy {
            return;
        }
    }
    if !is_os_unlock_supported() {
        let lang = reg.lang(cx);
        reg.session.update(cx, |s, cx| {
            s.app_lock_err = t(
                lang,
                "Xác thực hệ thống không khả dụng trên thiết bị này",
                "Native OS authentication is unavailable on this device",
            )
            .to_string();
            cx.notify();
        });
        return;
    }
    let lang = reg.lang(cx);
    let prompt = t(
        lang,
        "Xác thực để mở khoá Zaly",
        "Authenticate to unlock Zaly",
    )
    .to_string();
    reg.session.update(cx, |s, cx| {
        s.app_lock_busy = true;
        s.app_lock_err.clear();
        cx.notify();
    });

    let reg_done = reg.clone();
    spawn_session_task(
        reg.session.clone(),
        async move { zaly_platform::os_auth::authenticate(&prompt).await },
        move |res, cx| {
            let lang = reg_done.lang(cx);
            let unlocked = reg_done.session.update(cx, |s, cx| {
                s.app_lock_busy = false;
                let mut ok_unlock = false;
                match res {
                    Ok(true) => {
                        s.app_locked = false;
                        s.app_lock_err.clear();
                        s.clear_passcode_lockout();
                        reg_done.touch_user_activity();
                        ok_unlock = true;
                    }
                    Ok(false) => {
                        s.app_lock_err = t(
                            lang,
                            "Đã huỷ xác thực hệ thống",
                            "OS authentication cancelled",
                        )
                        .to_string();
                    }
                    Err(e) => {
                        s.app_lock_err = if lang.is_en() {
                            format!("OS authentication failed: {e}")
                        } else {
                            format!("Xác thực hệ thống thất bại: {e}")
                        };
                    }
                }
                cx.notify();
                ok_unlock
            });
            if unlocked {
                emit_call_windows(&reg_done, cx);
                reg_done.flush_pending_invite_link(cx);
                let eng = Arc::clone(&reg_done.engine);
                spawn_session_task(
                    reg_done.session.clone(),
                    async move {
                        eng.session().set_app_lock_locked(false);
                        eng.session().set_app_lock_lockout(0, 0);
                    },
                    |(), _| {},
                    cx,
                );
            }
        },
        cx,
    );
}

/// Set an initial 4, 6, or 8-digit Argon2id screen-lock passcode for the active account.
pub fn set_app_lock_pin(pin: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    {
        let s = reg.session.read(cx);
        if !s.logged_in || s.app_locked || s.app_lock_busy {
            return;
        }
    }
    let pin = pin.trim().to_string();
    let lang = reg.lang(cx);
    if !is_valid_app_lock_pin(&pin) {
        reg.show_toast(
            t(
                lang,
                "Mã khoá phải gồm 4, 6 hoặc 8 chữ số",
                "Passcode must be 4, 6, or 8 digits",
            ),
            true,
            cx,
        );
        return;
    }
    reg.session.update(cx, |s, cx| {
        s.app_lock_busy = true;
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    let reg_done = reg.clone();
    spawn_session_task(
        reg.session.clone(),
        async move { engine.session().set_app_lock_pin(pin).await },
        move |res, cx| {
            let lang = reg_done.lang(cx);
            reg_done.session.update(cx, |s, cx| {
                s.app_lock_busy = false;
                if res.is_ok() {
                    s.app_lock_configured = true;
                    s.clear_passcode_lockout();
                    reg_done.touch_user_activity();
                }
                cx.notify();
            });
            match res {
                Ok(()) => reg_done.show_toast(
                    t(
                        lang,
                        "Đã thiết lập mã khoá màn hình",
                        "Screen lock passcode enabled",
                    ),
                    false,
                    cx,
                ),
                Err(e) => reg_done.show_toast(e, true, cx),
            }
        },
        cx,
    );
}

/// Replace an existing screen-lock passcode after verifying the current 4-digit PIN.
pub fn change_app_lock_pin(current_pin: String, new_pin: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let lang = reg.lang(cx);
    {
        let s = reg.session.read(cx);
        if !s.logged_in || s.app_locked || s.app_lock_busy {
            return;
        }
        let rem = s.app_lock_cooldown_remaining_secs(Instant::now());
        if rem > 0 {
            let msg = if lang.is_en() {
                format!("Too many incorrect attempts. Try again in {rem}s")
            } else {
                format!("Nhập sai quá {MAX_PASSCODE_FAIL_ATTEMPTS} lần. Thử lại sau {rem} giây")
            };
            reg.show_toast(msg, true, cx);
            return;
        }
    }
    let current_pin = current_pin.trim().to_string();
    let new_pin = new_pin.trim().to_string();
    if !is_valid_app_lock_pin(&current_pin) || !is_valid_app_lock_pin(&new_pin) {
        reg.show_toast(
            t(
                lang,
                "Mã khoá phải gồm 4, 6 hoặc 8 chữ số",
                "Passcode must be 4, 6, or 8 digits",
            ),
            true,
            cx,
        );
        return;
    }
    reg.session.update(cx, |s, cx| {
        s.app_lock_busy = true;
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    let reg_done = reg.clone();
    spawn_session_task(
        reg.session.clone(),
        async move {
            engine
                .session()
                .change_app_lock_pin(current_pin, new_pin)
                .await
        },
        move |res, cx| {
            let lang = reg_done.lang(cx);
            let mut persist_lockout: Option<(u8, u64)> = None;
            let err_msg = reg_done.session.update(cx, |s, cx| {
                s.app_lock_busy = false;
                let msg = if res.is_ok() {
                    s.clear_passcode_lockout();
                    None
                } else {
                    let cooldown = s.record_passcode_failure(Instant::now());
                    persist_lockout = Some((s.app_lock_failed_attempts, cooldown));
                    if cooldown > 0 {
                        Some(if lang.is_en() {
                            format!("Too many incorrect attempts. Try again in {cooldown}s")
                        } else {
                            format!(
                                "Nhập sai quá {MAX_PASSCODE_FAIL_ATTEMPTS} lần. Thử lại sau {cooldown} giây"
                            )
                        })
                    } else {
                        Some(
                            t(
                                lang,
                                "Mã khoá hiện tại không đúng",
                                "Current passcode is incorrect",
                            )
                            .to_string(),
                        )
                    }
                };
                cx.notify();
                msg
            });
            if let Some((attempts, cooldown)) = persist_lockout {
                let eng = Arc::clone(&reg_done.engine);
                spawn_session_task(
                    reg_done.session.clone(),
                    async move {
                        eng.session().set_app_lock_lockout(attempts, cooldown);
                    },
                    |(), _| {},
                    cx,
                );
            } else {
                let eng = Arc::clone(&reg_done.engine);
                spawn_session_task(
                    reg_done.session.clone(),
                    async move {
                        eng.session().set_app_lock_lockout(0, 0);
                    },
                    |(), _| {},
                    cx,
                );
            }
            match err_msg {
                None => reg_done.show_toast(
                    t(
                        lang,
                        "Đã đổi mã khoá màn hình",
                        "Screen lock passcode updated",
                    ),
                    false,
                    cx,
                ),
                Some(msg) => reg_done.show_toast(msg, true, cx),
            }
        },
        cx,
    );
}

/// Disable the screen-lock passcode after verifying the current 4-digit PIN.
pub fn clear_app_lock_pin(current_pin: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let lang = reg.lang(cx);
    {
        let s = reg.session.read(cx);
        if !s.logged_in || s.app_locked || s.app_lock_busy {
            return;
        }
        let rem = s.app_lock_cooldown_remaining_secs(Instant::now());
        if rem > 0 {
            let msg = if lang.is_en() {
                format!("Too many incorrect attempts. Try again in {rem}s")
            } else {
                format!("Nhập sai quá {MAX_PASSCODE_FAIL_ATTEMPTS} lần. Thử lại sau {rem} giây")
            };
            reg.show_toast(msg, true, cx);
            return;
        }
    }
    let current_pin = current_pin.trim().to_string();
    if !is_valid_app_lock_pin(&current_pin) {
        reg.show_toast(
            t(
                lang,
                "Nhập mã khoá hiện tại để tắt",
                "Enter your current passcode",
            ),
            true,
            cx,
        );
        return;
    }
    reg.session.update(cx, |s, cx| {
        s.app_lock_busy = true;
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    let reg_done = reg.clone();
    spawn_session_task(
        reg.session.clone(),
        async move { engine.session().clear_app_lock_pin(current_pin).await },
        move |res, cx| {
            let lang = reg_done.lang(cx);
            let mut persist_lockout: Option<(u8, u64)> = None;
            let err_msg = reg_done.session.update(cx, |s, cx| {
                s.app_lock_busy = false;
                let msg = if res.is_ok() {
                    s.app_lock_configured = false;
                    s.app_locked = false;
                    s.app_lock_err.clear();
                    s.clear_passcode_lockout();
                    None
                } else {
                    let cooldown = s.record_passcode_failure(Instant::now());
                    persist_lockout = Some((s.app_lock_failed_attempts, cooldown));
                    if cooldown > 0 {
                        Some(if lang.is_en() {
                            format!("Too many incorrect attempts. Try again in {cooldown}s")
                        } else {
                            format!(
                                "Nhập sai quá {MAX_PASSCODE_FAIL_ATTEMPTS} lần. Thử lại sau {cooldown} giây"
                            )
                        })
                    } else {
                        Some(
                            t(
                                lang,
                                "Mã khoá hiện tại không đúng",
                                "Current passcode is incorrect",
                            )
                            .to_string(),
                        )
                    }
                };
                cx.notify();
                msg
            });
            if let Some((attempts, cooldown)) = persist_lockout {
                let eng = Arc::clone(&reg_done.engine);
                spawn_session_task(
                    reg_done.session.clone(),
                    async move {
                        eng.session().set_app_lock_lockout(attempts, cooldown);
                    },
                    |(), _| {},
                    cx,
                );
            }
            match err_msg {
                None => {
                    let _ = reg_done.update_shell_settings(
                        &ShellSettingsPatch {
                            auto_lock_minutes: Some(0),
                            ..Default::default()
                        },
                        cx,
                    );
                    reg_done.show_toast(
                        t(lang, "Đã tắt khoá màn hình", "Screen lock disabled"),
                        false,
                        cx,
                    );
                }
                Some(msg) => reg_done.show_toast(msg, true, cx),
            }
        },
        cx,
    );
}
