//! Screen lock, PIN length, auto-lock slider, and OS biometric unlock settings card.

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{AUTO_LOCK_PRESET_MINUTES, ShellSettings};
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::otp_input::{OtpCodeInput, OtpCodeSize};
use crate::design::primitives::segmented::{SegmentItem, segmented_control};
use crate::design::primitives::stepped_slider::{SteppedSliderStep, stepped_slider};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::super::modal::SettingsModalView;

fn auto_lock_label(mins: u16, lang: Lang) -> &'static str {
    match mins {
        0 => t(lang, "Tắt", "Off"),
        1 => t(lang, "1p", "1m"),
        5 => t(lang, "5p", "5m"),
        15 => t(lang, "15p", "15m"),
        30 => t(lang, "30p", "30m"),
        _ => t(lang, "1g", "1h"),
    }
}

impl SettingsModalView {
    pub(super) fn render_screen_lock_card(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (lock_configured, lock_busy) = {
            let s = AppRegistry::get(cx).session.read(cx);
            (s.app_lock_configured, s.app_lock_busy)
        };
        let lock_shortcut = if cfg!(target_os = "macos") {
            "⌘L"
        } else {
            "Ctrl+L"
        };
        let target_digits = self.pin_length_target;
        let lock_desc = if lock_configured {
            if lang.is_en() {
                format!("4/6/8-digit passcode · Lock anytime with {lock_shortcut}")
            } else {
                format!("Mã khoá 4/6/8 số · Khoá nhanh bằng {lock_shortcut}")
            }
        } else if lang.is_en() {
            format!("{target_digits}-digit passcode · Lock anytime with {lock_shortcut}")
        } else {
            format!("Mã khoá {target_digits} số · Khoá nhanh bằng {lock_shortcut}")
        };
        let view = cx.entity().clone();
        let os_unlock_supported = actions::privacy::is_os_unlock_supported();
        let pin_len_selector = |id_prefix: &'static str| {
            let items: Vec<SegmentItem> = [4usize, 6, 8]
                .into_iter()
                .map(|n| {
                    let v_len = view.clone();
                    SegmentItem {
                        id: ElementId::Name(SharedString::from(format!("{id_prefix}-{n}"))),
                        label: SharedString::from(if lang.is_en() {
                            format!("{n} digits")
                        } else {
                            format!("{n} số")
                        }),
                        icon: None,
                        badge: None,
                        active: target_digits == n,
                        on_select: Box::new(move |_, cx| {
                            v_len.update(cx, |this, cx| this.set_pin_length_target(n, cx));
                        }),
                    }
                })
                .collect();
            segmented_control(items, true, false, pal)
        };

