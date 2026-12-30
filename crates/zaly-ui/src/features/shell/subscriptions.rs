//! Window activation, OS appearance, store observers, session-switch reset, and debounced
//! geometry persistence subscriptions wired by [`RootShell::new`].

use std::time::Duration;

use gpui::{App, Context, Subscription, Window, WindowBounds, WindowVisibility, px, size};
use zaly_state::{AppEvent, AppRegistry, actions, clamp_window_rect_to_monitors, runtime};

use crate::design::theme::{sync_gpui_component_theme_from_settings, window_appearance_is_dark};

use super::activity::{
    engage_lock_if_due_on_open, ensure_auto_lock_watchdog, note_unlocked_or_login_wall_tick,
    record_user_activity_or_lock, reset_auto_lock_global,
};
use super::root::RootShell;

pub(crate) fn displays_as_rects(cx: &App) -> Vec<(i32, i32, i32, i32)> {
    cx.displays()
        .into_iter()
        .map(|d| {
            let b = d.bounds();
            (
                f32::from(b.origin.x).round() as i32,
                f32::from(b.origin.y).round() as i32,
                f32::from(b.size.width).round().max(0.0) as i32,
                f32::from(b.size.height).round().max(0.0) as i32,
            )
        })
        .collect()
}

pub(crate) fn is_window_maximized_wayland_safe(window: &Window) -> bool {
    window.is_maximized() || matches!(window.window_bounds(), WindowBounds::Maximized(_))
}

pub(crate) type LiveChatBounds = (f64, f64, f64, f64, f64, bool);
pub(crate) type LiveWindowedRect = (f64, f64, f64, f64);

pub(crate) fn resolve_live_chat_bounds_update(
    cur_x: f64,
    cur_y: f64,
    cur_w: f64,
    cur_h: f64,
    scale: f64,
    maximized: bool,
    windowed_hint: Option<LiveWindowedRect>,
    monitors: &[(i32, i32, i32, i32)],
) -> Option<(LiveChatBounds, Option<LiveWindowedRect>)> {
    if !cur_x.is_finite()
        || !cur_y.is_finite()
        || !cur_w.is_finite()
        || !cur_h.is_finite()
        || cur_w < 420.0
        || cur_h < 420.0
    {
        return None;
    }
    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    if maximized {
        let (rx, ry, rw, rh) = windowed_hint
            .filter(|&(wx, wy, ww, wh)| {
                wx.is_finite() && wy.is_finite() && ww >= 420.0 && wh >= 420.0
            })
            .unwrap_or((cur_x, cur_y, cur_w, cur_h));
        let (cx, cy, cw, ch) =
            clamp_window_rect_to_monitors(rx, ry, rw, rh, 420.0, 420.0, monitors)
                .unwrap_or((rx, ry, rw, rh));
        return Some((
            (cx, cy, cw, ch, safe_scale, true),
            windowed_hint.map(|_| (cx, cy, cw, ch)),
        ));
    }
    let (cx, cy, cw, ch) =
        clamp_window_rect_to_monitors(cur_x, cur_y, cur_w, cur_h, 420.0, 420.0, monitors)
            .unwrap_or((cur_x, cur_y, cur_w, cur_h));
    if cw < 420.0 || ch < 420.0 {
        return None;
    }
    let rect = (cx, cy, cw, ch);
    Some(((cx, cy, cw, ch, safe_scale, false), Some(rect)))
}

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
                        let (pos, w, h, max) = reg.saved_chat_window_bounds();
                        let monitors = displays_as_rects(cx);
                        let (rx, ry) = pos.unwrap_or((100.0, 100.0));
                        let (cx_r, cy_r, cw, ch) =
                            clamp_window_rect_to_monitors(rx, ry, w, h, 420.0, 420.0, &monitors)
                                .unwrap_or((rx, ry, w, h));
                        this.last_windowed_bounds = Some((cx_r, cy_r, cw, ch));
                        window.resize(size(px(cw as f32), px(ch as f32)));
                        if max && !is_window_maximized_wayland_safe(window) {
                            window.zoom_window();
                        }
                    } else {
                        reset_auto_lock_global(cx);
                        this.reset_child_views(window, cx);
                        this.last_session_gen = cur_gen;
                        if is_window_maximized_wayland_safe(window) {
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
            if window.visibility() == WindowVisibility::Hidden || !reg.logged_in(cx) {
                return;
            }
            let max = is_window_maximized_wayland_safe(window);
            let (origin, size_px) = if max {
                match window.window_bounds() {
                    WindowBounds::Windowed(b) => (b.origin, b.size),
                    WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b.origin, b.size),
                }
            } else {
                (window.bounds().origin, window.viewport_size())
            };
            let x = f32::from(origin.x) as f64;
            let y = f32::from(origin.y) as f64;
            let w = f32::from(size_px.width) as f64;
            let h = f32::from(size_px.height) as f64;
            let scale = f64::from(window.scale_factor());
            let monitors = displays_as_rects(cx);
            let hint = match window.window_bounds() {
                WindowBounds::Windowed(b) if max => {
                    let bw = f32::from(b.size.width) as f64;
                    let bh = f32::from(b.size.height) as f64;
                    if bw >= 420.0 && bh >= 420.0 {
                        Some((
                            f32::from(b.origin.x) as f64,
                            f32::from(b.origin.y) as f64,
                            bw,
                            bh,
                        ))
                    } else {
                        this.last_windowed_bounds
                    }
                }
                _ => this.last_windowed_bounds,
            };
            let Some((resolved, next_windowed)) =
                resolve_live_chat_bounds_update(x, y, w, h, scale, max, hint, &monitors)
            else {
                return;
            };
            if let Some(wb) = next_windowed {
                this.last_windowed_bounds = Some(wb);
            }
            if !max && ((resolved.2 - w).abs() > 1.0 || (resolved.3 - h).abs() > 1.0) {
                window.resize(size(px(resolved.2 as f32), px(resolved.3 as f32)));
            }
            this.pending_geom = Some(resolved);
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
        }));

        subs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximized_bounds_preserve_last_non_maximized_windowed_rect() {
        let fhd = [(0, 0, 1920, 1080)];
        let hint = Some((140.0, 90.0, 1120.0, 740.0));
        let (saved, next_hint) =
            resolve_live_chat_bounds_update(0.0, 0.0, 1920.0, 1080.0, 1.0, true, hint, &fhd)
                .unwrap();
        assert_eq!(saved, (140.0, 90.0, 1120.0, 740.0, 1.0, true));
        assert_eq!(next_hint, hint);
    }

    #[test]
    fn unplugging_secondary_monitor_reanchors_window_onto_primary() {
        let primary_only = [(0, 0, 1920, 1080)];
        let (saved, next_hint) = resolve_live_chat_bounds_update(
            2400.0,
            120.0,
            1180.0,
            780.0,
            1.0,
            false,
            None,
            &primary_only,
        )
        .unwrap();
        assert!(saved.0 >= 0.0 && saved.0 + saved.2 <= 1920.0);
        assert!(saved.1 >= 0.0 && saved.1 + saved.3 <= 1080.0);
        assert!(!saved.5);
        assert_eq!(next_hint, Some((saved.0, saved.1, saved.2, saved.3)));
    }
}
