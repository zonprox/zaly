//! Passcode lock, auto-lock verification, sound preview, and quick-reply actions for [`SettingsModalView`].

use std::time::{Duration, Instant};

use gpui::{Context, Window};
use zalo_domain::i18n::t;
use zalo_domain::model::settings::{ShellSettingsPatch, sanitize_ui_scale_pct};
use zaly_state::{AppRegistry, actions};

use super::apply_shell_patch;
use super::modal::SettingsModalView;

fn is_valid_pin(pin: &str) -> bool {
    matches!(pin.len(), 4 | 6 | 8) && pin.bytes().all(|b| b.is_ascii_digit())
}

impl SettingsModalView {
    pub(super) fn set_pin_length_target(&mut self, len: usize, cx: &mut Context<Self>) {
        let clamped = if matches!(len, 4 | 6 | 8) { len } else { 4 };
        self.pin_length_target = clamped;
        let lock_configured = AppRegistry::get(cx).session.read(cx).app_lock_configured;
        if !lock_configured {
            self.lock_pin_input
                .update(cx, |inp, cx| inp.set_length(clamped, cx));
        }
        self.lock_new_pin_input
            .update(cx, |inp, cx| inp.set_length(clamped, cx));
        cx.notify();
    }

    pub(super) fn ensure_fonts_loaded(&mut self, cx: &mut Context<Self>) {
        if self.fonts_loaded || self.fonts_loading {
            return;
        }
        self.fonts_loading = true;
        let weak = cx.weak_entity();
        actions::appearance::load_available_fonts(
            move |families, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.available_fonts = families;
                    this.fonts_loading = false;
                    this.fonts_loaded = true;
                    cx.notify();
                });
            },
            cx,
        );
    }

    pub(super) fn submit_manual_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self
            .zoom_input
            .read(cx)
            .value()
            .trim()
            .trim_end_matches('%')
            .to_string();
        if let Ok(parsed) = raw.parse::<u16>() {
            let clamped = sanitize_ui_scale_pct(parsed);
            self.last_zoom_pct = clamped;
            self.zoom_input.update(cx, |inp, cx| {
                inp.set_value(clamped.to_string(), window, cx);
            });
            apply_shell_patch(
                ShellSettingsPatch {
                    ui_scale_pct: Some(clamped),
                    ..Default::default()
                },
                Some(window),
                cx,
            );
        } else {
            let cur = AppRegistry::get(cx)
                .settings
                .read(cx)
                .shell_settings
                .ui_scale_pct;
            self.zoom_input.update(cx, |inp, cx| {
                inp.set_value(cur.to_string(), window, cx);
            });
        }
        cx.notify();
    }
    pub(super) fn clear_lock_otp_inputs(&mut self, cx: &mut Context<Self>) {
        self.lock_pin_input.update(cx, |inp, cx| inp.clear(cx));
        self.lock_new_pin_input.update(cx, |inp, cx| inp.clear(cx));
    }

    pub(super) fn toggle_lock_edit_mode(
        &mut self,
        target: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.pending_auto_lock_mins = None;
        self.pending_auto_lock_verify = false;
        self.pending_auto_lock_guard = None;
        self.clear_lock_otp_inputs(cx);
        if self.lock_edit_mode == Some(target) {
            self.lock_edit_mode = None;
        } else {
            self.lock_edit_mode = Some(target);
            let target_len = self.pin_length_target;
            self.lock_pin_input.update(cx, |inp, cx| {
                *inp = crate::design::primitives::otp_input::OtpCodeState::new(4, window, cx)
                    .auto_expand(true)
                    .masked(true);
                inp.focus(window, cx);
            });
            self.lock_new_pin_input
                .update(cx, |inp, cx| inp.set_length(target_len, cx));
        }
        cx.notify();
    }

    pub(super) fn request_auto_lock_minutes(
        &mut self,
        mins: u16,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reg = AppRegistry::cloned(cx);
        let lock_configured = reg.session.read(cx).app_lock_configured;
        if !lock_configured {
            return;
        }
        let current_mins = reg.settings.read(cx).shell_settings.auto_lock_minutes;
        if mins == current_mins {
            return;
        }
        if super::tabs::privacy::requires_pin_for_auto_lock_change(
            lock_configured,
            current_mins,
            mins,
        ) {
            self.lock_edit_mode = None;
            self.pending_auto_lock_mins = Some(mins);
            self.pending_auto_lock_verify = false;
            self.pending_auto_lock_guard = None;
            self.clear_lock_otp_inputs(cx);
            self.lock_pin_input.update(cx, |inp, cx| {
                *inp = crate::design::primitives::otp_input::OtpCodeState::new(4, window, cx)
                    .auto_expand(true)
                    .masked(true);
                inp.focus(window, cx);
            });
            cx.notify();
        } else {
            self.pending_auto_lock_mins = None;
            self.pending_auto_lock_verify = false;
            self.pending_auto_lock_guard = None;
            apply_shell_patch(
                ShellSettingsPatch {
                    auto_lock_minutes: Some(mins),
                    ..Default::default()
                },
                Some(window),
                cx,
            );
        }
    }

    pub(super) fn submit_auto_lock_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_auto_lock_mins.is_none() || self.pending_auto_lock_verify {
            return;
        }
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let (logged_in, locked, configured, busy, cooldown) = {
            let s = reg.session.read(cx);
            (
                s.logged_in,
                s.app_locked,
                s.app_lock_configured,
                s.app_lock_busy,
                s.app_lock_cooldown_remaining_secs(Instant::now()),
            )
        };
        if !logged_in || locked || !configured || busy {
            return;
        }
        if cooldown > 0 {
            let msg = if lang.is_en() {
                format!("Too many incorrect attempts. Try again in {cooldown}s")
            } else {
                format!(
                    "Nhập sai quá {} lần. Thử lại sau {cooldown} giây",
                    zaly_state::stores::session::MAX_PASSCODE_FAIL_ATTEMPTS
                )
            };
            reg.show_toast(msg, true, cx);
            return;
        }
        let pin = self.lock_pin_input.read(cx).value().to_string();
        if !is_valid_pin(&pin) {
            self.lock_pin_input.update(cx, |inp, cx| {
                inp.trigger_shake(cx);
                inp.focus(window, cx);
            });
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
        self.clear_lock_otp_inputs(cx);
        self.pending_auto_lock_verify = true;
        self.pending_auto_lock_guard = Some(reg.session_guard(cx));
        actions::privacy::unlock_app_with_pin(pin, cx);
        cx.notify();
    }

    pub(super) fn submit_set_lock_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pin = self.lock_pin_input.read(cx).value().to_string();
        if pin.len() != self.pin_length_target || !is_valid_pin(&pin) {
            self.lock_pin_input.update(cx, |inp, cx| {
                inp.trigger_shake(cx);
                inp.focus(window, cx);
            });
            actions::privacy::set_app_lock_pin(pin, cx);
            return;
        }
        self.lock_pin_input.update(cx, |inp, cx| inp.clear(cx));
        actions::privacy::set_app_lock_pin(pin, cx);
    }

    pub(super) fn submit_change_lock_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.lock_pin_input.read(cx).value().to_string();
        let next = self.lock_new_pin_input.read(cx).value().to_string();
        if !is_valid_pin(&cur) {
            self.lock_pin_input.update(cx, |inp, cx| {
                inp.trigger_shake(cx);
                inp.focus(window, cx);
            });
            actions::privacy::change_app_lock_pin(cur, next, cx);
            return;
        }
        if next.len() != self.pin_length_target || !is_valid_pin(&next) {
            self.lock_new_pin_input.update(cx, |inp, cx| {
                inp.trigger_shake(cx);
                inp.focus(window, cx);
            });
            actions::privacy::change_app_lock_pin(cur, next, cx);
            return;
        }
        self.clear_lock_otp_inputs(cx);
        self.lock_edit_mode = None;
        actions::privacy::change_app_lock_pin(cur, next, cx);
        cx.notify();
    }

    pub(super) fn submit_clear_lock_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cur = self.lock_pin_input.read(cx).value().to_string();
        if !is_valid_pin(&cur) {
            self.lock_pin_input.update(cx, |inp, cx| {
                inp.trigger_shake(cx);
                inp.focus(window, cx);
            });
            actions::privacy::clear_app_lock_pin(cur, cx);
            return;
        }
        self.clear_lock_otp_inputs(cx);
        self.lock_edit_mode = None;
        actions::privacy::clear_app_lock_pin(cur, cx);
        cx.notify();
    }

    pub(super) fn toggle_sound_preview(
        &mut self,
        key: String,
        file_name: String,
        cx: &mut Context<Self>,
    ) {
        if self.playing_file.as_deref() == Some(key.as_str()) {
            actions::media::stop_sound_preview(cx);
            self.playing_file = None;
            cx.notify();
            return;
        }
        self.playing_seq = self.playing_seq.wrapping_add(1);
        let seq = self.playing_seq;
        self.playing_file = Some(key);
        actions::media::play_sound_preview(&file_name, cx);
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |view, cx| {
                if view.playing_seq == seq {
                    view.playing_file = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn add_quick_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.qr_input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let mut next = AppRegistry::get(cx)
            .settings
            .read(cx)
            .shell_settings
            .quick_replies
            .clone();
        if next.len() >= 5 {
            return;
        }
        next.push(text);
        apply_shell_patch(
            ShellSettingsPatch {
                quick_replies: Some(next),
                ..Default::default()
            },
            Some(window),
            cx,
        );
        self.qr_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
    }

    pub(super) fn start_edit_quick_reply(
        &mut self,
        idx: usize,
        current: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.editing_qr_idx = Some(idx);
        self.qr_edit_input.update(cx, |inp, cx| {
            inp.set_value(current, window, cx);
        });
        cx.notify();
    }

    pub(super) fn commit_edit_quick_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(idx) = self.editing_qr_idx.take() else {
            return;
        };
        let cleaned = self.qr_edit_input.read(cx).value().trim().to_string();
        if cleaned.is_empty() {
            cx.notify();
            return;
        }
        let mut next = AppRegistry::get(cx)
            .settings
            .read(cx)
            .shell_settings
            .quick_replies
            .clone();
        if idx < next.len() {
            next[idx] = cleaned;
            apply_shell_patch(
                ShellSettingsPatch {
                    quick_replies: Some(next),
                    ..Default::default()
                },
                Some(window),
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn cancel_edit_quick_reply(&mut self, cx: &mut Context<Self>) {
        self.editing_qr_idx = None;
        cx.notify();
    }
}
