//! Pinned message bar carousel and expanded dropdown overlay.

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, MouseButton, SharedString, div, px};
use zalo_content::text::links::extract_first_url;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{
    ActiveMenu, ActiveModal, AppRegistry, MsgPreviewModalState, SideCtxMenu, SideCtxTarget, actions,
};

use crate::design::format::{fmt_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::render_inline_preview_text;
use crate::design::primitives::modal_frame::icon_btn;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius};

use super::pane::ChatPaneView;

impl ChatPaneView {
    pub(super) fn render_pinned_bar(
        &mut self,
        items: &[domain::PinnedItem],
        pinned_index: usize,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Option<AnyElement>) {
        let flags = AntiPeekFlags::from_app(cx);
        let offset = local_offset_for(Some(cx));
        let count = items.len();
        let idx = pinned_index.min(count.saturating_sub(1));
        let first = items.get(idx).cloned().unwrap_or_default();
        let raw_title = if first.title.is_empty() {
            t(lang, "Tin nhắn đã ghim", "Pinned message").to_string()
        } else if zalo_content::text::is_e2ee_ciphertext(&first.title) {
            zalo_content::text::e2ee_preview_label(lang).to_string()
        } else {
            first.title.clone()
        };
        let one_line_title: String = raw_title.split_whitespace().collect::<Vec<_>>().join(" ");
        let kicker_el: AnyElement = if !first.sender.is_empty() {
            let sender_lbl = div()
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.accent_fg)
                .truncate()
                .child(first.sender.trim().to_string())
                .into_any_element();
            div()
                .w_full()
                .overflow_hidden()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .child(format!("{} ·", t(lang, "Tin ghim", "Pinned"))),
                )
                .child(mask_flex_text_dots(
                    sender_lbl,
                    "••••••",
                    flags.hide_names,
                    "prv-pinned-bar",
                    10.5,
                    pal.accent_fg,
                ))
                .into_any_element()
        } else {
            div()
                .w_full()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.accent_fg)
                .child(t(lang, "Tin nhắn đã ghim", "Pinned message"))
                .into_any_element()
        };
        let pinned_body_el = mask_flex_text_dots(
            render_inline_preview_text(
                &one_line_title,
                12.0,
                pal.text2,
                FontWeight::NORMAL,
                pal,
                cx,
            ),
            "••••••",
            flags.hide_chat,
            "prv-pinned-bar",
            12.0,
            pal.text2,
        );

        let f_id = first.id.clone();
        let f_mid = first.msg_id.clone();
        let f_cid = first.cli_id.clone();
        let f_ts = first.ts;
        let f_sender = first.sender.clone();
        let f_title = raw_title.clone();

        let f_mid_ctx = f_mid.clone();
        let f_cid_ctx = f_cid.clone();
        let f_sender_ctx = f_sender.clone();
        let f_title_ctx = f_title.clone();
        let f_id_ctx = f_id.clone();

        let main_btn = div()
            .id("chat-pin-main")
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(9.0))
            .px(px(2.0))
            .py(px(1.0))
            .rounded(px(Radius::MENU_ITEM))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.hover_subtle))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if !f_mid.is_empty() || !f_cid.is_empty() || f_ts > 0 {
                    actions::chat_search::jump_to_msg(f_ts, f_mid.clone(), f_cid.clone(), cx);
                } else {
                    let fb = MsgPreviewModalState {
                        title: t(lang, "Tin nhắn đã ghim", "Pinned message").to_string(),
                        sender: f_sender.clone(),
                        body: f_title.clone(),
                        url: extract_first_url(&f_title).unwrap_or_default(),
                        ts: f_ts,
                        hint: t(
                            lang,
                            "Tin ghim nằm trước mốc lịch sử đã đồng bộ trên máy",
                            "Pinned message is older than locally synced history",
                        )
                        .to_string(),
                        restore_item: None,
                    };
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::MsgPreview(Box::new(fb)));
                        cx.notify();
                    });
                }
            })
            .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                cx.stop_propagation();
                let x = f32::from(ev.position.x) as f64;
                let y = f32::from(ev.position.y) as f64;
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    o.active_menu = Some(ActiveMenu::SideCtx(SideCtxMenu {
                        target: SideCtxTarget::Pinned {
                            id: f_id_ctx.clone(),
                            msg_id: f_mid_ctx.clone(),
                            cli_id: f_cid_ctx.clone(),
                            ts: f_ts,
                            sender: f_sender_ctx.clone(),
                            title: f_title_ctx.clone(),
                        },
                        x,
                        y,
                    }));
                    cx.notify();
                });
            })
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Pin, 13.0, pal.accent_fg)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(kicker_el)
                    .child(div().w_full().flex().items_center().child(pinned_body_el)),
            );

        let mut right = div().flex().items_center().gap(px(3.0)).flex_shrink_0();
        if count > 1 {
            let is_exp = self.pinned_expanded;
            let pill_bg = if is_exp {
                pal.accent_alpha(if pal.is_dark { 0.26 } else { 0.18 })
            } else {
                pal.accent_soft
            };
            let pill_border = if is_exp {
                pal.accent_border_strong()
            } else {
                pal.accent_border()
            };
            right = right
                .child(icon_btn(
                    "chat-pin-prev",
                    IconKind::ChevronLeft,
                    14.0,
                    false,
                    pal,
                    move |_, cx| {
                        AppRegistry::cloned(cx).info.update(cx, |info, cx| {
                            let cur = info.pinned_index.min(count.saturating_sub(1));
                            info.pinned_index = if cur == 0 { count - 1 } else { cur - 1 };
                            cx.notify();
                        });
                    },
                ))
                .child(
                    div()
                        .id("chat-pin-expand")
                        .px(px(9.0))
                        .py(px(3.0))
                        .rounded_full()
                        .bg(pill_bg)
                        .border_1()
                        .border_color(pill_border)
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.accent_hover()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.pinned_expanded = !this.pinned_expanded;
                            cx.notify();
                        }))
                        .child(format!("+{count} {}", t(lang, "ghim", "pinned"))),
                )
                .child(icon_btn(
                    "chat-pin-next",
                    IconKind::ChevronRight,
                    14.0,
                    false,
                    pal,
                    move |_, cx| {
                        AppRegistry::cloned(cx).info.update(cx, |info, cx| {
                            let cur = info.pinned_index.min(count.saturating_sub(1));
                            info.pinned_index = (cur + 1) % count;
                            cx.notify();
                        });
                    },
                ));
        }

        if !f_id.is_empty() {
            let topic_id = f_id;
            right = right.child(icon_btn(
                "chat-pin-unpin",
                IconKind::Trash,
                13.0,
                false,
                pal,
                move |_, cx| {
                    actions::message::unpin_msg_now(topic_id.clone(), cx);
                },
            ));
        }

        right = right.child(icon_btn(
            "chat-pin-hide",
            IconKind::Close,
            13.0,
            false,
            pal,
            move |_, cx| {
                AppRegistry::cloned(cx).info.update(cx, |info, cx| {
                    info.pinned_hidden = true;
                    cx.notify();
                });
            },
        ));

        let bar = div()
            .id("pinned-bar")
            .group("prv-pinned-bar")
            .hover(|s| s)
            .w_full()
            .flex_shrink_0()
            .pl(px(14.0))
            .pr(px(12.0))
            .py(px(6.0))
            .bg(pal.pinned_bg)
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(main_btn)
            .child(right)
            .into_any_element();

        let dropdown = if self.pinned_expanded && count > 1 {
            let mut drop = div()
                .id("pinned-expanded-list")
                .group("prv-pinned-drop")
                .hover(|s| s)
                .absolute()
                .top(px(4.0))
                .left(px(12.0))
                .right(px(12.0))
                .occlude()
                .max_h(px(260.0))
                .overflow_y_scroll()
                .bg(pal.popover_bg)
                .border_1()
                .border_color(pal.border_strong)
                .rounded(px(Radius::PANEL))
                .shadow(Elevation::popover(pal.is_dark))
                .p(px(6.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

            for (i, p) in items.iter().enumerate() {
                let mid = p.msg_id.clone();
                let cid = p.cli_id.clone();
                let pts = p.ts;
                let ptitle = if p.title.is_empty() {
                    t(lang, "Tin nhắn đã ghim", "Pinned message").to_string()
                } else if zalo_content::text::is_e2ee_ciphertext(&p.title) {
                    zalo_content::text::e2ee_preview_label(lang).to_string()
                } else {
                    p.title.clone()
                };
                let ptitle_one_line: String =
                    ptitle.split_whitespace().collect::<Vec<_>>().join(" ");
                let active_row = i == idx;
                let time_part = fmt_time(pts, offset);
                let drop_title_el = mask_flex_text_dots(
                    render_inline_preview_text(
                        &ptitle_one_line,
                        13.0,
                        pal.text,
                        FontWeight::MEDIUM,
                        pal,
                        cx,
                    ),
                    "••••••",
                    flags.hide_chat,
                    "prv-pinned-drop",
                    13.0,
                    pal.text,
                );
                let drop_sub_el: AnyElement = if !p.sender.is_empty() {
                    let sender_el = mask_text_dots(
                        div()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.muted)
                            .truncate()
                            .child(p.sender.clone())
                            .into_any_element(),
                        "••••••",
                        flags.hide_names,
                        "prv-pinned-drop",
                        11.0,
                        pal.muted,
                    );
                    div()
                        .w_full()
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(sender_el)
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(pal.fs(11.0))
                                .text_color(pal.muted)
                                .child(format!("· {time_part}")),
                        )
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(pal.fs(11.0))
                        .text_color(pal.muted)
                        .child(time_part)
                        .into_any_element()
                };

                drop = drop.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("pin-drop-{i}"))))
                        .w_full()
                        .overflow_hidden()
                        .px(px(9.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(if active_row {
                            pal.accent_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if active_row {
                                pal.accent_soft
                            } else {
                                pal.hover_subtle
                            })
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.pinned_expanded = false;
                            AppRegistry::cloned(cx).info.update(cx, |info, cx| {
                                info.pinned_index = i;
                                cx.notify();
                            });
                            actions::chat_search::jump_to_msg(pts, mid.clone(), cid.clone(), cx);
                        }))
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .child(icon(IconKind::Pin, 12.5, pal.accent_fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(div().w_full().flex().items_center().child(drop_title_el))
                                .child(drop_sub_el),
                        ),
                );
            }
            Some(drop.into_any_element())
        } else {
            None
        };

        (bar, dropdown)
    }
}
