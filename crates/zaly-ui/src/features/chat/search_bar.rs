//! In-chat message search bar, structured filter controls, and match result dropdown list.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, div, px};
use gpui_component::Sizable;
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zaly_state::{AppRegistry, actions};

use crate::design::format::local_offset_for;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::modal_frame::icon_btn;
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius};

use super::pane::ChatPaneView;
use super::search_bar_filters::has_active_search_criteria;

impl ChatPaneView {
    pub(super) fn render_search_bar(
        &mut self,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let offset = local_offset_for(Some(cx));
        let reg = AppRegistry::get(cx);
        let (q, filter, senders, hits, idx) = {
            let c = reg.chat.read(cx);
            (
                c.chat_search_q.clone(),
                c.chat_search_filter.clone(),
                c.chat_search_senders.clone(),
                c.chat_search_hits.clone(),
                c.chat_search_idx,
            )
        };
        let total = hits.len();
        let has_criteria = has_active_search_criteria(&q, &filter);
        let count_label = if !has_criteria {
            String::new()
        } else if total == 0 {
            t(lang, "0 kết quả", "0 results").to_string()
        } else {
            format!("{} / {total}", idx.min(total - 1) + 1)
        };

        let show_list = (self.search_list_open || !filter.is_default()) && !hits.is_empty();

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

        if total > 0 {
            bar = bar.child(
                div()
                    .id("chat-srch-list-toggle")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(Radius::SM))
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
                actions::chat_search::close_chat_search(cx);
            },
        ));

        let filters_bar = self.render_search_filters_bar(&filter, &senders, lang, pal, cx);

        let mut wrap = div()
            .id("chat-search-floating")
            .absolute()
            .top(px(10.0))
            .right(px(14.0))
            .w(px(404.0))
            .max_w(px(440.0))
            .rounded(px(Radius::LG))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(Elevation::floating_bar(pal.is_dark))
            .overflow_hidden()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(bar)
            .child(filters_bar);

        if show_list {
            wrap = wrap.child(self.render_search_hits_list(&hits, idx, offset, lang, pal, cx));
        }

        wrap.into_any_element()
    }
}
