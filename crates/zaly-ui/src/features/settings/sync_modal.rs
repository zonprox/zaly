//! Phone Message History Sync modal (`transfer-sync-v2`).

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Window, div, px, relative};
use zalo_domain::i18n::t;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::Radius;

fn sync_step_chip(label: &'static str, done: bool, active: bool, pal: Palette) -> AnyElement {
    let (bg, fg, border) = if done {
        (
            pal.green_alpha(if pal.is_dark { 0.16 } else { 0.12 }),
            pal.green,
            pal.green_alpha(0.35),
        )
    } else if active {
        (pal.accent_soft, pal.accent_fg, pal.accent_border())
    } else {
        (pal.surface2, pal.muted, pal.border)
    };
    div()
        .flex_1()
        .px(px(8.0))
        .py(px(6.0))
        .rounded(px(Radius::SM))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .text_size(pal.fs(12.0))
        .font_weight(if done || active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .whitespace_nowrap()
        .child(label)
        .into_any_element()
}

fn close_sync_modal(cx: &mut App) {
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        if matches!(o.active_modal, Some(ActiveModal::Sync)) {
            o.close_modal();
            cx.notify();
        }
    });
}

/// Build the Message History Sync dialog (`transfer-sync-v2`).
pub fn render_sync_modal(_window: &mut Window, cx: &mut App) -> AnyElement {
    let reg = AppRegistry::get(cx);
    if !matches!(reg.overlay.read(cx).active_modal, Some(ActiveModal::Sync)) {
        return div().into_any_element();
    }
    let (lang, pal, sync_msg, prog) = {
        let s = reg.settings.read(cx);
        let conv = reg.conversation.read(cx);
        (
            s.lang(),
            palette_of(s),
            conv.sync_msg.clone(),
            conv.sync_progress.clone(),
        )
    };

    let step_idx = if prog.done && prog.error.is_none() {
        3
    } else if prog.phase == "message" || prog.status_code == 5 || prog.messages > 0 {
        2
    } else if prog.status_code == 4 || (prog.running && prog.phase == "conversation") {
        1
    } else {
        0
    };

    let show_bar = prog.running || (prog.done && prog.error.is_none() && prog.percent > 0);

    let progress_meta = if prog.messages > 0 {
        if lang.is_en() {
            format!("{} messages · {} chats", prog.messages, prog.conversations)
        } else {
            format!(
                "{} tin nhắn · {} hội thoại",
                prog.messages, prog.conversations
            )
        }
    } else if prog.conversations > 0 {
        if lang.is_en() {
            format!("{} chats", prog.conversations)
        } else {
            format!("{} hội thoại", prog.conversations)
        }
    } else if prog.running {
        t(
            lang,
            "Đang chờ điện thoại gửi dữ liệu…",
            "Waiting for phone to send data…",
        )
        .to_string()
    } else {
        t(lang, "Hoàn tất", "Completed").to_string()
    };

    let status_display = if !sync_msg.trim().is_empty() {
        sync_msg
    } else if !prog.status.trim().is_empty() {
        prog.status.clone()
    } else {
        t(lang, "Sẵn sàng đồng bộ", "Ready to sync").to_string()
    };

    let pct_f = (prog.percent.min(100) as f32) / 100.0;

    let mut body = div()
        .w_full()
        .p(px(18.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .text_size(pal.fs(12.0))
                .line_height(px(18.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Xác nhận trên Zalo điện thoại để đồng bộ lịch sử.",
                    "Confirm on Zalo mobile to sync message history.",
                )),
        );

    if show_bar {
        body = body.child(
            div()
                .w_full()
                .p(px(12.0))
                .rounded(px(Radius::LG))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(sync_step_chip(
                            t(lang, "1. Xác nhận", "1. Confirm"),
                            step_idx >= 1,
                            step_idx == 0,
                            pal,
                        ))
                        .child(sync_step_chip(
                            t(lang, "2. Chuẩn bị", "2. Prepare"),
                            step_idx >= 2,
                            step_idx == 1,
                            pal,
                        ))
                        .child(sync_step_chip(
                            t(lang, "3. Đang tải tin", "3. Downloading"),
                            step_idx >= 3,
                            step_idx == 2,
                            pal,
                        )),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(7.0))
                        .rounded_full()
                        .bg(pal.surface3)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(pct_f))
                                .rounded_full()
                                .bg(if prog.running { pal.accent } else { pal.green }),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(format!("{}%", prog.percent)),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .child(progress_meta),
                        ),
                ),
        );
    }

    if !show_bar || !status_display.is_empty() {
        body = body.child(
            div()
                .w_full()
                .text_size(pal.fs(12.0))
                .text_color(pal.text2)
                .child(status_display),
        );
    }

    if let Some(err) = prog.error.clone() {
        body = body.child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 }))
                .border_1()
                .border_color(pal.danger_alpha(0.35))
                .text_size(pal.fs(12.0))
                .text_color(pal.danger_fg)
                .child(err),
        );
    }

    let primary_btn: AnyElement = if prog.running {
        div()
            .px(px(13.0))
            .py(px(7.0))
            .rounded(px(Radius::SM))
            .bg(pal.accent)
            .text_color(pal.accent_ink)
            .text_size(pal.fs(12.0))
            .font_weight(FontWeight::MEDIUM)
            .opacity(0.65)
            .child(t(lang, "Đang đồng bộ…", "Syncing…"))
            .into_any_element()
    } else {
        action_btn(
            "sync-start-inc",
            t(lang, "Bắt đầu đồng bộ", "Start Sync"),
            true,
            false,
            pal,
            move |_, cx| {
                actions::sync::sync_start_now(cx);
            },
        )
    };

    let secondary_btn: AnyElement = if prog.running {
        action_btn(
            "sync-cancel",
            t(lang, "Huỷ đồng bộ", "Cancel Sync"),
            false,
            true,
            pal,
            move |_, cx| {
                actions::sync::sync_cancel_now(cx);
            },
        )
    } else {
        action_btn(
            "sync-start-full",
            t(lang, "Đồng bộ lại toàn bộ", "Full Resync"),
            false,
            false,
            pal,
            move |_, cx| {
                actions::sync::sync_start_full_now(cx);
            },
        )
    };

    let close_btn = action_btn(
        "sync-close-btn",
        if prog.running {
            t(lang, "Chạy nền", "Run in Background")
        } else {
            t(lang, "Đóng", "Close")
        },
        false,
        false,
        pal,
        move |_, cx| close_sync_modal(cx),
    );

    let card = div()
        .w(px(460.0))
        .max_w(px(500.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(modal_header(
            t(lang, "Đồng bộ tin nhắn", "Sync messages"),
            pal,
            move |_, cx| close_sync_modal(cx),
        ))
        .child(body)
        .child(
            div()
                .w_full()
                .px(px(16.0))
                .py(px(12.0))
                .border_t_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_end()
                .gap(px(8.0))
                .child(primary_btn)
                .child(secondary_btn)
                .child(close_btn),
        );

    modal_backdrop(
        "sync-modal-backdrop",
        pal,
        move |_, cx| close_sync_modal(cx),
        card,
    )
}
