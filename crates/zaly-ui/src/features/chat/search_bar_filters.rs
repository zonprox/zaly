//! Filter chips (Type, Sender, Time range) and rich hit rows (thumbnail preview + preceding
//! context line) for the in-conversation search bar.

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, MouseButton, SharedString, div, px};
use time::UtcOffset;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::{ChatSearchFilter, SearchHit, SearchMediaKindFilter, SearchTimeFilter};
use zaly_state::{AppRegistry, actions};

use crate::design::format::fmt_rel_time;
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::pane::ChatPaneView;

pub(super) const MAX_RENDERED_HITS: usize = 60;

const TIME_PRESETS: &[(&str, SearchTimeFilter)] = &[
    ("any", SearchTimeFilter::Any),
    ("today", SearchTimeFilter::Today),
    ("7d", SearchTimeFilter::Last7Days),
    ("30d", SearchTimeFilter::Last30Days),
];

pub(super) fn has_active_search_criteria(q: &str, filter: &ChatSearchFilter) -> bool {
    !q.trim().is_empty() || !filter.is_default()
}

pub(super) fn is_visual_hit(hit: &SearchHit) -> bool {
    let preview_src = if !hit.thumb_url.trim().is_empty() {
        hit.thumb_url.trim()
    } else {
        hit.media_url.trim()
    };
    if preview_src.is_empty() {
        return false;
    }
    let mt = hit.msg_type.trim().to_ascii_lowercase();
    matches!(
        mt.as_str(),
        "chat.photo" | "chat.doodle" | "chat.gif" | "chat.video" | "chat.video.msg"
    )
}

pub(super) fn hit_preview_src(hit: &SearchHit) -> &str {
    let thumb = hit.thumb_url.trim();
    if !thumb.is_empty() {
        thumb
    } else {
        hit.media_url.trim()
    }
}

pub(super) fn format_hit_label(hit: &SearchHit, lang: Lang) -> String {
    let trimmed = hit.text.trim();
    if !trimmed.is_empty() {
        return trimmed.chars().take(96).collect();
    }
    let mt = hit.msg_type.trim().to_ascii_lowercase();
    match mt.as_str() {
        "chat.photo" | "chat.doodle" | "chat.gif" => t(lang, "[Ảnh]", "[Photo]").to_string(),
        "chat.video" | "chat.video.msg" => t(lang, "[Video]", "[Video]").to_string(),
        "share.file" | "chat.file" => t(lang, "[Tệp]", "[File]").to_string(),
        "chat.voice" => t(lang, "[Tin nhắn thoại]", "[Voice message]").to_string(),
        _ if !hit.media_url.trim().is_empty() => t(lang, "[Liên kết]", "[Link]").to_string(),
        _ => t(lang, "[Tin nhắn]", "[Message]").to_string(),
    }
}

pub(super) fn format_preceding_label(hit: &SearchHit, lang: Lang) -> Option<String> {
    let pre = hit.preceding_text.trim();
    if pre.is_empty() {
        return None;
    }
    let clipped: String = pre.chars().take(72).collect();
    Some(if lang.is_en() {
        format!("Before: {clipped}")
    } else {
        format!("Trước đó: {clipped}")
    })
}

pub(super) fn sender_dropdown_label(
    selected_uid: Option<&str>,
    senders: &[(String, String)],
    hide_names: bool,
    lang: Lang,
) -> String {
    let Some(uid) = selected_uid.map(str::trim).filter(|s| !s.is_empty()) else {
        return t(lang, "Mọi người gửi", "All senders").to_string();
    };
    if hide_names {
        return "••••••".to_string();
    }
    senders
        .iter()
        .find(|(id, _)| id == uid)
        .map(|(id, name)| {
            if name.trim().is_empty() {
                id.clone()
            } else {
                name.clone()
            }
        })
        .unwrap_or_else(|| uid.to_string())
}

