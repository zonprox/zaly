//! Window activation, OS appearance, store observers, session-switch reset, and debounced
//! geometry persistence subscriptions wired by [`RootShell::new`].

use std::time::Duration;

use gpui::{Context, Subscription, Window, px, size};
use zaly_state::{AppEvent, AppRegistry, actions, runtime};

use crate::design::theme::{sync_gpui_component_theme_from_settings, window_appearance_is_dark};

use super::activity::{
    engage_lock_if_due_on_open, ensure_auto_lock_watchdog, note_unlocked_or_login_wall_tick,
    record_user_activity_or_lock, reset_auto_lock_global,
};
use super::root::RootShell;

impl RootShell {
    /// Register all store observers, window listeners, and event subscriptions owned by [`RootShell`].
    pub(super) fn setup_subscriptions(
        reg: &AppRegistry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Subscription> {
        let mut subs = Vec::new();
        ensure_auto_lock_watchdog(cx);
        engage_lock_if_due_on_open(reg, cx);

        // Intercept every keystroke across all windows before keybindings, inputs, or child
        // `stop_propagation()` handlers so active typing never triggers auto-lock.
        let reg_keys = reg.clone();
        subs.push(cx.intercept_keystrokes(move |_, _, cx| {
            record_user_activity_or_lock(&reg_keys, cx);
        }));

        subs.push(cx.observe_window_activation(window, |_this, window, cx| {
            let active = window.is_window_active();
            let reg = AppRegistry::cloned(cx);
            reg.set_window_focused(active);
            if active {
                let activity_ok = record_user_activity_or_lock(&reg, cx);
                let sess = reg.session.read(cx);
                if activity_ok && sess.logged_in && !sess.app_locked {
                    actions::chat::mark_active_read_now(cx);
                }
                reg.overlay.update(cx, |o, cx| {
                    o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
                    cx.notify();
                });
            }
            cx.notify();
        }));

        let reg_app = reg.clone();
        subs.push(
            cx.observe_window_appearance(window, move |_this, window, cx| {
                let sys_dark = window_appearance_is_dark(window.appearance());
                let changed = reg_app.settings.update(cx, |s, cx| {
                    if s.system_is_dark != sys_dark {
                        s.system_is_dark = sys_dark;
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if changed {
                    let sett_snap = reg_app.settings.read(cx).shell_settings.clone();
                    let mut tmp = zaly_state::SettingsStore::new(sett_snap, Default::default());
                    tmp.system_is_dark = sys_dark;
                    sync_gpui_component_theme_from_settings(&tmp, Some(window), cx);
                    window.refresh();
                    cx.notify();
                }
            }),
        );

        let reg_obs = reg.clone();
        subs.push(
            cx.observe_in(&reg.conversation, window, move |this, _, window, cx| {
                let unread = reg_obs.conversation.read(cx).unread_total();
                if unread != this.last_title_unread {
                    this.last_title_unread = unread;
                    reg_obs.sync_unread_badge(cx);
                }
                window.refresh();
                cx.notify();
            }),
        );

        let reg_sess = reg.clone();
        subs.push(
            cx.observe_in(&reg.session, window, move |_, sess, window, cx| {
                if sess.read(cx).app_locked && !reg_sess.overlay.read(cx).toast.message.is_empty() {
                    reg_sess.overlay.update(cx, |o, _| {
                        o.toast.message.clear();
                        o.toast.error = false;
                        o.toast.seq = o.toast.seq.wrapping_add(1);
                    });
                }
                window.refresh();
                cx.notify();
            }),
        );
        subs.push(cx.observe_in(&reg.chat, window, |_, _, window, cx| {
            window.refresh();
            cx.notify();
        }));
        subs.push(cx.observe_in(&reg.picker, window, |_, _, window, cx| {
            window.refresh();
            cx.notify();
        }));
        subs.push(cx.observe_in(&reg.info, window, |_, _, window, cx| {
            window.refresh();
            cx.notify();
        }));
        subs.push(cx.observe_in(&reg.call, window, |_, _, window, cx| {
            window.refresh();
            cx.notify();
        }));
        let reg_ov_lock = reg.clone();
        subs.push(
            cx.observe_in(&reg.overlay, window, move |_, ov, window, cx| {
                if reg_ov_lock.session.read(cx).app_locked && !ov.read(cx).toast.message.is_empty()
                {
                    ov.update(cx, |o, _| {
                        o.toast.message.clear();
                        o.toast.error = false;
                        o.toast.seq = o.toast.seq.wrapping_add(1);
                    });
                }
                window.refresh();
                cx.notify();
            }),
        );
        subs.push(cx.observe_in(&reg.settings, window, |_, _, window, cx| {
            window.refresh();
            cx.notify();
        }));

        subs.push(cx.subscribe_in(
            &reg.session,
            window,
            |this, _sess, ev: &AppEvent, window, cx| {
                if let AppEvent::LoggedInChanged(logged_in) = ev {
                    let reg = AppRegistry::cloned(cx);
                    let cur_gen = reg.session_gen(cx);
                    if *logged_in {
                        if this.last_session_gen != cur_gen {
                            this.reset_child_views(window, cx);
                            this.last_session_gen = cur_gen;
                        }
                        reg.touch_user_activity();
                        note_unlocked_or_login_wall_tick(cx);
                        let (w, h, max) = reg.saved_chat_window_size();
                        window.resize(size(px(w as f32), px(h as f32)));
                        if max && !window.is_maximized() {
                            window.zoom_window();
                        }
                    } else {
                        reset_auto_lock_global(cx);
                        this.reset_child_views(window, cx);
                        this.last_session_gen = cur_gen;
                        if window.is_maximized() {
                            window.zoom_window();
                        }
                        window.resize(size(px(400.0), px(640.0)));
                    }
                    cx.notify();
                }
            },
        ));

        let on_app_event = |_this: &mut Self, ev: &AppEvent, cx: &mut Context<Self>| match ev {
            AppEvent::StateChanged
            | AppEvent::ScrollChatBottom
            | AppEvent::ScrollChatToIndex(_)
            | AppEvent::ScrollSidebarTop
            | AppEvent::MediaCacheUpdated(_)
            | AppEvent::ComposerInsertText(_)
            | AppEvent::ComposerSetDraft(_) => {
                cx.notify();
            }
            AppEvent::LoggedInChanged(_)
            | AppEvent::FocusMainWindow
            | AppEvent::OpenSettingsWindow(_)
            | AppEvent::CloseSettingsWindow
            | AppEvent::QuitApp
            | AppEvent::SyncIncomingCallWindow(_)
            | AppEvent::SyncActiveCallWindow(_)
            | AppEvent::SyncMediaViewerWindow
            | AppEvent::MediaViewerInsertText(_)
            | AppEvent::FocusComposer
            | AppEvent::StartScreenshotCapture(_)
            | AppEvent::OpenScreenshotEditor { .. }
            | AppEvent::RestoreAfterScreenshot => {}
        };
        subs.push(
            cx.subscribe_in(&reg.overlay, window, move |this, _, ev, _, cx| {
                on_app_event(this, ev, cx);
            }),
        );
        subs.push(
            cx.subscribe_in(&reg.conversation, window, move |this, _, ev, _, cx| {
                on_app_event(this, ev, cx);
            }),
        );
        subs.push(
            cx.subscribe_in(&reg.chat, window, move |this, _, ev, _, cx| {
                on_app_event(this, ev, cx);
            }),
        );

        subs.push(cx.observe_window_bounds(window, |this, window, cx| {
            let reg = AppRegistry::cloned(cx);
            record_user_activity_or_lock(&reg, cx);
            let wb = window.bounds();
            let vp = window.viewport_size();
            let x = f32::from(wb.origin.x) as f64;
            let y = f32::from(wb.origin.y) as f64;
            let w = f32::from(vp.width) as f64;
            let h = f32::from(vp.height) as f64;
            let scale = f64::from(window.scale_factor());
            if reg.logged_in(cx) && w >= 420.0 && h >= 420.0 {
                let max = window.is_maximized();
                this.pending_geom = Some((x, y, w, h, scale, max));
                this.geom_save_seq = this.geom_save_seq.wrapping_add(1);
                let seq = this.geom_save_seq;
                let reg_geom = reg.clone();
                cx.spawn(async move |weak, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(400))
                        .await;
                    let to_save = weak
                        .update(cx, |this, _cx| {
                            if this.geom_save_seq == seq {
                                this.pending_geom.take()
                            } else {
                                None
                            }
                        })
                        .ok()
                        .flatten();
                    if let Some((sx, sy, sw, sh, sscale, smax)) = to_save {
                        let _ = runtime::spawn_bg(async move {
                            reg_geom.save_window_bounds(sx, sy, sw, sh, sscale, smax);
                        })
                        .await;
                    }
                })
                .detach();
            }
        }));

        subs
    }
}
