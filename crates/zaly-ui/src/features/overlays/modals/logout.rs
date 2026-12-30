//! Logout confirmation modal (`LogoutConfirmModal`).

use gpui::prelude::*;
use gpui::{AnyElement, App, div, px};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{AppRegistry, actions};

use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::close_active_modal;

pub(super) fn render_logout_confirm_modal(
    wipe: bool,
    lang: Lang,
    pal: Palette,
    cx: &App,
) -> AnyElement {
    let sess = AppRegistry::get(cx).session.clone();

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
            t(lang, "Đăng xuất", "Log Out"),
            pal,
            move |_, cx| close_active_modal(cx),
        ))
        .child(
            div()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(14.0))
                .child(div().text_size(pal.fs(13.0)).text_color(pal.text2).child(t(
                    lang,
                    "Cần quét mã QR để đăng nhập lại.",
                    "QR scan is required to sign back in.",
                )))
                .child(
                    div()
                        .id("logout-wipe-row")
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            sess.update(cx, |s, cx| {
                                s.logout_wipe = !s.logout_wipe;
                                cx.notify();
                            });
                        })
                        .child(render_checkbox(wipe, true, pal))
                        .child(div().text_size(pal.fs(12.0)).text_color(pal.text).child(t(
                            lang,
                            "Xoá dữ liệu cục bộ trên thiết bị",
                            "Delete local data on this device",
                        ))),
                )
                .child(
                    div()
                        .pt(px(10.0))
                        .border_t_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(action_btn(
                            "logout-cancel",
                            t(lang, "Huỷ", "Cancel"),
                            false,
                            false,
                            pal,
                            move |_, cx| close_active_modal(cx),
                        ))
                        .child(action_btn(
                            "logout-ok",
                            t(lang, "Đăng xuất", "Log Out"),
                            false,
                            true,
                            pal,
                            move |_, cx| {
                                actions::auth::logout_now(cx);
                            },
                        )),
                ),
        );

    modal_backdrop(
        "logout-confirm-backdrop",
        pal,
        move |_, cx| close_active_modal(cx),
        card,
    )
}

/// Accidental-quit guard modal shown on Windows/Linux when pressing `Ctrl+Q`.
pub(super) fn render_quit_confirm_modal(lang: Lang, pal: Palette) -> AnyElement {
    let card = div()
        .w(px(420.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(modal_header(
            t(lang, "Thoát Zaly", "Quit Zaly"),
            pal,
            move |_, cx| close_active_modal(cx),
        ))
        .child(
            div()
                .p(px(16.0))
                .flex()
                .flex_col()
                .gap(px(14.0))
                .child(div().text_size(pal.fs(13.0)).text_color(pal.text2).child(t(
                    lang,
                    "Bạn có chắc muốn thoát hoàn toàn Zaly không?",
                    "Are you sure you want to quit Zaly?",
                )))
                .child(
                    div()
                        .pt(px(10.0))
                        .border_t_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(action_btn(
                            "quit-cancel",
                            t(lang, "Huỷ", "Cancel"),
                            false,
                            false,
                            pal,
                            move |_, cx| close_active_modal(cx),
                        ))
                        .child(action_btn(
                            "quit-ok",
                            t(lang, "Thoát Zaly", "Quit Zaly"),
                            false,
                            true,
                            pal,
                            move |_, cx| {
                                close_active_modal(cx);
                                AppRegistry::cloned(cx).overlay.update(cx, |_, cx| {
                                    cx.emit(zaly_state::AppEvent::QuitApp);
                                });
                            },
                        )),
                ),
        );

    modal_backdrop(
        "quit-confirm-backdrop",
        pal,
        move |_, cx| close_active_modal(cx),
        card,
    )
}
