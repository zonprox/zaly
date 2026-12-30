//! Full-window Zalo-style 4/6/8-digit passcode Lock Screen (`LockScreenView`) with frosted-glass card,
//! auto-expanding PIN dots, 3x4 keypad, wrong-PIN shake, and native OS authentication.

use std::time::{Duration, Instant};

use gpui::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, Focusable as _, FontWeight, MouseButton, Render,
    SharedString, Subscription, Window, div, px,
};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{AppRegistry, actions};

use crate::design::brand::zaly_brand_mark;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::button::{
    ButtonShape, ButtonSize, ButtonStyle, ButtonVariant, apple_button,
};
use crate::design::primitives::otp_input::{OtpCodeEvent, OtpCodeInput, OtpCodeSize, OtpCodeState};
use crate::design::theme::palette_from_app;
use crate::design::tokens::{Elevation, Radius, TypeScale};

fn os_unlock_label(lang: Lang) -> &'static str {
    #[cfg(target_os = "macos")]
    {
        t(
            lang,
            "Mở khoá bằng Touch ID / Mật khẩu",
            "Unlock with Touch ID / Password",
        )
    }
    #[cfg(target_os = "windows")]
    {
        t(
            lang,
            "Mở khoá bằng Windows Hello",
            "Unlock with Windows Hello",
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        t(
            lang,
            "Mở khoá bằng xác thực hệ thống",
            "Unlock with System Auth",
        )
    }
}

/// Full-window lock overlay protecting an active session with an Argon2id 4/6/8-digit passcode or OS auth.
pub struct LockScreenView {
    pin_input: Entity<OtpCodeState>,
    confirm_logout: bool,
    was_locked: bool,
    was_busy: bool,
    last_failed_attempts: u8,
    last_err: String,
    cooldown_tick_active: bool,
    was_in_cooldown: bool,
    last_lang: Lang,
    _subs: Vec<Subscription>,
}

