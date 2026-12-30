//! Reply preview bar and pending attachment thumbnail strip.

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{PendingAttachment, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{
    AsyncImgProps, render_inline_preview_text, render_local_async_img,
};
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_content_area, mask_flex_text_dots, mask_text_dots, masked_media_placeholder,
};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::view::ComposerView;

impl ComposerView {
    pub(super) fn render_reply_bar(
        &self,
        reply: &domain::Message,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let who = if reply.mine {
            t(lang, "Bạn", "You").to_string()
        } else if reply.sender.trim().is_empty() {
            t(lang, "Người gửi", "Sender").to_string()
        } else {
            reply.sender.clone()
        };
        let snippet = if reply.text.trim().is_empty() {
            t(lang, "[Nội dung]", "[Content]").to_string()
        } else {
            reply.text.clone()
        };
        let who_el = mask_text_dots(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.accent_fg)
                .truncate()
                .child(who)
                .into_any_element(),
            "••••••",
            flags.hide_names && !reply.mine,
            "prv-composer",
            12.0,
            pal.accent_fg,
        );
        let snippet_el = mask_flex_text_dots(
            render_inline_preview_text(&snippet, 12.0, pal.muted, FontWeight::NORMAL, pal, cx),
            "••••••",
            flags.hide_chat,
            "prv-composer",
            12.0,
            pal.muted,
        );

        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(Radius::MD))
            .bg(pal.panel2)
            .border_1()
            .border_color(pal.border)
            .child(
                div()
                    .w(px(3.0))
                    .h(px(30.0))
                    .rounded_full()
                    .bg(pal.accent)
                    .flex_shrink_0(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(who_el)
                    .child(div().w_full().flex().items_center().child(snippet_el)),
            )
            .child(
                div()
                    .id("reply-cancel")
                    .size(px(26.0))
                    .rounded(px(Radius::SM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        actions::chat_send::set_reply_to(None, cx);
                        this.focus_draft(window, cx);
                    }))
                    .child(icon(IconKind::Close, 14.0, pal.muted)),
            )
            .into_any_element()
    }

    pub(super) fn render_attachments_strip(
        &self,
        items: &[PendingAttachment],
        lang: Lang,
        pal: Palette,
        cx: &mut App,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let count_lbl = if lang.is_en() {
            if items.len() == 1 {
                "1 attachment".to_string()
            } else {
                format!("{} attachments", items.len())
            }
        } else {
            format!("{} ảnh/tệp đính kèm", items.len())
        };

        let mut list = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .w_full();

        for (idx, item) in items.iter().enumerate() {
            let tile_inner: AnyElement = if item.is_image && !item.preview_url.is_empty() {
                render_local_async_img(
                    AsyncImgProps {
                        src: &item.preview_url,
                        width_hint: 128,
                        rot: 0,
                        w: 58.0,
                        h: 58.0,
                        radius: 8.0,
                        pal,
                    },
                    cx,
                )
            } else {
                div()
                    .w(px(126.0))
                    .h(px(58.0))
                    .px(px(8.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(IconKind::File, 18.0, pal.accent_fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.text)
                            .truncate()
                            .child(item.name.clone()),
                    )
                    .into_any_element()
            };

            let masked_tile = mask_content_area(
                tile_inner,
                flags.hide_chat,
                "prv-composer",
                0.0,
                Some(masked_media_placeholder(pal, 8.0, 16.0)),
            );

            list = list.child(
                div()
                    .id(SharedString::from(format!("pa-{idx}")))
                    .relative()
                    .flex_shrink_0()
                    .child(masked_tile)
                    .child(
                        div()
                            .id(SharedString::from(format!("pa-rm-{idx}")))
                            .absolute()
                            .top(px(-5.0))
                            .right(px(-6.0))
                            .size(px(20.0))
                            .rounded_full()
                            .bg(pal.danger)
                            .text_color(pal.white())
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::BOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::chat_send::remove_pending_attachment(idx, cx);
                            })
                            .child("×"),
                    ),
            );
        }

        if items.len() < 10 {
            list = list.child(
                div()
                    .id("pa-add-more")
                    .size(px(58.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::chat_send::pick_image(cx);
                    })
                    .child(icon(IconKind::Plus, 18.0, pal.muted)),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(Radius::MD))
            .bg(pal.panel2)
            .border_1()
            .border_color(pal.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.muted)
                            .child(count_lbl),
                    )
                    .child(
                        div()
                            .id("pa-clear-all")
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.danger_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.danger_alpha(0.14)))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::chat_send::clear_pending_attachments(cx);
                            })
                            .child(t(lang, "Xoá tất cả", "Clear all")),
                    ),
            )
            .child(list)
            .into_any_element()
    }
}
