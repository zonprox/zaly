//! In-chat message search bar and match result dropdown list.

use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, Context, ElementId, FontWeight, MouseButton, SharedString, div, point,
    px,
};
use gpui_component::Sizable;
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zaly_state::{AppRegistry, actions};

use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::modal_frame::icon_btn;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots, mask_text_dots};
use crate::design::theme::Palette;

use super::pane::ChatPaneView;

impl ChatPaneView {
    pub(super) fn render_search_bar(
        &mut self,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let offset = local_offset_for(Some(cx));
        let reg = AppRegistry::get(cx);
        let (q, hits, idx) = {
            let c = reg.chat.read(cx);
            (
                c.chat_search_q.clone(),
                c.chat_search_hits.clone(),
                c.chat_search_idx,
            )
        };
        let total = hits.len();
        let count_label = if q.trim().is_empty() {
            String::new()
        } else if total == 0 {
            t(lang, "0 kết quả", "0 results").to_string()
        } else {
            format!("{} / {total}", idx.min(total - 1) + 1)
        };

        let show_list = self.search_list_open;

        let mut bar = div()
            .w_full()
            .px(px(12.0))
            .py(px(7.0))
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(icon(IconKind::Search, 14.5, pal.muted))
            .child(
                div().flex_1().min_w(px(0.0)).child(
                    Input::new(&self.chat_search_input)
                        .small()
                        .appearance(false),
                ),
            );

        if !count_label.is_empty() {
            bar = bar.child(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if total == 0 { pal.danger_fg } else { pal.muted })
                    .whitespace_nowrap()
                    .child(count_label),
            );
        }

        bar = bar
            .child(icon_btn(
                "chat-srch-prev",
                IconKind::ChevronUp,
                14.5,
                false,
                pal,
                move |_, cx| {
                    if total > 0 {
                        actions::chat_search::chat_search_step(1, cx);
                    }
                },
            ))
            .child(icon_btn(
                "chat-srch-next",
                IconKind::ChevronDown,
                14.5,
                false,
                pal,
                move |_, cx| {
                    if total > 0 {
                        actions::chat_search::chat_search_step(-1, cx);
                    }
                },
            ));

        if total > 1 {
            bar = bar.child(
                div()
                    .id("chat-srch-list-toggle")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(8.0))
                    .bg(if show_list {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if show_list { pal.accent2 } else { pal.border })
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if show_list { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search_list_open = !this.search_list_open;
                        cx.notify();
                    }))
                    .child(t(lang, "Danh sách", "List")),
            );
        }

        bar = bar.child(icon_btn(
            "chat-srch-close",
            IconKind::Close,
            14.0,
            false,
            pal,
            move |_, cx| {
                AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                    c.chat_search_open = false;
                    c.chat_search_q.clear();
                    c.chat_search_hits.clear();
                    c.chat_search_idx = 0;
                    cx.notify();
                });
            },
        ));

        let mut wrap = div()
            .id("chat-search-floating")
            .absolute()
            .top(px(10.0))
            .right(px(14.0))
            .w(px(380.0))
            .max_w(px(420.0))
            .rounded(px(12.0))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: pal.black_alpha(if pal.is_dark { 0.42 } else { 0.14 }),
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(20.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(bar);

        if show_list && !hits.is_empty() {
            let flags = AntiPeekFlags::from_app(cx);
            let mut list_box = div()
                .id("chat-search-hits-list")
                .w_full()
                .max_h(px(230.0))
                .overflow_y_scroll()
                .bg(pal.surface)
                .border_b_1()
                .border_color(pal.border_strong)
                .px(px(10.0))
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(4.0));

            for (hi, h) in hits.iter().take(8).enumerate() {
                let mid = h.msg_id.clone();
                let cid = h.cli_id.clone();
                let ts = h.ts;
                let who = if h.mine {
                    t(lang, "Bạn", "You").to_string()
                } else if h.sender.is_empty() {
                    t(lang, "Người gửi", "Sender").to_string()
                } else {
                    h.sender.clone()
                };
                let when = fmt_rel_time(ts, lang, offset);
                let snippet: String = h.text.chars().take(96).collect();
                let active_hit = hi == idx;
                let grp = format!("prv-chat-srch-{hi}");
                let who_el = mask_text_dots(
                    div()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .child(who)
                        .into_any_element(),
                    "••••••",
                    flags.hide_names && !h.mine,
                    &grp,
                    11.5,
                    pal.accent_fg,
                );
                let snippet_el = mask_flex_text_dots(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text2)
                        .truncate()
                        .child(snippet)
                        .into_any_element(),
                    "••••••",
                    flags.hide_chat,
                    &grp,
                    12.0,
                    pal.text2,
                );

                list_box = list_box.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "srch-hit-{hi}-{ts}"
                        ))))
                        .group(SharedString::from(grp))
                        .hover(move |s| s.bg(pal.surface3))
                        .w_full()
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(if active_hit {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if active_hit { pal.accent2 } else { pal.border })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.search_list_open = false;
                            AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                                c.chat_search_idx = hi;
                                cx.notify();
                            });
                            actions::chat_search::jump_to_msg(ts, mid.clone(), cid.clone(), cx);
                        }))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(who_el)
                                .child(
                                    div()
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.faint)
                                        .child(when),
                                ),
                        )
                        .child(div().w_full().flex().items_center().child(snippet_el)),
                );
            }
            wrap = wrap.child(list_box);
        }

        wrap.into_any_element()
    }
}