impl LockScreenView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let pin_input = cx.new(|cx| {
            OtpCodeState::new(4, window, cx)
                .auto_expand(true)
                .masked(true)
        });
        let subs = vec![
            cx.observe(&reg.session, |this, sess, cx| {
                let (locked, failed_attempts, err_msg) = {
                    let s = sess.read(cx);
                    (
                        s.app_locked,
                        s.app_lock_failed_attempts,
                        s.app_lock_err.clone(),
                    )
                };
                if !locked {
                    this.confirm_logout = false;
                    this.was_locked = false;
                    this.was_busy = false;
                    this.was_in_cooldown = false;
                    this.last_failed_attempts = 0;
                    this.last_err.clear();
                    this.pin_input.update(cx, |inp, cx| inp.clear(cx));
                } else {
                    let should_shake = failed_attempts > this.last_failed_attempts
                        || (!err_msg.is_empty() && err_msg != this.last_err);
                    this.last_failed_attempts = failed_attempts;
                    this.last_err = err_msg;
                    if should_shake {
                        this.pin_input.update(cx, |inp, cx| inp.trigger_shake(cx));
                    }
                }
                cx.notify();
            }),
            cx.observe(&reg.settings, |_, _, cx| cx.notify()),
            cx.observe(&pin_input, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &pin_input,
                window,
                |this, _inp, ev: &OtpCodeEvent, window, cx| match ev {
                    OtpCodeEvent::Complete | OtpCodeEvent::Submit => {
                        this.submit_unlock(window, cx);
                    }
                    OtpCodeEvent::Change => {
                        let reg = AppRegistry::cloned(cx);
                        let in_cooldown = reg
                            .session
                            .read(cx)
                            .app_lock_cooldown_remaining_secs(Instant::now())
                            > 0;
                        if !in_cooldown && !reg.session.read(cx).app_lock_err.is_empty() {
                            reg.session.update(cx, |s, cx| {
                                s.app_lock_err.clear();
                                cx.notify();
                            });
                        }
                    }
                    OtpCodeEvent::InvalidInput => {
                        let reg = AppRegistry::cloned(cx);
                        let in_cooldown = reg
                            .session
                            .read(cx)
                            .app_lock_cooldown_remaining_secs(Instant::now())
                            > 0;
                        if !in_cooldown {
                            let lang = reg.lang(cx);
                            reg.session.update(cx, |s, cx| {
                                s.app_lock_err = t(
                                    lang,
                                    "Mã khoá chỉ gồm các chữ số 0–9",
                                    "Passcode must contain digits 0–9 only",
                                )
                                .to_string();
                                cx.notify();
                            });
                        }
                        this.pin_input.update(cx, |inp, cx| inp.trigger_shake(cx));
                    }
                    OtpCodeEvent::Focus | OtpCodeEvent::Blur => {}
                },
            ),
        ];

        Self {
            pin_input,
            confirm_logout: false,
            was_locked: false,
            was_busy: false,
            last_failed_attempts: 0,
            last_err: String::new(),
            cooldown_tick_active: false,
            was_in_cooldown: false,
            last_lang: lang,
            _subs: subs,
        }
    }

    fn submit_unlock(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        if reg
            .session
            .read(cx)
            .app_lock_cooldown_remaining_secs(Instant::now())
            > 0
        {
            self.pin_input.update(cx, |inp, cx| inp.trigger_shake(cx));
            return;
        }
        let pin = self.pin_input.read(cx).value().to_string();
        if !matches!(pin.len(), 4 | 6 | 8) {
            self.pin_input.update(cx, |inp, cx| inp.trigger_shake(cx));
            return;
        }
        self.pin_input.update(cx, |inp, cx| inp.clear(cx));
        actions::privacy::unlock_app_with_pin(pin, cx);
    }

    fn render_keypad(
        &self,
        disabled: bool,
        has_digits: bool,
        pal: crate::design::theme::Palette,
        lang: Lang,
    ) -> AnyElement {
        let key_btn = |id: &'static str,
                       label: SharedString,
                       sub: Option<&'static str>,
                       btn_disabled: bool,
                       on_tap: Box<dyn Fn(&mut Window, &mut App) + 'static>|
         -> AnyElement {
            let mut d = div()
                .id(ElementId::Name(id.into()))
                .role(Role::Button)
                .aria_label(label.clone())
                .w(px(74.0))
                .h(px(46.0))
                .rounded(px(Radius::LG))
                .bg(if pal.is_dark {
                    pal.white_alpha(0.08)
                } else {
                    pal.black_alpha(0.05)
                })
                .border_1()
                .border_color(pal.line_soft)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(0.0))
                .when(btn_disabled, |el| el.opacity(0.4))
                .when(!btn_disabled, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .active(move |s| s.bg(pal.active_subtle))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            on_tap(window, cx);
                        })
                })
                .child(
                    div()
                        .text_size(pal.fs(17.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .line_height(px(19.0))
                        .text_color(pal.text)
                        .child(label),
                );
            if let Some(sub_txt) = sub {
                d = d.child(
                    div()
                        .text_size(pal.fs(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .line_height(px(10.0))
                        .text_color(pal.faint)
                        .child(sub_txt),
                );
            }
            d.into_any_element()
        };

        let digit_key = |id: &'static str, ch: char, sub: Option<&'static str>| {
            let pin_ent = self.pin_input.clone();
            key_btn(
                id,
                ch.to_string().into(),
                sub,
                disabled,
                Box::new(move |window, cx| {
                    pin_ent.update(cx, |inp, cx| {
                        inp.push_digit(ch, cx);
                        inp.focus(window, cx);
                    });
                }),
            )
        };

        let pin_clear = self.pin_input.clone();
        let clear_btn = div()
            .id("lock-key-clear")
            .role(Role::Button)
            .aria_label(t(lang, "Xoá hết", "Clear"))
            .w(px(74.0))
            .h(px(46.0))
            .rounded(px(Radius::LG))
            .flex()
            .items_center()
            .justify_center()
            .text_size(pal.fs(TypeScale::CALLOUT))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if has_digits { pal.muted } else { pal.faint })
            .when(!has_digits || disabled, |el| el.opacity(0.45))
            .when(has_digits && !disabled, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(pal.hover_subtle).text_color(pal.text))
                    .active(move |s| s.bg(pal.active_subtle))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        pin_clear.update(cx, |inp, cx| {
                            inp.clear(cx);
                            inp.focus(window, cx);
                        });
                    })
            })
            .child(t(lang, "Xoá hết", "Clear"));

        let pin_back = self.pin_input.clone();
        let backspace_btn = div()
            .id("lock-key-backspace")
            .role(Role::Button)
            .aria_label(t(lang, "Xoá một số", "Backspace"))
            .w(px(74.0))
            .h(px(46.0))
            .rounded(px(Radius::LG))
            .bg(if pal.is_dark {
                pal.white_alpha(0.05)
            } else {
                pal.black_alpha(0.03)
            })
            .border_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .justify_center()
            .when(!has_digits || disabled, |el| el.opacity(0.45))
            .when(has_digits && !disabled, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .active(move |s| s.bg(pal.active_subtle))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        pin_back.update(cx, |inp, cx| {
                            inp.pop_digit(cx);
                            inp.focus(window, cx);
                        });
                    })
            })
            .child(icon(IconKind::ChevronLeft, 18.0, pal.text2));

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(digit_key("lock-key-1", '1', None))
                    .child(digit_key("lock-key-2", '2', Some("ABC")))
                    .child(digit_key("lock-key-3", '3', Some("DEF"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(digit_key("lock-key-4", '4', Some("GHI")))
                    .child(digit_key("lock-key-5", '5', Some("JKL")))
                    .child(digit_key("lock-key-6", '6', Some("MNO"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(digit_key("lock-key-7", '7', Some("PQRS")))
                    .child(digit_key("lock-key-8", '8', Some("TUV")))
                    .child(digit_key("lock-key-9", '9', Some("WXYZ"))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(clear_btn)
                    .child(digit_key("lock-key-0", '0', None))
                    .child(backspace_btn),
            )
            .into_any_element()
    }
}

impl Render for LockScreenView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.settings.read(cx).lang();
        let (locked, busy, mut err_msg, cooldown_secs, avatar, name) = {
            let s = reg.session.read(cx);
            let avatar = if s.me.avatar.is_empty() {
                s.qr_avatar.clone()
            } else {
                s.me.avatar.clone()
            };
            let name = if s.me.name.trim().is_empty() {
                "Zaly".to_string()
            } else {
                s.me.name.clone()
            };
            (
                s.app_locked,
                s.app_lock_busy,
                s.app_lock_err.clone(),
                s.app_lock_cooldown_remaining_secs(Instant::now()),
                avatar,
                name,
            )
        };

        if self.last_lang != lang {
            self.last_lang = lang;
        }

        if locked && !self.was_locked {
            self.confirm_logout = false;
            self.pin_input.update(cx, |inp, cx| inp.clear(cx));
            let fh = self.pin_input.focus_handle(cx);
            window.focus(&fh, cx);
        }
        if locked && self.was_busy && !busy && cooldown_secs == 0 {
            let fh = self.pin_input.focus_handle(cx);
            window.focus(&fh, cx);
        }
        if self.was_in_cooldown && cooldown_secs == 0 {
            if !err_msg.is_empty() {
                reg.session.update(cx, |s, _| {
                    s.app_lock_err.clear();
                });
                err_msg.clear();
            }
            if locked {
                let fh = self.pin_input.focus_handle(cx);
                window.focus(&fh, cx);
            }
        }
        self.was_locked = locked;
        self.was_busy = busy;
        self.was_in_cooldown = cooldown_secs > 0;

        if locked && cooldown_secs > 0 && !self.cooldown_tick_active {
            self.cooldown_tick_active = true;
            let reg_tick = reg.clone();
            cx.spawn(async move |weak, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let keep_going = weak
                        .update(cx, |this, cx| {
                            let (still_locked, rem) = {
                                let s = reg_tick.session.read(cx);
                                (
                                    s.app_locked,
                                    s.app_lock_cooldown_remaining_secs(Instant::now()),
                                )
                            };
                            cx.notify();
                            if !still_locked || rem == 0 {
                                this.cooldown_tick_active = false;
                                false
                            } else {
                                true
                            }
                        })
                        .ok()
                        .unwrap_or(false);
                    if !keep_going {
                        break;
                    }
                }
            })
            .detach();
        }

        let pal = palette_from_app(cx);
        let view_unlock = cx.entity().clone();
        let view_logout = cx.entity().clone();
        let pin_len = self.pin_input.read(cx).value().len();
        let pin_complete = self.pin_input.read(cx).is_complete();
        let has_digits = pin_len > 0;
        let otp_disabled = busy || cooldown_secs > 0;
        let os_auth_supported = actions::privacy::is_os_unlock_supported();

        let brand_pill = div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .px(px(10.0))
            .py(px(4.0))
            .rounded_full()
            .bg(if pal.is_dark {
                pal.white_alpha(0.06)
            } else {
                pal.black_alpha(0.04)
            })
            .border_1()
            .border_color(pal.line_soft)
            .child(zaly_brand_mark(16.0, pal, cx))
            .child(
                div()
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text2)
                    .child("Zaly"),
            );

        let avatar_badge = div()
            .relative()
            .size(px(64.0))
            .flex()
            .items_center()
            .justify_center()
            .child(render_avatar(&avatar, &name, 60.0, false, pal, cx))
            .child(
                div()
                    .absolute()
                    .bottom(px(0.0))
                    .right(px(0.0))
                    .size(px(22.0))
                    .rounded_full()
                    .bg(pal.accent)
                    .border_2()
                    .border_color(pal.bg2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Lock, 11.0, pal.white())),
            );

        let banner_text: Option<String> = if cooldown_secs > 0 {
            Some(if lang.is_en() {
                format!("Too many incorrect attempts. Try again in {cooldown_secs}s")
            } else {
                format!(
                    "Nhập sai quá {} lần. Thử lại sau {cooldown_secs} giây",
                    zaly_state::stores::session::MAX_PASSCODE_FAIL_ATTEMPTS
                )
            })
        } else if !err_msg.is_empty() {
            Some(err_msg)
        } else {
            None
        };
        let has_error = banner_text.is_some();

        let err_el: Option<AnyElement> = banner_text.map(|msg| {
            div()
                .w_full()
                .px(px(12.0))
                .py(px(7.0))
                .rounded(px(Radius::SM))
                .bg(pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 }))
                .border_1()
                .border_color(pal.danger_alpha(0.34))
                .text_size(pal.fs(12.0))
                .text_color(pal.danger_fg)
                .text_center()
                .child(msg)
                .into_any_element()
        });

        let unlock_btn: AnyElement = if busy {
            apple_button(
                "lock-screen-unlock-busy",
                t(lang, "Đang xác thực…", "Verifying…"),
                ButtonStyle {
                    variant: ButtonVariant::Primary,
                    size: ButtonSize::Md,
                    shape: ButtonShape::Capsule,
                    leading_icon: Some(IconKind::Sync),
                    disabled: true,
                },
                pal,
                |_, _| {},
            )
        } else if cooldown_secs > 0 {
            let cool_lbl = if lang.is_en() {
                format!("Locked ({cooldown_secs}s)")
            } else {
                format!("Tạm khoá ({cooldown_secs}s)")
            };
            apple_button(
                "lock-screen-unlock-cooldown",
                cool_lbl,
                ButtonStyle {
                    variant: ButtonVariant::Secondary,
                    size: ButtonSize::Md,
                    shape: ButtonShape::Capsule,
                    leading_icon: None,
                    disabled: true,
                },
                pal,
                |_, _| {},
            )
        } else {
            apple_button(
                "lock-screen-unlock",
                t(lang, "Mở khoá", "Unlock"),
                ButtonStyle {
                    variant: if pin_complete {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Secondary
                    },
                    size: ButtonSize::Md,
                    shape: ButtonShape::Capsule,
                    leading_icon: None,
                    disabled: !pin_complete,
                },
                pal,
                move |window, cx| {
                    view_unlock.update(cx, |this, cx| this.submit_unlock(window, cx));
                },
            )
        };

        let os_unlock_btn: Option<AnyElement> = os_auth_supported.then(|| {
            apple_button(
                "lock-screen-os-unlock",
                os_unlock_label(lang),
                ButtonStyle {
                    variant: ButtonVariant::Secondary,
                    size: ButtonSize::Md,
                    shape: ButtonShape::Capsule,
                    leading_icon: Some(IconKind::Shield),
                    disabled: busy,
                },
                pal,
                |_, cx| {
                    actions::privacy::unlock_app_with_os_auth(cx);
                },
            )
        });

        let logout_footer: AnyElement = if self.confirm_logout {
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("lock-logout-cancel")
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text2)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            view_logout.update(cx, |this, cx| {
                                this.confirm_logout = false;
                                cx.notify();
                            });
                        })
                        .child(t(lang, "Huỷ", "Cancel")),
                )
                .child(
                    div()
                        .id("lock-logout-confirm")
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.danger_alpha(if pal.is_dark { 0.16 } else { 0.12 }))
                        .border_1()
                        .border_color(pal.danger_alpha(0.35))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.danger_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.danger_alpha(0.24)))
                        .on_click(move |_, _, cx| {
                            actions::auth::logout_now(cx);
                        })
                        .child(t(lang, "Xác nhận đăng xuất", "Confirm log out")),
                )
                .into_any_element()
        } else {
            div()
                .id("lock-logout-link")
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .cursor_pointer()
                .hover(move |s| s.text_color(pal.danger_fg))
                .on_click(move |_, _, cx| {
                    view_logout.update(cx, |this, cx| {
                        this.confirm_logout = true;
                        cx.notify();
                    });
                })
                .child(t(
                    lang,
                    "Quên mã khoá? Đăng xuất",
                    "Forgot passcode? Log out",
                ))
                .into_any_element()
        };

        div()
            .id("zaly-lock-screen")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .p(px(20.0))
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .max_w(px(364.0))
                    .rounded(px(Radius::CARD))
                    .bg(pal.sheet_bg())
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(Elevation::sheet(pal.is_dark))
                    .px(px(24.0))
                    .py(px(22.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(12.0))
                    .child(brand_pill)
                    .child(avatar_badge)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::TITLE2))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(name),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .text_color(pal.muted)
                                    .text_center()
                                    .child(t(
                                        lang,
                                        "Nhập mã khoá 4, 6 hoặc 8 số để mở khoá",
                                        "Enter 4, 6, or 8-digit passcode to unlock",
                                    )),
                            ),
                    )
                    .child(
                        div().py(px(2.0)).child(
                            OtpCodeInput::new(&self.pin_input, pal)
                                .size(OtpCodeSize::Large)
                                .disabled(otp_disabled)
                                .error(has_error),
                        ),
                    )
                    .when_some(err_el, |d, el| d.child(el))
                    .child(self.render_keypad(otp_disabled, has_digits, pal, lang))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(8.0))
                            .child(unlock_btn)
                            .when_some(os_unlock_btn, |d, el| d.child(el)),
                    )
                    .child(div().pt(px(2.0)).child(logout_footer)),
            )
            .into_any_element()
    }
}
