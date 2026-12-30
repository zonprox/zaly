//! Recalled messages capture & Trash / Hidden messages pane inside the sidebar.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, div, px};
use gpui_component::input::Input;
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::local_offset_for;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::empty_state::render_icon_empty_state;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::trash_cards::{TrashCardProps, render_hidden_threads_section, render_trash_item_card};
use super::view::SidebarView;

struct TrashHeaderProps {
    cur_sub: usize,
    rec_filter: usize,
    recalled_badge_n: usize,
    trash_total: usize,
    pal: Palette,
    lang: Lang,
}

impl SidebarView {
    pub(super) fn render_trash_pane(
        &mut self,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::get(cx);
        let (all_threads, unlocked_hidden) = {
            let conv = reg.conversation.read(cx);
            (conv.threads.clone(), conv.unlocked_hidden.clone())
        };
        let (cache, recalled_all, recalled_total, recalled_has_more, recalled_loading, saved_files) = {
            let c = reg.chat.read(cx);
            (
                c.hidden_msgs_cache.clone(),
                c.recalled_msgs.clone(),
                c.recalled_total,
                c.recalled_has_more,
                c.recalled_loading,
                c.saved_files.clone(),
            )
        };

        let rec_query = self
            .recalled_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let rec_filter = self.recalled_filter_kind;
        let locked_hidden_tids: HashSet<&str> = all_threads
            .iter()
            .filter(|th| th.hidden && !unlocked_hidden.contains(&th.id))
            .map(|th| th.id.as_str())
            .collect();
        let hidden_recalled_n = recalled_all
            .iter()
            .filter(|x| locked_hidden_tids.contains(x.thread_id.as_str()))
            .count();

        let recalled_msgs: Vec<domain::HiddenMsgItem> = recalled_all
            .iter()
            .filter(|x| {
                if locked_hidden_tids.contains(x.thread_id.as_str()) {
                    return false;
                }
                let kind_ok = match rec_filter {
                    1 => x.file_url.is_empty() && x.media_url.is_empty(),
                    2 => {
                        !x.media_url.is_empty()
                            || matches!(x.orig_type.as_str(), "chat.photo" | "chat.video.msg")
                    }
                    3 => {
                        !x.file_url.is_empty()
                            || matches!(x.orig_type.as_str(), "share.file" | "chat.file")
                    }
                    _ => true,
                };
                if !kind_ok {
                    return false;
                }
                if rec_query.is_empty() {
                    return true;
                }
                let tname = all_threads
                    .iter()
                    .find(|t| t.id == x.thread_id)
                    .map(|t| t.name.as_str())
                    .filter(|n| !n.trim().is_empty())
                    .unwrap_or_else(|| x.thread_name.trim());
                tname.to_lowercase().contains(&rec_query)
                    || x.sender.to_lowercase().contains(&rec_query)
                    || x.text.to_lowercase().contains(&rec_query)
                    || x.file_title.to_lowercase().contains(&rec_query)
            })
            .cloned()
            .collect();

        let trashed_msgs: Vec<domain::HiddenMsgItem> = cache
            .iter()
            .filter(|x| {
                (x.trashed || x.hidden) && !locked_hidden_tids.contains(x.thread_id.as_str())
            })
            .cloned()
            .collect();
        let mut hidden_threads: Vec<domain::Thread> = all_threads
            .iter()
            .filter(|th| th.hidden && (!th.pin_protected || unlocked_hidden.contains(&th.id)))
            .cloned()
            .collect();
        hidden_threads.sort_by_key(|t| std::cmp::Reverse(t.last_ts));

        let trash_total = trashed_msgs.len() + hidden_threads.len();
        let cur_sub = self.trash_sub_tab;
        let showing = if cur_sub == 0 {
            &recalled_msgs
        } else {
            &trashed_msgs
        };
        let visible_recalled_loaded = recalled_all.len().saturating_sub(hidden_recalled_n);
        let recalled_badge_n = if !recalled_has_more {
            visible_recalled_loaded
        } else {
            recalled_total
                .saturating_sub(hidden_recalled_n)
                .max(visible_recalled_loaded)
        };

        let head = self.render_trash_header(
            TrashHeaderProps {
                cur_sub,
                rec_filter,
                recalled_badge_n,
                trash_total,
                pal,
                lang,
            },
            cx,
        );

        let scroll_handle_chk = self.trash_scroll.clone();
        let mut list = div()
            .id("sidebar-trash-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.trash_scroll)
            .on_scroll(move |_ev, _window, cx| {
                if cur_sub != 0 {
                    return;
                }
                let max_y = f32::from(scroll_handle_chk.max_offset().y);
                let cur_y = (-f32::from(scroll_handle_chk.offset().y)).max(0.0);
                if max_y > 0.0 && (max_y - cur_y) < 180.0 {
                    let should = {
                        let c = AppRegistry::get(cx).chat.read(cx);
                        c.recalled_has_more && !c.recalled_loading
                    };
                    if should {
                        actions::message_archive::load_recalled_page(false, cx);
                    }
                }
            })
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(6.0));

        let is_empty = if cur_sub == 0 {
            showing.is_empty()
        } else {
            showing.is_empty() && hidden_threads.is_empty()
        };

        if is_empty {
            let (ico, title, sub) = if cur_sub == 0 {
                (
                    IconKind::History,
                    t(lang, "Chưa có tin thu hồi", "No recalled messages"),
                    t(
                        lang,
                        "Tin nhắn thu hồi đã lưu sẽ hiển thị tại đây.",
                        "Captured recalled messages appear here.",
                    ),
                )
            } else {
                (
                    IconKind::Trash,
                    t(lang, "Thùng rác trống", "Trash is empty"),
                    t(
                        lang,
                        "Tin nhắn đã ẩn hoặc chuyển vào thùng rác.",
                        "Hidden or trashed messages appear here.",
                    ),
                )
            };
            list = list.child(render_icon_empty_state(ico, title, sub, pal));
        } else {
            if cur_sub == 1 && !hidden_threads.is_empty() {
                list = render_hidden_threads_section(
                    list,
                    &hidden_threads,
                    &unlocked_hidden,
                    showing.len(),
                    pal,
                    lang,
                    cx,
                );
            }

            let offset = local_offset_for(Some(cx));
            let sidebar_entity = cx.entity().clone();
            let confirm_purge_key = self.trash_confirm_purge_key.clone();
            for (idx, item) in showing.iter().enumerate() {
                if locked_hidden_tids.contains(item.thread_id.as_str()) {
                    continue;
                }
                list = list.child(render_trash_item_card(
                    TrashCardProps {
                        idx,
                        cur_sub,
                        item,
                        all_threads: &all_threads,
                        saved_files: &saved_files,
                        pal,
                        lang,
                        offset,
                        confirm_purge_key: confirm_purge_key.as_deref(),
                        sidebar_entity: sidebar_entity.clone(),
                    },
                    cx,
                ));
            }

            if cur_sub == 0 && (recalled_has_more || recalled_loading) {
                let loaded_cnt = visible_recalled_loaded;
                let more_lbl = if recalled_loading {
                    t(lang, "Đang tải thêm tin thu hồi…", "Loading more recalled…").to_string()
                } else {
                    format!(
                        "{} ({loaded_cnt}/{recalled_badge_n})",
                        t(lang, "Tải thêm tin thu hồi", "Load more recalled")
                    )
                };
                list = list.child(
                    div()
                        .id("recalled-load-more-btn")
                        .w_full()
                        .mt(px(2.0))
                        .py(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if recalled_loading {
                            pal.muted
                        } else {
                            pal.accent_fg
                        })
                        .when(!recalled_loading, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    actions::message_archive::load_recalled_page(false, cx);
                                })
                        })
                        .child(more_lbl),
                );
            }
        }

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(head)
            .child(list)
            .into_any_element()
    }

    fn render_trash_header(
        &mut self,
        props: TrashHeaderProps,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let pal = props.pal;
        let lang = props.lang;
        let cur_sub = props.cur_sub;
        let rec_filter = props.rec_filter;
        let count_lbl = format!(
            "{} {} · {} {}",
            props.recalled_badge_n,
            t(lang, "thu hồi", "recalled"),
            props.trash_total,
            t(lang, "rác", "trash")
        );

        div()
            .w_full()
            .flex_shrink_0()
            .px(px(12.0))
            .py(px(11.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .child(icon(
                                if cur_sub == 0 {
                                    IconKind::History
                                } else {
                                    IconKind::Trash
                                },
                                18.0,
                                pal.accent_fg,
                            ))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(pal.fs(15.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text)
                                            .child(if cur_sub == 0 {
                                                t(lang, "Tin nhắn thu hồi", "Recalled messages")
                                            } else {
                                                t(lang, "Thùng rác", "Trash")
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .text_color(pal.muted)
                                            .child(count_lbl),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .when(cur_sub == 1 && props.trash_total > 0, |row| {
                                if self.trash_confirm_empty {
                                    row.child(
                                        div()
                                            .id("trash-empty-confirm")
                                            .h(px(28.0))
                                            .px(px(10.0))
                                            .rounded_full()
                                            .bg(pal.danger)
                                            .text_size(pal.fs(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.white())
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.danger_alpha(0.86)))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.trash_confirm_empty = false;
                                                actions::message_archive::empty_trash_now(cx);
                                                cx.notify();
                                            }))
                                            .child(t(lang, "Xác nhận xoá", "Confirm empty")),
                                    )
                                    .child(
                                        div()
                                            .id("trash-empty-cancel")
                                            .h(px(28.0))
                                            .px(px(8.0))
                                            .rounded_full()
                                            .bg(pal.surface2)
                                            .text_size(pal.fs(11.0))
                                            .text_color(pal.muted)
                                            .flex()
                                            .items_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.surface3))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.trash_confirm_empty = false;
                                                cx.notify();
                                            }))
                                            .child(t(lang, "Huỷ", "Cancel")),
                                    )
                                } else {
                                    row.child(
                                        div()
                                            .id("trash-empty-btn")
                                            .h(px(28.0))
                                            .px(px(10.0))
                                            .rounded_full()
                                            .bg(pal.danger_alpha(if pal.is_dark {
                                                0.14
                                            } else {
                                                0.10
                                            }))
                                            .border_1()
                                            .border_color(pal.danger_alpha(0.28))
                                            .text_size(pal.fs(11.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.danger_fg)
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.danger_alpha(0.22)))
                                            .tooltip(move |w, cx| {
                                                Tooltip::new(t(
                                                    lang,
                                                    "Dọn sạch toàn bộ tin trong thùng rác",
                                                    "Permanently empty all trashed items",
                                                ))
                                                .build(w, cx)
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.trash_confirm_empty = true;
                                                cx.notify();
                                            }))
                                            .child(icon(IconKind::Trash, 12.0, pal.danger_fg))
                                            .child(t(lang, "Dọn sạch", "Empty")),
                                    )
                                }
                            })
                            .child(
                                div()
                                    .id("trash-refresh-btn")
                                    .size(px(30.0))
                                    .rounded(px(Radius::SM))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(t(
                                            lang,
                                            "Quét lại tin thu hồi & thùng rác",
                                            "Rescan recalled & trash",
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        actions::message_archive::refresh_hidden_msgs_now(cx);
                                    })
                                    .child(icon(IconKind::Refresh, 15.0, pal.text2)),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("trash-sub-0")
                            .flex_1()
                            .py(px(6.0))
                            .px(px(6.0))
                            .rounded(px(Radius::SM))
                            .bg(if cur_sub == 0 {
                                pal.accent_soft
                            } else {
                                pal.surface2
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(if cur_sub == 0 {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if cur_sub == 0 {
                                pal.accent_fg
                            } else {
                                pal.muted
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.trash_sub_tab = 0;
                                cx.notify();
                            }))
                            .child(icon(
                                IconKind::History,
                                13.0,
                                if cur_sub == 0 {
                                    pal.accent_fg
                                } else {
                                    pal.muted
                                },
                            ))
                            .child(format!(
                                "{} ({})",
                                t(lang, "Thu hồi", "Recalled"),
                                props.recalled_badge_n
                            )),
                    )
                    .child(
                        div()
                            .id("trash-sub-1")
                            .flex_1()
                            .py(px(6.0))
                            .px(px(6.0))
                            .rounded(px(Radius::SM))
                            .bg(if cur_sub == 1 {
                                pal.accent_soft
                            } else {
                                pal.surface2
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(if cur_sub == 1 {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if cur_sub == 1 {
                                pal.accent_fg
                            } else {
                                pal.muted
                            })
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.trash_sub_tab = 1;
                                cx.notify();
                            }))
                            .child(icon(
                                IconKind::Trash,
                                13.0,
                                if cur_sub == 1 {
                                    pal.accent_fg
                                } else {
                                    pal.muted
                                },
                            ))
                            .child(format!(
                                "{} ({})",
                                t(lang, "Thùng rác", "Trash"),
                                props.trash_total
                            )),
                    ),
            )
            .when(cur_sub == 0, |el| {
                let chip = |id: &'static str, lbl: &'static str, kind: usize| {
                    let active = rec_filter == kind;
                    div()
                        .id(id)
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded_full()
                        .bg(if active {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if active { pal.accent } else { pal.border })
                        .text_size(pal.fs(11.0))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if active { pal.accent_fg } else { pal.muted })
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.recalled_filter_kind = kind;
                            cx.notify();
                        }))
                        .child(lbl)
                };
                el.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .child(icon(IconKind::Search, 13.0, pal.muted))
                        .child(
                            div().flex_1().min_w_0().child(
                                Input::new(&self.recalled_search_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .cleanable(true),
                            ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(5.0))
                        .child(chip("rec-flt-all", t(lang, "Tất cả", "All"), 0))
                        .child(chip("rec-flt-txt", t(lang, "Văn bản", "Text"), 1))
                        .child(chip("rec-flt-med", t(lang, "Ảnh/Video", "Media"), 2))
                        .child(chip("rec-flt-file", t(lang, "Tệp", "Files"), 3)),
                )
            })
    }
}
