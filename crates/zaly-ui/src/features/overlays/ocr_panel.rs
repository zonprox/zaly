//! Shared selectable OCR text result panel mounted inside [`LightboxView`] (and as a
//! floating root-layer overlay when triggered directly from a chat message context menu).

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, MouseButton, div, px};
use zalo_domain::i18n::t;
use zaly_state::{AppEvent, AppRegistry, SettingsTab, actions, runtime};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::{dark_palette, palette_from_app};
use crate::design::tokens::{Elevation, Radius, TypeScale};

/// Render the OCR text recognition result overlay when `SettingsStore.ocr_overlay_open` is true.
///
/// When `standalone_modal` is `true`, renders with a soft dismissible backdrop over the main chat
/// shell (only when no Lightbox is open). When `false`, renders docked to the top-right inside
/// the dark Lightbox/Media Viewer stage.
pub fn render_ocr_result_overlay(standalone_modal: bool, cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let (open, busy, text, engine_label, error, lang, has_lightbox, has_active_chat) = {
        let s = reg.settings.read(cx);
        let ov = reg.overlay.read(cx);
        let conv = reg.conversation.read(cx);
        (
            s.ocr_overlay_open,
            s.ocr_overlay_busy,
            s.ocr_overlay_text.clone(),
            s.ocr_overlay_engine.clone(),
            s.ocr_overlay_error.clone(),
            s.lang(),
            ov.lightbox.is_some(),
            conv.active.is_some(),
        )
    };
    if !open {
        return None;
    }
    if standalone_modal && has_lightbox {
        return None;
    }

    let pal = if standalone_modal {
        palette_from_app(cx)
    } else {
        dark_palette()
    };

    let needs_pack_hint = error.to_ascii_lowercase().contains("not installed")
        || error.to_ascii_lowercase().contains("download")
        || error.to_ascii_lowercase().contains("pack");

    let header = div()
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .min_w_0()
                .child(icon(IconKind::Sparkles, 16.0, pal.accent))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(t(lang, "Nhận diện chữ (OCR)", "Recognized text (OCR)")),
                        )
                        .when(!engine_label.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(engine_label.clone()),
                            )
                        }),
                ),
        )
        .child(
            div()
                .id("ocr-overlay-close")
                .size(px(26.0))
                .rounded(px(Radius::SM))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                    actions::ocr::close_ocr_overlay(cx);
                })
                .child(icon(IconKind::Close, 14.0, pal.muted)),
        );

    let body: AnyElement = if busy {
        div()
            .w_full()
            .px(px(16.0))
            .py(px(28.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(icon(IconKind::Sparkles, 20.0, pal.accent))
            .child(
                div()
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(pal.text2)
                    .child(t(
                        lang,
                        "Đang nhận diện chữ cục bộ…",
                        "Running local OCR recognition…",
                    )),
            )
            .into_any_element()
    } else if !error.is_empty() {
        div()
            .w_full()
            .px(px(14.0))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(pal.text2)
                    .child(error.clone()),
            )
            .when(needs_pack_hint, |el| {
                el.child(
                    div()
                        .id("ocr-open-settings-btn")
                        .px(px(12.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent)
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_ink)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.accent2))
                        .on_click(|_, _, cx| {
                            cx.stop_propagation();
                            actions::ocr::close_ocr_overlay(cx);
                            AppRegistry::cloned(cx).overlay.update(cx, |_, cx| {
                                cx.emit(AppEvent::OpenSettingsWindow(Some(
                                    SettingsTab::CaptureOcr,
                                )));
                            });
                        })
                        .child(t(
                            lang,
                            "Mở Cài đặt Chụp ảnh & OCR",
                            "Open Capture & OCR Settings",
                        )),
                )
            })
            .into_any_element()
    } else {
        let mut lines_col = div()
            .id("ocr-text-scroll")
            .w_full()
            .max_h(px(340.0))
            .overflow_y_scroll()
            .px(px(14.0))
            .py(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0));

        for (i, line) in text.lines().enumerate() {
            let line_copy = line.to_string();
            lines_col = lines_col.child(
                div()
                    .id(("ocr-line", i))
                    .w_full()
                    .px(px(6.0))
                    .py(px(3.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if !line_copy.trim().is_empty() {
                            runtime::copy_to_clipboard_with_cx(&line_copy, cx);
                            let reg = AppRegistry::cloned(cx);
                            let l = reg.lang(cx);
                            reg.show_toast(
                                t(l, "Đã sao chép dòng chữ", "Copied text line"),
                                false,
                                cx,
                            );
                        }
                    })
                    .child(if line.is_empty() {
                        " ".to_string()
                    } else {
                        line.to_string()
                    }),
            );
        }

        let text_copy = text.clone();
        let text_insert = text.clone();
        let footer = div()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .border_t_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.0))
            .child(
                div()
                    .id("ocr-copy-all")
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.accent)
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_ink)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent2))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        runtime::copy_to_clipboard_with_cx(&text_copy, cx);
                        let reg = AppRegistry::cloned(cx);
                        let l = reg.lang(cx);
                        reg.show_toast(
                            t(l, "Đã sao chép toàn bộ văn bản", "Copied recognized text"),
                            false,
                            cx,
                        );
                    })
                    .child(icon(IconKind::Copy, 13.0, pal.accent_ink))
                    .child(t(lang, "Sao chép", "Copy")),
            )
            .when(has_active_chat, |el| {
                el.child(
                    div()
                        .id("ocr-insert-chat")
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border_strong)
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let reg = AppRegistry::cloned(cx);
                            let ins = text_insert.clone();
                            reg.composer.update(cx, |_, cx| {
                                cx.emit(AppEvent::ComposerInsertText(ins));
                            });
                            actions::ocr::close_ocr_overlay(cx);
                        })
                        .child(icon(IconKind::Send, 13.0, pal.text))
                        .child(t(lang, "Chèn vào chat", "Insert into Chat")),
                )
            });

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(lines_col)
            .child(footer)
            .into_any_element()
    };

    let card = div()
        .id("ocr-result-card")
        .w(px(360.0))
        .max_w(px(420.0))
        .rounded(px(Radius::LG))
        .bg(pal.popover_bg)
        .border_1()
        .border_color(pal.border_strong)
        .shadow(Elevation::popover(pal.is_dark))
        .overflow_hidden()
        .flex()
        .flex_col()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| cx.stop_propagation())
        .child(header)
        .child(body);

    if standalone_modal {
        Some(
            div()
                .id("ocr-standalone-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .bg(pal.black_alpha(0.38))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                    actions::ocr::close_ocr_overlay(cx);
                })
                .child(card)
                .into_any_element(),
        )
    } else {
        Some(
            div()
                .absolute()
                .top(px(64.0))
                .right(px(18.0))
                .child(card)
                .into_any_element(),
        )
    }
}
