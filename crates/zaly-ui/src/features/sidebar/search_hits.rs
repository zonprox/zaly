//! Empty-query quick filters, recent searches, and message search hit rows.

use std::collections::HashSet;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{AnyElement, AsyncApp, Context, ElementId, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::media_bridge::render_inline_preview_text;
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::empty_state::centered_note;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots};
use crate::design::primitives::section_title::section_title;
use crate::design::primitives::skeleton::render_skeleton_rows;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::entries::push_recent_search;
use super::view::SidebarView;

pub(super) struct EmptySearchProps<'a> {
    pub active_msg_filter: Option<&'static str>,
    pub recent_ids: &'a [String],
    pub all: &'a [domain::Thread],
    pub hidden_uids: &'a HashSet<String>,
    pub unlocked_hidden: &'a HashSet<String>,
    pub global_hits: &'a [(String, domain::Message)],
    pub global_limit: usize,
    pub pal: Palette,
    pub lang: Lang,
}

pub(super) struct HitRowProps<'a> {
    pub idx: usize,
    pub tid: &'a str,
    pub msg: &'a domain::Message,
    pub all: &'a [domain::Thread],
    pub include_reacts: bool,
    pub pal: Palette,
    pub lang: Lang,
}

impl SidebarView {
    pub(super) fn render_empty_query_search(
        &mut self,
        mut scroll: gpui::Stateful<gpui::Div>,
        props: EmptySearchProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let pal = props.pal;
        let lang = props.lang;
        let mentions_on = props.active_msg_filter == Some("mentions");
        let reacts_on = props.active_msg_filter == Some("reactions");

        let filter_section = div()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(section_title(
                t(lang, "Lọc tin nhắn", "Filter messages"),
                pal,
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("search-quick-mentions")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(if mentions_on {
                                pal.accent_soft
                            } else {
                                pal.surface2
                            })
                            .border_1()
                            .border_color(if mentions_on { pal.accent } else { pal.border })
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if mentions_on {
                                pal.accent_fg
                            } else {
                                pal.text2
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                let cur =
                                    AppRegistry::get(cx).conversation.read(cx).search_msg_filter;
                                let next = if cur == Some("mentions") {
                                    None
                                } else {
                                    Some("mentions")
                                };
                                this.trigger_global_msg_filter(next, cx);
                            }))
                            .child(t(lang, "Nhắc bạn", "Mentions")),
                    )
                    .child(
                        div()
                            .id("search-quick-reactions")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(if reacts_on {
                                pal.accent_soft
                            } else {
                                pal.surface2
                            })
                            .border_1()
                            .border_color(if reacts_on { pal.accent } else { pal.border })
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if reacts_on { pal.accent_fg } else { pal.text2 })
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                let cur =
                                    AppRegistry::get(cx).conversation.read(cx).search_msg_filter;
                                let next = if cur == Some("reactions") {
                                    None
                                } else {
                                    Some("reactions")
                                };
                                this.trigger_global_msg_filter(next, cx);
                            }))
                            .child(t(lang, "Biểu cảm", "Reactions")),
                    ),
            );

        if let Some(mode) = props.active_msg_filter {
            scroll = scroll.child(filter_section);
            let visible_filtered: Vec<&(String, domain::Message)> = props
                .global_hits
                .iter()
                .filter(|(tid, _)| {
                    props.unlocked_hidden.contains(tid) || !props.hidden_uids.contains(tid)
                })
                .collect();
            let title_lbl = if mode == "mentions" {
                format!(
                    "{} ({})",
                    t(lang, "Tin nhắn nhắc bạn", "Messages mentioning you"),
                    visible_filtered.len()
                )
            } else {
                format!(
                    "{} ({})",
                    t(lang, "Tin nhắn có biểu cảm", "Messages with reactions"),
                    visible_filtered.len()
                )
            };
            scroll = scroll.child(
                div()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .pb(px(4.0))
                    .child(section_title(title_lbl, pal)),
            );

            let search_loading = AppRegistry::get(cx)
                .conversation
                .read(cx)
                .global_search_loading;
            if search_loading && visible_filtered.is_empty() {
                scroll = scroll.child(render_skeleton_rows(4, pal));
            } else if visible_filtered.is_empty() {
                scroll = scroll.child(centered_note(
                    t(
                        lang,
                        "Chưa có tin nhắn phù hợp trong bộ nhớ cục bộ",
                        "No matching messages in local cache",
                    ),
                    pal,
                ));
            } else {
                let shown_n = props.global_limit.min(visible_filtered.len());
                for (i, (tid, msg)) in visible_filtered.iter().take(shown_n).enumerate() {
                    scroll = scroll.child(self.render_msg_search_hit_row(
                        HitRowProps {
                            idx: i,
                            tid,
                            msg,
                            all: props.all,
                            include_reacts: true,
                            pal,
                            lang,
                        },
                        cx,
                    ));
                }
                if shown_n < visible_filtered.len() {
                    let remain = visible_filtered.len() - shown_n;
                    scroll = scroll.child(self.render_load_more_hits_btn(
                        shown_n,
                        visible_filtered.len(),
                        remain,
                        pal,
                        lang,
                    ));
                }
            }
            return scroll.into_any_element();
        }

        let mut recents: Vec<&domain::Thread> = Vec::new();
        for rid in props.recent_ids {
            if let Some(th) = props.all.iter().find(|x| &x.id == rid && !x.hidden) {
                recents.push(th);
            }
        }
        for th in props.all.iter().filter(|x| !x.hidden) {
            if recents.len() >= 10 {
                break;
            }
            if !recents.iter().any(|r| r.id == th.id) {
                recents.push(th);
            }
        }

        scroll = scroll.child(
            div()
                .px(px(12.0))
                .pt(px(10.0))
                .pb(px(4.0))
                .child(section_title(t(lang, "Tìm gần đây", "Recent"), pal)),
        );

        if recents.is_empty() {
            scroll = scroll.child(centered_note(
                t(
                    lang,
                    "Nhập tên, SĐT hoặc nội dung tin nhắn để tìm",
                    "Enter a name, phone number, or message text to search",
                ),
                pal,
            ));
        } else {
            for th in recents {
                let tid = th.id.clone();
                let mcount = th.member;
                let grp = format!("prv-sr-recent-{}", th.id);
                let av = render_avatar_in_group(&th.avatar, &th.name, 34.0, false, &grp, pal, cx);
                let mut av_box = div().relative().flex_shrink_0().child(av);
                if th.group && mcount > 0 {
                    av_box = av_box.child(
                        div()
                            .absolute()
                            .bottom(px(-2.0))
                            .right(px(-3.0))
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(pal.surface3)
                            .border_1()
                            .border_color(pal.bg2)
                            .text_size(pal.fs(10.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text2)
                            .child(mcount.to_string()),
                    );
                }

                let recent_name = mask_flex_text_dots(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .truncate()
                        .child(th.name.clone())
                        .into_any_element(),
                    "••••••",
                    flags.hide_names,
                    &grp,
                    13.0,
                    pal.text,
                );

                scroll = scroll.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "sr-recent-{}",
                            th.id
                        ))))
                        .group(SharedString::from(grp))
                        .w_full()
                        .px(px(12.0))
                        .py(px(7.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface2))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let tid_sel = tid.clone();
                            AppRegistry::cloned(cx).conversation.update(cx, |c, _| {
                                push_recent_search(c, tid_sel.clone());
                            });
                            this.close_search(window, cx);
                            actions::chat::select_thread(tid_sel, cx);
                        }))
                        .child(av_box)
                        .child(recent_name),
                );
            }
        }

        scroll = scroll.child(filter_section);
        scroll.into_any_element()
    }

    pub(super) fn render_msg_search_hit_row(
        &self,
        props: HitRowProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tid = props.tid;
        let msg = props.msg;
        let pal = props.pal;
        let lang = props.lang;
        let tinfo = props.all.iter().find(|x| x.id == tid);
        let tname = tinfo
            .map(|x| x.name.clone())
            .unwrap_or_else(|| tid.to_string());
        let tavatar = tinfo.map(|x| x.avatar.clone()).unwrap_or_default();
        let offset = local_offset_for(Some(cx));
        let ttime = fmt_rel_time(msg.ts, lang, offset);

        let react_prefix = if props.include_reacts {
            msg.reactions
                .iter()
                .take(3)
                .map(|r| r.emoji.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            String::new()
        };
        let body_text = if msg.text.trim().is_empty() {
            t(lang, "[Nội dung]", "[Content]").to_string()
        } else {
            msg.text.clone()
        };
        let snippet = if !react_prefix.is_empty() {
            format!("{react_prefix} · {body_text}")
        } else {
            body_text
        };

        let flags = AntiPeekFlags::from_app(cx);
        let ts = msg.ts;
        let grp = format!("prv-sr-msg-{}-{tid}-{ts}", props.idx);
        let av = render_avatar_in_group(&tavatar, &tname, 38.0, false, &grp, pal, cx);
        let tid_owned = tid.to_string();
        let mid = msg.id.clone();
        let cid = msg.cli_id.clone();

        let name_el = mask_flex_text_dots(
            div()
                .flex_1()
                .min_w_0()
                .text_size(pal.fs(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .truncate()
                .child(tname)
                .into_any_element(),
            "••••••",
            flags.hide_names,
            &grp,
            13.0,
            pal.text,
        );
        let snippet_el = mask_flex_text_dots(
            render_inline_preview_text(&snippet, 12.0, pal.muted, FontWeight::NORMAL, pal, cx),
            "••••••",
            flags.hide_preview,
            &grp,
            12.0,
            pal.muted,
        );

        div()
            .id(ElementId::Name(SharedString::from(format!(
                "sr-msg-{}-{tid}-{ts}",
                props.idx
            ))))
            .group(SharedString::from(grp))
            .w_full()
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .gap(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface2))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                let tid_sel = tid_owned.clone();
                let mid2 = mid.clone();
                let cid2 = cid.clone();
                AppRegistry::cloned(cx).conversation.update(cx, |c, _| {
                    push_recent_search(c, tid_sel.clone());
                });
                this.close_search(window, cx);
                actions::chat::select_thread_with_highlight(tid_sel, ts, cx);
                cx.spawn(async move |_this, cx: &mut AsyncApp| {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                    cx.update(|cx| {
                        actions::chat_search::jump_to_msg(ts, mid2, cid2, cx);
                    });
                })
                .detach();
            }))
            .child(av)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(name_el)
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.faint)
                                    .child(ttime),
                            ),
                    )
                    .child(div().w_full().flex().items_center().child(snippet_el)),
            )
            .into_any_element()
    }

    pub(super) fn render_load_more_hits_btn(
        &self,
        shown: usize,
        total: usize,
        remain: usize,
        pal: Palette,
        lang: Lang,
    ) -> AnyElement {
        let lbl = if lang.is_en() {
            format!("Load more ({remain} left · {shown}/{total})")
        } else {
            format!("Tải thêm ({remain} còn lại · {shown}/{total})")
        };
        div()
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(8.0))
            .child(
                div()
                    .id("search-load-more-msgs")
                    .w_full()
                    .py(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent_fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                            c.global_msg_search_limit =
                                c.global_msg_search_limit.saturating_add(20);
                            cx.notify();
                        });
                    })
                    .child(lbl),
            )
            .into_any_element()
    }
}