impl ChatPaneView {
    pub(super) fn render_search_filters_bar(
        &mut self,
        filter: &ChatSearchFilter,
        senders: &[(String, String)],
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let mut kinds_row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0));
        for &kind in SearchMediaKindFilter::ALL {
            let active = filter.kind == kind;
            let mut next_filter = filter.clone();
            next_filter.kind = kind;
            let kind_key = match kind {
                SearchMediaKindFilter::All => "all",
                SearchMediaKindFilter::Photo => "photo",
                SearchMediaKindFilter::Video => "video",
                SearchMediaKindFilter::File => "file",
                SearchMediaKindFilter::Link => "link",
                SearchMediaKindFilter::Voice => "voice",
            };
            kinds_row = kinds_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "chat-srch-kind-{kind_key}"
                    ))))
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded_full()
                    .bg(if active {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if active { pal.accent2 } else { pal.border })
                    .text_size(pal.fs(11.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.search_list_open = true;
                        this.search_sender_open = false;
                        actions::chat_search::set_chat_search_filter(next_filter.clone(), cx);
                    }))
                    .child(kind.label(lang)),
            );
        }

        let mut time_row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(4.0));
        for &(tkey, tval) in TIME_PRESETS {
            let active = filter.time == tval;
            let mut next_filter = filter.clone();
            next_filter.time = tval;
            time_row = time_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "chat-srch-time-{tkey}"
                    ))))
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded_full()
                    .bg(if active {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if active { pal.accent2 } else { pal.border })
                    .text_size(pal.fs(11.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.search_list_open = true;
                        this.search_sender_open = false;
                        actions::chat_search::set_chat_search_filter(next_filter.clone(), cx);
                    }))
                    .child(tval.label(lang)),
            );
        }

        let sender_selected = filter
            .sender_uid
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let sender_lbl =
            sender_dropdown_label(filter.sender_uid.as_deref(), senders, hide_names, lang);
        time_row = time_row.child(
            div()
                .id("chat-srch-sender-btn")
                .px(px(8.0))
                .py(px(3.0))
                .rounded_full()
                .bg(if sender_selected || self.search_sender_open {
                    pal.accent_soft
                } else {
                    pal.surface2
                })
                .border_1()
                .border_color(if sender_selected || self.search_sender_open {
                    pal.accent2
                } else {
                    pal.border
                })
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(pal.fs(11.0))
                .font_weight(if sender_selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if sender_selected {
                    pal.accent_fg
                } else {
                    pal.text2
                })
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.search_sender_open = !this.search_sender_open;
                    if this.search_sender_open {
                        actions::chat_search::load_chat_search_senders(cx);
                    }
                    cx.notify();
                }))
                .child(div().max_w(px(108.0)).truncate().child(sender_lbl))
                .child(icon(
                    if self.search_sender_open {
                        IconKind::ChevronUp
                    } else {
                        IconKind::ChevronDown
                    },
                    11.0,
                    pal.muted,
                )),
        );

        let mut wrap = div()
            .w_full()
            .px(px(10.0))
            .py(px(6.0))
            .bg(pal.surface)
            .border_t_1()
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .gap(px(5.0))
            .child(kinds_row)
            .child(time_row);

        if self.search_sender_open {
            let mut sender_list = div()
                .id("chat-srch-sender-list")
                .w_full()
                .max_h(px(150.0))
                .overflow_y_scroll()
                .p(px(4.0))
                .rounded(px(Radius::SM))
                .bg(pal.popover_bg)
                .border_1()
                .border_color(pal.border_strong)
                .flex()
                .flex_col()
                .gap(px(2.0));

            let mut all_filter = filter.clone();
            all_filter.sender_uid = None;
            sender_list = sender_list.child(
                div()
                    .id("chat-srch-sender-all")
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .bg(if !sender_selected {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(if !sender_selected {
                        pal.accent_fg
                    } else {
                        pal.text
                    })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.search_sender_open = false;
                        this.search_list_open = true;
                        actions::chat_search::set_chat_search_filter(all_filter.clone(), cx);
                    }))
                    .child(t(lang, "Mọi người gửi", "All senders"))
                    .when(!sender_selected, |d| {
                        d.child(icon(IconKind::Check, 11.5, pal.accent_fg))
                    }),
            );

            for (idx, (uid, name)) in senders.iter().enumerate() {
                let is_sel = filter.sender_uid.as_deref() == Some(uid.as_str());
                let mut next_filter = filter.clone();
                next_filter.sender_uid = Some(uid.clone());
                let display = if hide_names {
                    "••••••".to_string()
                } else if name.trim().is_empty() {
                    uid.clone()
                } else {
                    name.clone()
                };
                sender_list = sender_list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "chat-srch-sender-{idx}"
                        ))))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(if is_sel {
                            pal.accent_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .text_color(if is_sel { pal.accent_fg } else { pal.text })
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.search_sender_open = false;
                            this.search_list_open = true;
                            actions::chat_search::set_chat_search_filter(next_filter.clone(), cx);
                        }))
                        .child(div().flex_1().min_w_0().truncate().child(display))
                        .when(is_sel, |d| {
                            d.child(icon(IconKind::Check, 11.5, pal.accent_fg))
                        }),
                );
            }
            wrap = wrap.child(sender_list);
        }

        wrap.into_any_element()
    }

    pub(super) fn render_search_hits_list(
        &self,
        hits: &[SearchHit],
        active_idx: usize,
        offset: UtcOffset,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let mut list_box = div()
            .id("chat-search-hits-list")
            .w_full()
            .max_h(px(280.0))
            .overflow_y_scroll()
            .bg(pal.surface)
            .px(px(10.0))
            .py(px(6.0))
            .flex()
            .flex_col()
            .gap(px(5.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        for (hi, h) in hits.iter().take(MAX_RENDERED_HITS).enumerate() {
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
            let snippet = format_hit_label(h, lang);
            let preceding = format_preceding_label(h, lang);
            let active_hit = hi == active_idx;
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

            let thumb_el = if is_visual_hit(h) {
                let preview = if flags.hide_chat {
                    div()
                        .size(px(40.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(pal.surface3)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(IconKind::EyeOff, 14.0, pal.muted))
                        .into_any_element()
                } else {
                    render_async_img(
                        AsyncImgProps {
                            src: hit_preview_src(h),
                            width_hint: 80,
                            rot: 0,
                            w: 40.0,
                            h: 40.0,
                            radius: 6.0,
                            pal,
                        },
                        cx,
                    )
                };
                Some(div().flex_shrink_0().child(preview))
            } else {
                None
            };

            let preceding_el = preceding.map(|line| {
                mask_flex_text_dots(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(pal.fs(11.0))
                        .text_color(pal.muted)
                        .truncate()
                        .child(line)
                        .into_any_element(),
                    "••••••",
                    flags.hide_chat,
                    &grp,
                    11.0,
                    pal.muted,
                )
            });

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
                    .rounded(px(Radius::SM))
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
                        this.search_sender_open = false;
                        AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                            c.chat_search_idx = hi;
                            cx.notify();
                        });
                        actions::chat_search::jump_to_msg(ts, mid.clone(), cid.clone(), cx);
                    }))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when_some(thumb_el, |d, th| d.child(th))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(who_el)
                                    .child(
                                        div()
                                            .text_size(pal.fs(11.0))
                                            .text_color(pal.faint)
                                            .child(when),
                                    ),
                            )
                            .child(div().w_full().flex().items_center().child(snippet_el))
                            .when_some(preceding_el, |d, pre| {
                                d.child(div().w_full().flex().items_center().child(pre))
                            }),
                    ),
            );
        }

        list_box.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_filter_helpers_format_visual_hits_senders_and_preceding_text() {
        let filter = ChatSearchFilter::default();
        assert!(!has_active_search_criteria("   ", &filter));
        assert!(has_active_search_criteria("hello", &filter));

        let photo_filter = ChatSearchFilter {
            kind: SearchMediaKindFilter::Photo,
            ..Default::default()
        };
        assert!(has_active_search_criteria("", &photo_filter));

        let photo_hit = SearchHit {
            msg_type: "chat.photo".into(),
            thumb_url: "https://cdn.example/thumb.jpg".into(),
            preceding_text: "Look at this photo".into(),
            ..Default::default()
        };
        assert!(is_visual_hit(&photo_hit));
        assert_eq!(hit_preview_src(&photo_hit), "https://cdn.example/thumb.jpg");
        assert_eq!(format_hit_label(&photo_hit, Lang::En), "[Photo]");
        assert_eq!(format_hit_label(&photo_hit, Lang::Vi), "[Ảnh]");
        assert_eq!(
            format_preceding_label(&photo_hit, Lang::En).as_deref(),
            Some("Before: Look at this photo")
        );
        assert_eq!(
            format_preceding_label(&photo_hit, Lang::Vi).as_deref(),
            Some("Trước đó: Look at this photo")
        );

        let text_hit = SearchHit {
            msg_type: "webchat".into(),
            text: "Matched message".into(),
            media_url: "https://cdn.example/ignored.jpg".into(),
            ..Default::default()
        };
        assert!(!is_visual_hit(&text_hit));
        assert_eq!(format_hit_label(&text_hit, Lang::En), "Matched message");
        assert_eq!(format_preceding_label(&text_hit, Lang::En), None);

        let senders = vec![("u1".into(), "Alice".into()), ("u2".into(), String::new())];
        assert_eq!(
            sender_dropdown_label(None, &senders, false, Lang::En),
            "All senders"
        );
        assert_eq!(
            sender_dropdown_label(Some("u1"), &senders, false, Lang::En),
            "Alice"
        );
        assert_eq!(
            sender_dropdown_label(Some("u2"), &senders, false, Lang::En),
            "u2"
        );
        assert_eq!(
            sender_dropdown_label(Some("u1"), &senders, true, Lang::En),
            "••••••"
        );
    }
}
