//! Filter toolbar and virtualized list rendering for [`ContactManagerModalView`].

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, div, list, px};
use gpui_component::input::Input;
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, MainTab, actions};

use crate::design::format::{fmt_rel_time, parse_hex_hsla};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::{GroupAvatarProps, render_avatar, render_group_avatar};
use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::is_locked_hidden_thread;
use super::manager_modal::ContactManagerModalView;
use super::manager_queue::ManagedRow;

pub(super) struct ControlsProps<'a> {
    pub mode: usize,
    pub conv_labels: &'a [domain::ConvLabel],
    pub visible_ids: Vec<String>,
    pub filtered_len: usize,
    pub all_visible_selected: bool,
    pub busy: bool,
    pub lang: Lang,
    pub pal: Palette,
}

impl ContactManagerModalView {
    pub(super) fn render_controls(
        &self,
        props: ControlsProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ControlsProps {
            mode,
            conv_labels,
            visible_ids,
            filtered_len,
            all_visible_selected,
            busy,
            lang,
            pal,
        } = props;
        let sort_lbl = match self.sort_mode {
            0 => t(lang, "Sắp xếp: Ít tin nhất", "Sort: Fewest msgs"),
            1 => t(lang, "Sắp xếp: Lâu nhất", "Sort: Oldest activity"),
            2 => t(lang, "Sắp xếp: Nhiều tin nhất", "Sort: Most msgs"),
            _ => t(lang, "Sắp xếp: A → Z", "Sort: A → Z"),
        };
        let presets: &[(&'static str, &'static str, usize)] = if mode == 0 {
            &[
                ("cm-p-0", t(lang, "Tất cả", "All"), 0),
                ("cm-p-1", t(lang, "0 tin nhắn", "0 msgs"), 1),
                ("cm-p-2", t(lang, "Ít (< 10 tin)", "Low (< 10)"), 2),
                ("cm-p-3", t(lang, "> 6 tháng", "> 6m"), 3),
                ("cm-p-4", t(lang, "> 1 năm", "> 1y"), 4),
            ]
        } else {
            &[
                ("cm-p-0", t(lang, "Tất cả", "All"), 0),
                ("cm-p-1", t(lang, "Im ắng > 3T", "> 3m"), 1),
                ("cm-p-2", t(lang, "> 6 tháng", "> 6m"), 2),
                ("cm-p-3", t(lang, "> 1 năm", "> 1y"), 3),
                ("cm-p-4", t(lang, "Mình 0 tin", "My 0 msgs"), 4),
            ]
        };

        let mut preset_row = div().flex().items_center().flex_wrap().gap(px(5.0));
        for &(id, lbl, val) in presets {
            let active = self.filter_preset == val;
            preset_row = preset_row.child(
                div()
                    .id(id)
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(if active {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if active { pal.accent } else { pal.border })
                    .text_size(pal.fs(12.0))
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
                        this.filter_preset = val;
                        this.pending_confirm = None;
                        cx.notify();
                    }))
                    .child(lbl),
            );
        }

        let mut label_row_opt: Option<AnyElement> = None;
        if !conv_labels.is_empty() {
            let mut lrow = div().flex().items_center().flex_wrap().gap(px(5.0));
            let all_lb_active = self.label_filter.is_none();
            lrow = lrow.child(
                div()
                    .id("cm-lb-all")
                    .px(px(8.0))
                    .py(px(2.5))
                    .rounded_full()
                    .bg(if all_lb_active {
                        pal.surface3
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if all_lb_active {
                        pal.border_strong
                    } else {
                        pal.border
                    })
                    .text_size(pal.fs(11.0))
                    .text_color(if all_lb_active { pal.text } else { pal.muted })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.label_filter = None;
                        cx.notify();
                    }))
                    .child(t(lang, "Mọi nhãn", "All labels")),
            );
            for lb in conv_labels {
                let lid = lb.id;
                let active = self.label_filter == Some(lid);
                let dot_c = parse_hex_hsla(&lb.color, pal);
                lrow = lrow.child(
                    div()
                        .id(SharedString::from(format!("cm-lb-{lid}")))
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(if active {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if active { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(11.0))
                        .text_color(if active { pal.accent_fg } else { pal.text2 })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.label_filter = if this.label_filter == Some(lid) {
                                None
                            } else {
                                Some(lid)
                            };
                            cx.notify();
                        }))
                        .child(div().size(px(7.0)).rounded_full().bg(dot_c))
                        .child(lb.text.clone()),
                );
            }
            label_row_opt = Some(lrow.into_any_element());
        }

        let vis_ids_toggle = visible_ids;
        let controls = div()
            .w_full()
            .px(px(16.0))
            .py(px(10.0))
            .bg(pal.panel2)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .child(icon(IconKind::Search, 14.0, pal.muted))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.search_input)
                                        .appearance(false)
                                        .bordered(false)
                                        .cleanable(true),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("cm-sort-btn")
                            .h(px(32.0))
                            .px(px(10.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.sort_mode = (this.sort_mode + 1) % 4;
                                cx.notify();
                            }))
                            .child(sort_lbl),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(preset_row)
                    .child(
                        div()
                            .id("cm-select-all")
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(if all_visible_selected {
                                pal.accent
                            } else {
                                pal.border
                            })
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .when(!busy, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface2))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if all_visible_selected {
                                            for id in &vis_ids_toggle {
                                                this.selected.remove(id);
                                            }
                                        } else {
                                            for id in &vis_ids_toggle {
                                                this.selected.insert(id.clone());
                                            }
                                        }
                                        this.pending_confirm = None;
                                        cx.notify();
                                    }))
                            })
                            .child(render_checkbox(all_visible_selected, !busy, pal))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .child(format!(
                                        "{} ({})",
                                        t(lang, "Chọn tất cả", "Select all"),
                                        filtered_len
                                    )),
                            ),
                    ),
            )
            .when_some(label_row_opt, |el, lrow| el.child(lrow));

        controls.into_any_element()
    }

    pub(super) fn render_rows_body(
        &mut self,
        filtered: Vec<ManagedRow>,
        busy: bool,
        lang: Lang,
        offset: time::UtcOffset,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let body: AnyElement = if self.loading_stats && self.stats.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .py(px(36.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(pal.fs(13.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Đang phân tích lịch sử tương tác từ cơ sở dữ liệu…",
                    "Analyzing interaction history from local database…",
                ))
                .into_any_element()
        } else if filtered.is_empty() {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .py(px(36.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(pal.fs(13.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Không có mục nào khớp bộ lọc hiện tại.",
                    "No items match the current filter.",
                ))
                .into_any_element()
        } else {
            if self.last_list_len != filtered.len() {
                self.last_list_len = filtered.len();
                self.list_state.reset(filtered.len());
            }
            let rows_rc = Rc::new(filtered);
            let selected_rc = Rc::new(self.selected.clone());
            let view_entity = cx.entity().clone();
            let vlist = list(self.list_state.clone(), move |idx, _window, cx| {
                let Some(row) = rows_rc.get(idx) else {
                    return div().into_any_element();
                };
                let hide_names = AntiPeekFlags::from_app(cx).hide_names;
                let checked = selected_rc.contains(&row.id);
                let rid_chk = row.id.clone();
                let rid_chat = row.id.clone();
                let view_click = view_entity.clone();
                let row_is_group = row.is_group;
                let info_member = domain::GroupMember {
                    uid: row.id.clone(),
                    name: row.name.clone(),
                    avatar: row.avatar.clone(),
                    ..Default::default()
                };

                let av = if row.is_group {
                    render_group_avatar(
                        GroupAvatarProps {
                            src: &row.avatar,
                            name: &row.name,
                            member_avatars: &row.member_avatars,
                            member_count: row.member_count,
                            size_px: 38.0,
                            ring_color: pal.surface,
                            pal,
                        },
                        cx,
                    )
                } else {
                    render_avatar(&row.avatar, &row.name, 38.0, row.online, pal, cx)
                };

                let last_str = if row.last_ts > 0 {
                    fmt_rel_time(row.last_ts, lang, offset)
                } else {
                    t(lang, "Chưa có lịch sử cục bộ", "No local history").to_string()
                };

                let stat_line = if row.total_msgs == 0 {
                    format!("0 {} · {}", t(lang, "tin nhắn", "msgs"), last_str)
                } else if row.is_group {
                    format!(
                        "{} {} ({} {}) · {}: {}",
                        row.total_msgs,
                        t(lang, "tin", "msgs"),
                        t(lang, "bạn gửi", "you sent"),
                        row.my_msgs,
                        t(lang, "tin cuối", "last"),
                        last_str
                    )
                } else {
                    format!(
                        "{} {} ({} {} / {} {}) · {}: {}",
                        row.total_msgs,
                        t(lang, "tin", "msgs"),
                        t(lang, "gửi", "sent"),
                        row.my_msgs,
                        t(lang, "nhận", "recv"),
                        row.other_msgs,
                        t(lang, "gần nhất", "last"),
                        last_str
                    )
                };

                let row_hover_grp = format!("cm-row-hover-{idx}-{}", row.id);
                let mut name_line =
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(mask_text_dots(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(row.name.clone())
                                .into_any_element(),
                            "••••••",
                            hide_names,
                            &row_hover_grp,
                            13.0,
                            pal.text,
                        ));
                if row.is_group && row.member_count > 0 {
                    name_line = name_line.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(pal.surface3)
                            .text_size(pal.fs(10.0))
                            .text_color(pal.muted)
                            .flex_shrink_0()
                            .child(format!("{} {}", row.member_count, t(lang, "TV", "mem"))),
                    );
                }
                for (ltxt, lcol) in row.label_names.iter().take(2) {
                    let c = parse_hex_hsla(lcol, pal);
                    name_line = name_line.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            .text_size(pal.fs(10.0))
                            .text_color(pal.text2)
                            .child(div().size(px(6.0)).rounded_full().bg(c))
                            .child(ltxt.clone()),
                    );
                }

                let row_bg = if checked {
                    pal.accent_soft
                } else {
                    pal.surface
                };
                let row_border = if checked { pal.accent } else { pal.border };

                div()
                    .w_full()
                    .px(px(12.0))
                    .pb(px(6.0))
                    .when(idx == 0, |el| el.pt(px(12.0)))
                    .child(
                        div()
                            .id(SharedString::from(format!("cm-row-{idx}-{}", row.id)))
                            .group(SharedString::from(row_hover_grp))
                            .w_full()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(Radius::MD))
                            .bg(row_bg)
                            .border_1()
                            .border_color(row_border)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .when(!busy, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| {
                                        s.bg(if checked {
                                            pal.accent_soft
                                        } else {
                                            pal.surface2
                                        })
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let rid = rid_chk.clone();
                                        view_click.update(cx, |this, cx| {
                                            if this.selected.contains(&rid) {
                                                this.selected.remove(&rid);
                                            } else {
                                                this.selected.insert(rid);
                                            }
                                            this.pending_confirm = None;
                                            cx.notify();
                                        });
                                    })
                            })
                            .child(render_checkbox(checked, !busy, pal))
                            .child(av)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(name_line)
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .text_color(if row.total_msgs == 0 {
                                                pal.amber
                                            } else {
                                                pal.muted
                                            })
                                            .truncate()
                                            .child(stat_line),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .flex_shrink_0()
                                    .when(!row_is_group, |el| {
                                        el.child(
                                            div()
                                                .id(SharedString::from(format!("cm-info-{idx}")))
                                                .size(px(28.0))
                                                .rounded(px(Radius::SM))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(pal.surface3))
                                                .tooltip(move |w, cx| {
                                                    Tooltip::new(t(
                                                        lang,
                                                        "Xem thông tin",
                                                        "View info",
                                                    ))
                                                    .build(w, cx)
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    if is_locked_hidden_thread(&info_member.uid, cx)
                                                    {
                                                        return;
                                                    }
                                                    actions::social::open_person_card(
                                                        info_member.clone(),
                                                        cx,
                                                    );
                                                })
                                                .child(icon(IconKind::Info, 14.5, pal.muted)),
                                        )
                                    })
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("cm-chat-{idx}")))
                                            .size(px(28.0))
                                            .rounded(px(Radius::SM))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.surface3))
                                            .tooltip(move |w, cx| {
                                                Tooltip::new(t(lang, "Mở hội thoại", "Open Chat"))
                                                    .build(w, cx)
                                            })
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                if is_locked_hidden_thread(&rid_chat, cx) {
                                                    return;
                                                }
                                                AppRegistry::cloned(cx).overlay.update(
                                                    cx,
                                                    |o, cx| {
                                                        o.close_modal();
                                                        o.rail_tab = MainTab::Messages;
                                                        cx.notify();
                                                    },
                                                );
                                                actions::chat::select_thread(rid_chat.clone(), cx);
                                            })
                                            .child(icon(IconKind::Chat, 14.5, pal.accent_fg)),
                                    ),
                            ),
                    )
                    .into_any_element()
            })
            .size_full();

            div()
                .id("cm-scroll-list")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(vlist)
                .into_any_element()
        };

        body
    }
}
