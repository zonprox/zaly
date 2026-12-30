//! Reminder detail & edit modal (`ReminderDetailModal`).

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, px};
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zaly_state::{AppRegistry, ReminderDetailState, actions};

use crate::design::format::{fmt_time, local_offset_for, now_ms};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::{GlobalModalsView, civil_from_days, close_active_modal};

impl GlobalModalsView {
    pub(super) fn render_reminder_detail_modal(
        &mut self,
        rem: ReminderDetailState,
        lang: Lang,
        pal: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let offset = local_offset_for(Some(cx));
        let key = format!("{}:{}", rem.id, rem.title);
        if self.rem_last_id != key {
            self.rem_last_id = key;
            self.rem_editing = false;
            self.rem_delay_mins = 60;
            self.rem_edit_input
                .update(cx, |inp, cx| inp.set_value(rem.title.clone(), window, cx));
        }

        let ts_ms = if rem.due_ts > 0 { rem.due_ts } else { now_ms() };
        let secs = ts_ms / 1000 + i64::from(offset.whole_seconds());
        let days = secs.div_euclid(86_400);
        let dow = (days + 4).rem_euclid(7);
        let dow_lbl = match dow {
            0 => t(lang, "CHỦ NHẬT", "SUNDAY"),
            1 => t(lang, "THỨ HAI", "MONDAY"),
            2 => t(lang, "THỨ BA", "TUESDAY"),
            3 => t(lang, "THỨ TƯ", "WEDNESDAY"),
            4 => t(lang, "THỨ NĂM", "THURSDAY"),
            5 => t(lang, "THỨ SÁU", "FRIDAY"),
            _ => t(lang, "THỨ BẢY", "SATURDAY"),
        };
        let (_, month, day) = civil_from_days(days);
        let day_str = format!("{day:02}");
        let month_str = if lang.is_en() {
            match month {
                1 => "JAN",
                2 => "FEB",
                3 => "MAR",
                4 => "APR",
                5 => "MAY",
                6 => "JUN",
                7 => "JUL",
                8 => "AUG",
                9 => "SEP",
                10 => "OCT",
                11 => "NOV",
                _ => "DEC",
            }
            .to_string()
        } else {
            format!("THÁNG {month}")
        };

        let created_lbl = if rem.created_ts > 0 {
            format!(
                "{} {} · {}",
                t(lang, "Tạo bởi", "Created by"),
                rem.creator,
                fmt_time(rem.created_ts, offset)
            )
        } else {
            format!("{} {}", t(lang, "Tạo bởi", "Created by"), rem.creator)
        };

        let is_editing = self.rem_editing;
        let rid_del = rem.id.clone();

        let cal_card = div()
            .w(px(82.0))
            .rounded(px(Radius::LG))
            .overflow_hidden()
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .flex_col()
            .items_center()
            .flex_shrink_0()
            .child(
                div()
                    .w_full()
                    .py(px(5.0))
                    .bg(pal.accent)
                    .text_size(pal.fs(10.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.accent_ink)
                    .text_center()
                    .child(dow_lbl),
            )
            .child(
                div()
                    .pt(px(6.0))
                    .text_size(pal.fs(28.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child(day_str),
            )
            .child(
                div()
                    .pb(px(8.0))
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.muted)
                    .child(month_str),
            );

        let info_col: AnyElement = if is_editing {
            let mut chips = div().flex().flex_wrap().gap(px(5.0));
            for (vi_l, en_l, mins) in [
                ("+15p", "+15m", 15i64),
                ("+1 giờ", "+1h", 60),
                ("+3 giờ", "+3h", 180),
                ("Ngày mai", "Tomorrow", 1440),
            ] {
                let on = self.rem_delay_mins == mins;
                let view_m = cx.entity().clone();
                chips = chips.child(
                    div()
                        .id(SharedString::from(format!("rem-ed-m-{mins}")))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded_full()
                        .bg(if on { pal.accent_soft } else { pal.surface2 })
                        .border_1()
                        .border_color(if on { pal.accent } else { pal.border })
                        .text_size(pal.fs(11.0))
                        .text_color(if on { pal.accent_fg } else { pal.text2 })
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            view_m.update(cx, |this, cx| {
                                this.rem_delay_mins = mins;
                                cx.notify();
                            });
                        })
                        .child(t(lang, vi_l, en_l)),
                );
            }
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(Input::new(&self.rem_edit_input))
                .child(chips)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .text_size(pal.fs(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(rem.title.clone()),
                )
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .child(created_lbl),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text2)
                        .child(icon(IconKind::Clock, 13.0, pal.amber))
                        .child(rem.due_text.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .child(icon(IconKind::Refresh, 13.0, pal.muted))
                        .child(rem.repeat_label.clone()),
                )
                .into_any_element()
        };

        let view_edit = cx.entity().clone();
        let view_save = cx.entity().clone();
        let view_cancel_ed = cx.entity().clone();

        let card = div()
            .w(px(460.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Chi tiết nhắc hẹn", "Reminder details"),
                pal,
                move |_, cx| close_active_modal(cx),
            ))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(px(14.0))
                            .child(cal_card)
                            .child(info_col),
                    )
                    .child(
                        div()
                            .pt(px(8.0))
                            .border_t_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(if !rid_del.is_empty() {
                                action_btn(
                                    "rem-del-btn",
                                    t(lang, "Xoá nhắc hẹn", "Delete"),
                                    false,
                                    true,
                                    pal,
                                    move |_, cx| {
                                        actions::productivity::reminder_remove_now(
                                            rid_del.clone(),
                                            cx,
                                        );
                                        close_active_modal(cx);
                                    },
                                )
                            } else {
                                div().into_any_element()
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(action_btn(
                                        "rem-cancel-btn",
                                        if is_editing {
                                            t(lang, "Huỷ", "Cancel")
                                        } else {
                                            t(lang, "Đóng", "Close")
                                        },
                                        false,
                                        false,
                                        pal,
                                        move |_, cx| {
                                            if is_editing {
                                                view_cancel_ed.update(cx, |this, cx| {
                                                    this.rem_editing = false;
                                                    cx.notify();
                                                });
                                            } else {
                                                close_active_modal(cx);
                                            }
                                        },
                                    ))
                                    .child(if is_editing {
                                        action_btn(
                                            "rem-save-btn",
                                            t(lang, "Lưu", "Save"),
                                            true,
                                            false,
                                            pal,
                                            move |_, cx| {
                                                view_save.update(cx, |this, cx| {
                                                    let txt = this
                                                        .rem_edit_input
                                                        .read(cx)
                                                        .value()
                                                        .trim()
                                                        .to_string();
                                                    if !txt.is_empty() {
                                                        let mins = this.rem_delay_mins;
                                                        AppRegistry::cloned(cx).info.update(
                                                            cx,
                                                            |i, _| {
                                                                i.reminder_title = txt;
                                                                i.reminder_delay_mins = mins;
                                                            },
                                                        );
                                                        actions::productivity::reminder_now(cx);
                                                        close_active_modal(cx);
                                                    }
                                                });
                                            },
                                        )
                                    } else {
                                        action_btn(
                                            "rem-edit-btn",
                                            t(lang, "Chỉnh sửa", "Edit"),
                                            true,
                                            false,
                                            pal,
                                            move |_, cx| {
                                                view_edit.update(cx, |this, cx| {
                                                    this.rem_editing = true;
                                                    cx.notify();
                                                });
                                            },
                                        )
                                    }),
                            ),
                    ),
            );

        modal_backdrop(
            "rem-detail-backdrop",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        )
    }
}