        let lock_pin_row: AnyElement = if !lock_configured {
            let view_set = view.clone();
            div()
                .w_full()
                .px(px(12.0))
                .py(px(10.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .size(px(30.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.surface2)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .flex_shrink_0()
                                        .child(icon(IconKind::Lock, 15.0, pal.muted)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .child(
                                                    div()
                                                        .text_size(pal.fs(13.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.text)
                                                        .child(t(
                                                            lang,
                                                            "Khoá màn hình",
                                                            "Screen lock",
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .px(px(6.0))
                                                        .py(px(1.5))
                                                        .rounded_full()
                                                        .bg(pal.surface3)
                                                        .text_size(pal.fs(10.0))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(pal.muted)
                                                        .child(t(lang, "Chưa bật", "Off")),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .text_size(pal.fs(11.0))
                                                .text_color(pal.muted)
                                                .truncate()
                                                .child(lock_desc),
                                        ),
                                ),
                        )
                        .child(pin_len_selector("set-lock-len-new")),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            OtpCodeInput::new(&self.lock_pin_input, pal)
                                .size(OtpCodeSize::Compact)
                                .disabled(lock_busy),
                        )
                        .child(
                            div()
                                .id("set-lock-enable")
                                .px(px(11.0))
                                .h(px(32.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.accent)
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent_ink)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(lock_busy, |el| el.opacity(0.6))
                                .when(!lock_busy, |el| {
                                    el.cursor_pointer()
                                        .hover(move |s| s.bg(pal.accent2))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            view_set.update(cx, |this, cx| {
                                                this.submit_set_lock_pin(window, cx);
                                            });
                                        })
                                })
                                .child(t(lang, "Tạo mã", "Set PIN")),
                        ),
                )
                .into_any_element()
        } else {
            let view_chg = view.clone();
            let view_dis = view.clone();
            let view_save = view.clone();
            let view_clear = view.clone();
            let view_cancel = view.clone();
            let mut col = div().w_full().flex().flex_col().child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(30.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon(IconKind::Lock, 15.0, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .text_size(pal.fs(13.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.text)
                                                    .child(t(lang, "Khoá màn hình", "Screen lock")),
                                            )
                                            .child(
                                                div()
                                                    .px(px(6.0))
                                                    .py(px(1.5))
                                                    .rounded_full()
                                                    .bg(pal.accent_soft)
                                                    .text_size(pal.fs(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.accent_fg)
                                                    .child(t(lang, "Đang bật", "On")),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(11.0))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(lock_desc),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("set-lock-now")
                                    .px(px(9.0))
                                    .h(px(27.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border())
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_fg)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_hover()))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        actions::privacy::lock_app_now(cx);
                                    })
                                    .child(t(lang, "Khoá ngay", "Lock")),
                            )
                            .child(
                                div()
                                    .id("set-lock-change-toggle")
                                    .px(px(9.0))
                                    .h(px(27.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.text2)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        view_chg.update(cx, |this, cx| {
                                            this.toggle_lock_edit_mode(true, window, cx);
                                        });
                                    })
                                    .child(t(lang, "Đổi mã", "Change")),
                            )
                            .child(
                                div()
                                    .id("set-lock-disable-toggle")
                                    .px(px(9.0))
                                    .h(px(27.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.danger_alpha(if pal.is_dark { 0.12 } else { 0.08 }))
                                    .border_1()
                                    .border_color(pal.danger_alpha(0.28))
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.danger_fg)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.danger_alpha(0.20)))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        view_dis.update(cx, |this, cx| {
                                            this.toggle_lock_edit_mode(false, window, cx);
                                        });
                                    })
                                    .child(t(lang, "Tắt", "Off")),
                            ),
                    ),
            );

            if let Some(is_change) = self.lock_edit_mode {
                let mut fields = div().flex().items_center().gap(px(12.0)).flex_wrap().child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.muted)
                                .child(t(lang, "Mã hiện tại", "Current PIN")),
                        )
                        .child(
                            OtpCodeInput::new(&self.lock_pin_input, pal)
                                .size(OtpCodeSize::Compact)
                                .disabled(lock_busy),
                        ),
                );
                if is_change {
                    fields = fields.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.muted)
                                            .child(t(lang, "Mã mới", "New PIN")),
                                    )
                                    .child(pin_len_selector("set-lock-len-chg")),
                            )
                            .child(
                                OtpCodeInput::new(&self.lock_new_pin_input, pal)
                                    .size(OtpCodeSize::Compact)
                                    .disabled(lock_busy),
                            ),
                    );
                }
                let form = div()
                    .w_full()
                    .px(px(12.0))
                    .pb(px(12.0))
                    .pt(px(2.0))
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap(px(10.0))
                    .flex_wrap()
                    .child(fields)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("set-lock-edit-submit")
                                    .px(px(11.0))
                                    .h(px(32.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if is_change { pal.accent } else { pal.danger })
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_ink)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        if is_change {
                                            view_save.update(cx, |this, cx| {
                                                this.submit_change_lock_pin(window, cx);
                                            });
                                        } else {
                                            view_clear.update(cx, |this, cx| {
                                                this.submit_clear_lock_pin(window, cx);
                                            });
                                        }
                                    })
                                    .child(if is_change {
                                        t(lang, "Lưu mã mới", "Save PIN")
                                    } else {
                                        t(lang, "Xác nhận tắt", "Confirm off")
                                    }),
                            )
                            .child(
                                div()
                                    .id("set-lock-edit-cancel")
                                    .px(px(9.0))
                                    .h(px(32.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.muted)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_cancel.update(cx, |this, cx| {
                                            this.lock_edit_mode = None;
                                            this.clear_lock_otp_inputs(cx);
                                            cx.notify();
                                        });
                                    })
                                    .child(t(lang, "Huỷ", "Cancel")),
                            ),
                    );
                col = col.child(form);
            }
            col.into_any_element()
        };

        let display_mins = self.pending_auto_lock_mins.unwrap_or(cfg.auto_lock_minutes);
        let auto_lock_idx = AUTO_LOCK_PRESET_MINUTES
            .iter()
            .position(|&m| m == display_mins)
            .unwrap_or(0);
        let auto_lock_steps: Vec<SteppedSliderStep> = AUTO_LOCK_PRESET_MINUTES
            .iter()
            .map(|&mins| SteppedSliderStep {
                id: ElementId::Name(SharedString::from(format!("set-autolock-{mins}"))),
                label: SharedString::from(auto_lock_label(mins, lang)),
            })
            .collect();
        let view_autolock = view.clone();

        let auto_lock_row = div()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .border_t_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(30.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon(IconKind::Clock, 15.0, pal.muted)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .child(t(lang, "Tự động khoá", "Auto-lock")),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(11.0))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(if lock_configured {
                                                t(
                                                    lang,
                                                    "Khoá sau thời gian không tương tác",
                                                    "Lock after inactivity",
                                                )
                                            } else {
                                                t(
                                                    lang,
                                                    "Cần tạo mã khoá trước",
                                                    "Set a passcode first",
                                                )
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(2.5))
                            .rounded_full()
                            .bg(if lock_configured && cfg.auto_lock_minutes > 0 {
                                pal.accent_soft
                            } else {
                                pal.surface2
                            })
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if lock_configured && cfg.auto_lock_minutes > 0 {
                                pal.accent_fg
                            } else {
                                pal.muted
                            })
                            .child(auto_lock_label(cfg.auto_lock_minutes, lang)),
                    ),
            )
            .child(stepped_slider(
                "set-autolock-slider",
                &self.auto_lock_slider,
                auto_lock_steps,
                auto_lock_idx,
                !lock_configured,
                pal,
                move |idx, window, cx| {
                    if let Some(&mins) = AUTO_LOCK_PRESET_MINUTES.get(idx) {
                        view_autolock.update(cx, |this, cx| {
                            this.request_auto_lock_minutes(mins, window, cx);
                        });
                    }
                },
            ));

        let os_unlock_row = div()
            .w_full()
            .px(px(12.0))
            .py(px(9.0))
            .border_t_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .size(px(30.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(
                                IconKind::Shield,
                                15.0,
                                if os_unlock_supported && lock_configured {
                                    pal.green
                                } else {
                                    pal.muted
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Mở khoá sinh trắc học / Hệ thống",
                                        "OS Biometric / Native Unlock",
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.muted)
                                    .child(if os_unlock_supported {
                                        t(
                                            lang,
                                            "Sẵn sàng trên màn hình khoá (Touch ID / Windows Hello / Polkit)",
                                            "Available on lock screen (Touch ID / Windows Hello / Polkit)",
                                        )
                                    } else {
                                        t(
                                            lang,
                                            "Không khả dụng trên thiết bị này",
                                            "Unavailable on this device",
                                        )
                                    }),
                            ),
                    ),
            )
            .child(
                div()
                    .px(px(7.0))
                    .py(px(2.0))
                    .rounded_full()
                    .bg(if os_unlock_supported {
                        pal.green_alpha(0.14)
                    } else {
                        pal.surface2
                    })
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if os_unlock_supported {
                        pal.green_fg
                    } else {
                        pal.muted
                    })
                    .child(if os_unlock_supported {
                        t(lang, "Hỗ trợ", "Supported")
                    } else {
                        t(lang, "Không hỗ trợ", "Unsupported")
                    }),
            );

        let mut screen_lock_group = div()
            .w_full()
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(lock_pin_row)
            .child(auto_lock_row)
            .child(os_unlock_row);

        if lock_configured
            && self.lock_edit_mode.is_none()
            && let Some(target_mins) = self.pending_auto_lock_mins
        {
            let target_label = auto_lock_label(target_mins, lang);
            let prompt_title = if lang.is_en() {
                format!("Enter current PIN to change auto-lock to {target_label}")
            } else {
                format!("Nhập mã khoá hiện tại để đổi tự động khoá sang {target_label}")
            };
            let view_submit = view.clone();
            let view_cancel = view.clone();
            let pin_busy = lock_busy || self.pending_auto_lock_verify;
            screen_lock_group = screen_lock_group.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .pb(px(12.0))
                    .pt(px(2.0))
                    .flex()
                    .items_end()
                    .justify_between()
                    .gap(px(10.0))
                    .flex_wrap()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.muted)
                                    .child(prompt_title),
                            )
                            .child(
                                OtpCodeInput::new(&self.lock_pin_input, pal)
                                    .size(OtpCodeSize::Compact)
                                    .disabled(pin_busy),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("set-autolock-pin-submit")
                                    .px(px(11.0))
                                    .h(px(32.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent)
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_ink)
                                    .flex()
                                    .items_center()
                                    .when(pin_busy, |el| el.opacity(0.6))
                                    .when(!pin_busy, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(move |_, window, cx| {
                                                cx.stop_propagation();
                                                view_submit.update(cx, |this, cx| {
                                                    this.submit_auto_lock_pin(window, cx);
                                                });
                                            })
                                    })
                                    .child(t(lang, "Xác nhận", "Confirm")),
                            )
                            .child(
                                div()
                                    .id("set-autolock-pin-cancel")
                                    .px(px(9.0))
                                    .h(px(32.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.muted)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_cancel.update(cx, |this, cx| {
                                            this.pending_auto_lock_mins = None;
                                            this.pending_auto_lock_verify = false;
                                            this.clear_lock_otp_inputs(cx);
                                            cx.notify();
                                        });
                                    })
                                    .child(t(lang, "Huỷ", "Cancel")),
                            ),
                    ),
            );
        }

        screen_lock_group.into_any_element()
    }
}
