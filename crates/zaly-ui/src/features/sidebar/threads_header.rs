//! Threads pane header: search bar, search scopes, Focused/Other tabs, and label filter chips.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, Focusable, FontWeight, MouseButton, SharedString, div, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::Input;
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, ContactsTab, MainTab, SidebarFilter, actions};

use crate::design::icons::{IconKind, icon, icon_inherited};
use crate::design::primitives::button::{IconButtonStyle, apple_icon_button};
use crate::design::primitives::kbd::kbd_chip;
use crate::design::primitives::popover::{MenuItemOpts, menu_divider, menu_item, popover_surface};
use crate::design::primitives::segmented::{SegmentItem, segmented_control};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::entries::{format_tab_unread, parse_hex_color};
use super::view::SidebarView;

pub(super) struct ThreadsHeaderProps<'a> {
    pub q_raw: &'a str,
    pub q: &'a str,
    pub in_search_mode: bool,
    pub search_scope: usize,
    pub has_hidden_unread: bool,
    pub tab_other: bool,
    pub stranger_mode: bool,
    pub only_unread: bool,
    pub only_groups: bool,
    pub only_pinned: bool,
    pub active_label: Option<i64>,
    pub unread_prior: i64,
    pub unread_other: i64,
    pub labels: &'a [domain::ConvLabel],
    pub pal: Palette,
    pub lang: Lang,
}

impl SidebarView {
    pub(super) fn render_threads_header(
        &mut self,
        props: ThreadsHeaderProps<'_>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let pal = props.pal;
        let lang = props.lang;
        let in_search_mode = props.in_search_mode;

        let search_icon_el: AnyElement = if props.has_hidden_unread {
            div()
                .size(px(22.0))
                .rounded_full()
                .bg(pal.amber_alpha(if pal.is_dark { 0.18 } else { 0.14 }))
                .shadow(Elevation::glow(
                    pal.amber_alpha(if pal.is_dark { 0.48 } else { 0.34 }),
                    8.0,
                    0.0,
                ))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Search, 14.0, pal.amber))
                .into_any_element()
        } else {
            div()
                .size(px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Search, 14.0, pal.muted))
                .into_any_element()
        };

        let search_bg = if pal.is_dark {
            pal.white_alpha(0.06)
        } else {
            pal.black_alpha(0.05)
        };
        let mut search_box = div()
            .id("sidebar-search-box")
            .w_full()
            .min_w_0()
            .h(px(32.0))
            .px(px(10.0))
            .rounded_full()
            .bg(search_bg)
            .border_1()
            .border_color(if in_search_mode {
                pal.accent
            } else {
                pal.line_soft
            })
            .flex()
            .items_center()
            .gap(px(7.0))
            .cursor_text()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    let fh = this.search_input.focus_handle(cx);
                    window.focus(&fh, cx);
                }),
            )
            .child(search_icon_el)
            .child(
                div().flex_1().min_w_0().child(
                    Input::new(&self.search_input)
                        .appearance(false)
                        .bordered(false)
                        .focus_bordered(false)
                        .bg(gpui::transparent_black())
                        .px(px(0.0))
                        .small(),
                ),
            );

        if !props.q_raw.is_empty() {
            search_box = search_box.child(
                div()
                    .id("sidebar-search-clear")
                    .size(px(20.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .active(move |s| s.bg(pal.active_subtle))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Xoá từ khoá", "Clear Search")).build(window, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.clear_search_query(window, cx);
                    }))
                    .child(icon(IconKind::Close, 12.0, pal.muted)),
            );
        } else if !in_search_mode {
            search_box = search_box.child(kbd_chip("K", pal));
        }

        let mut header_bar = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(pal.fs(16.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child(if in_search_mode {
                        t(lang, "Tìm kiếm", "Search")
                    } else {
                        t(lang, "Tin nhắn", "Messages")
                    }),
            );

        if in_search_mode {
            header_bar = header_bar.child(
                div()
                    .id("sidebar-search-close")
                    .px(px(10.0))
                    .h(px(28.0))
                    .rounded_full()
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text2)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_search(window, cx);
                    }))
                    .child(t(lang, "Đóng", "Close")),
            );
        } else {
            let add_friend_btn = apple_icon_button(
                "sidebar-add-friend",
                IconKind::UserPlus,
                IconButtonStyle {
                    icon_size: 16.0,
                    btn_size: 30.0,
                    active: false,
                    capsule: false,
                    tooltip: Some(t(lang, "Thêm bạn", "Add Friend")),
                },
                pal,
                move |_, cx| {
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.rail_tab = MainTab::Contacts;
                        o.contacts_tab = ContactsTab::FindByPhone;
                        cx.notify();
                    });
                },
            );

            let create_group_btn = apple_icon_button(
                "sidebar-create-group",
                IconKind::Users,
                IconButtonStyle {
                    icon_size: 16.0,
                    btn_size: 30.0,
                    active: false,
                    capsule: false,
                    tooltip: Some(t(lang, "Tạo nhóm", "New group")),
                },
                pal,
                move |_, cx| {
                    let reg = AppRegistry::cloned(cx);
                    if reg.social.read(cx).friends.is_empty() {
                        actions::social::load_contacts_now(cx);
                    }
                    reg.overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::CreateGroup);
                        cx.notify();
                    });
                },
            );

            let view_more = cx.entity().clone();
            let more_btn = apple_icon_button(
                "sidebar-threads-more",
                IconKind::MoreHoriz,
                IconButtonStyle {
                    icon_size: 16.0,
                    btn_size: 30.0,
                    active: self.more_menu_open,
                    capsule: false,
                    tooltip: Some(t(lang, "Tuỳ chọn hội thoại", "Conversation options")),
                },
                pal,
                move |_, cx| {
                    view_more.update(cx, |this, cx| {
                        this.more_menu_open = !this.more_menu_open;
                        if this.more_menu_open {
                            this.filter_open = false;
                        }
                        cx.notify();
                    });
                },
            );

            let mut more_wrap = div().relative().child(more_btn);
            if self.more_menu_open {
                let v_mark = cx.entity().clone();
                let v_lbl = cx.entity().clone();
                let pop = popover_surface(224.0, pal)
                    .child(menu_item(
                        "threads-more-mark-all-read",
                        t(lang, "Đánh dấu tất cả đã đọc", "Mark all as read"),
                        MenuItemOpts {
                            icon: Some(IconKind::CheckDouble),
                            ..Default::default()
                        },
                        pal,
                        move |_, cx| {
                            v_mark.update(cx, |this, cx| {
                                this.more_menu_open = false;
                                cx.notify();
                            });
                            actions::conv::mark_all_threads_read(cx);
                        },
                    ))
                    .child(menu_divider(pal))
                    .child(menu_item(
                        "threads-more-manage-labels",
                        t(lang, "Quản lý thẻ phân loại…", "Manage labels…"),
                        MenuItemOpts {
                            icon: Some(IconKind::Tag),
                            ..Default::default()
                        },
                        pal,
                        move |_, cx| {
                            v_lbl.update(cx, |this, cx| {
                                this.more_menu_open = false;
                                cx.notify();
                            });
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::LabelManager);
                                cx.notify();
                            });
                        },
                    ));
                more_wrap = more_wrap.child(
                    gpui::deferred(
                        div()
                            .absolute()
                            .top(px(34.0))
                            .right(px(0.0))
                            .occlude()
                            .child(pop),
                    )
                    .with_priority(60),
                );
            }

            header_bar = header_bar.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(add_friend_btn)
                    .child(create_group_btn)
                    .child(more_wrap),
            );
        }

        let mut head = div()
            .w_full()
            .flex_shrink_0()
            .px(px(14.0))
            .pt(px(13.0))
            .pb(px(9.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(header_bar)
            .child(search_box);

        if in_search_mode {
            if !props.q.is_empty() {
                let mut scope_bar = div().w_full().flex().items_center().gap(px(4.0));
                for (sc_idx, sc_lbl) in [
                    (0usize, t(lang, "Tất cả", "All")),
                    (1, t(lang, "Liên hệ", "Contacts")),
                    (2, t(lang, "Nhóm", "Groups")),
                    (3, t(lang, "Tin nhắn", "Messages")),
                ] {
                    let active = props.search_scope == sc_idx;
                    scope_bar = scope_bar.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "search-scope-{sc_idx}"
                            ))))
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(if active {
                                pal.accent_soft
                            } else {
                                gpui::transparent_black()
                            })
                            .border_1()
                            .border_color(if active {
                                pal.accent_border()
                            } else {
                                gpui::transparent_black()
                            })
                            .text_size(pal.fs(12.0))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active { pal.accent_fg } else { pal.muted })
                            .cursor_pointer()
                            .hover(move |s| {
                                if active {
                                    s
                                } else {
                                    s.bg(pal.surface2).text_color(pal.text)
                                }
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                                    c.search_scope = sc_idx;
                                    cx.notify();
                                });
                            })
                            .child(sc_lbl),
                    );
                }
                head = head.child(scope_bar);
            }
            return head;
        }

        let prior_active = !props.tab_other && !props.stranger_mode;
        let other_active = props.tab_other && !props.stranger_mode;
        let tab_seg = segmented_control(
            vec![
                SegmentItem {
                    id: ElementId::Name("side-tab-prior".into()),
                    label: t(lang, "Ưu tiên", "Focused").into(),
                    icon: None,
                    badge: (props.unread_prior > 0)
                        .then(|| SharedString::from(format_tab_unread(props.unread_prior))),
                    active: prior_active,
                    on_select: Box::new(move |_, cx| {
                        let reg = AppRegistry::cloned(cx);
                        reg.overlay.update(cx, |o, cx| {
                            o.side_tab = SidebarFilter::All;
                            cx.notify();
                        });
                        reg.conversation.update(cx, |c, cx| {
                            c.stranger_filter = false;
                            cx.notify();
                        });
                    }),
                },
                SegmentItem {
                    id: ElementId::Name("side-tab-other".into()),
                    label: t(lang, "Khác", "Other").into(),
                    icon: None,
                    badge: (props.unread_other > 0)
                        .then(|| SharedString::from(format_tab_unread(props.unread_other))),
                    active: other_active,
                    on_select: Box::new(move |_, cx| {
                        let reg = AppRegistry::cloned(cx);
                        reg.overlay.update(cx, |o, cx| {
                            o.side_tab = SidebarFilter::Unread;
                            cx.notify();
                        });
                        reg.conversation.update(cx, |c, cx| {
                            c.stranger_filter = false;
                            cx.notify();
                        });
                    }),
                },
            ],
            true,
            false,
            pal,
        );

        let has_active_filter = props.only_unread
            || props.only_groups
            || props.only_pinned
            || props.active_label.is_some();
        let filter_lit = self.filter_open || has_active_filter;
        let active_label_name = props.active_label.and_then(|id| {
            props
                .labels
                .iter()
                .find(|l| l.id == id)
                .map(|l| l.text.clone())
        });
        let filter_icon = if props.active_label.is_some() {
            IconKind::Tag
        } else {
            IconKind::Filter
        };

        let view_for_pop = cx.entity().clone();
        let mut filter_wrap = div().relative().flex().items_center().gap(px(4.0)).child(
            div()
                .id("side-filter-toggle")
                .h(px(30.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .px(px(9.0))
                .rounded(px(Radius::MD))
                .tooltip(move |window, cx| {
                    Tooltip::new(t(lang, "Phân loại & lọc hội thoại", "Filter & Labels"))
                        .build(window, cx)
                })
                .bg(if filter_lit {
                    pal.accent_soft
                } else {
                    gpui::transparent_black()
                })
                .border_1()
                .border_color(if filter_lit {
                    pal.accent_border()
                } else {
                    gpui::transparent_black()
                })
                .text_size(pal.fs(TypeScale::CALLOUT))
                .font_weight(if filter_lit {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if filter_lit { pal.accent_fg } else { pal.muted })
                .cursor_pointer()
                .hover(move |s| s.bg(pal.hover_subtle).text_color(pal.text))
                .active(move |s| s.bg(pal.active_subtle))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.filter_open = !this.filter_open;
                    if this.filter_open {
                        this.more_menu_open = false;
                    }
                    cx.notify();
                }))
                .child(icon(
                    filter_icon,
                    13.0,
                    if filter_lit { pal.accent_fg } else { pal.muted },
                ))
                .when_some(active_label_name, |d, lbl| {
                    d.child(div().max_w(px(64.0)).truncate().child(lbl))
                }),
        );

        if has_active_filter {
            let v_clear = view_for_pop.clone();
            filter_wrap = filter_wrap.child(
                div()
                    .id("side-filter-quick-clear")
                    .size(px(22.0))
                    .rounded_full()
                    .bg(pal.hover_subtle)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .tooltip(move |w, cx| {
                        Tooltip::new(t(lang, "Xoá bộ lọc", "Clear Filters")).build(w, cx)
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                            c.only_unread = false;
                            c.only_groups = false;
                            c.set_only_pinned(false);
                            c.label_filter = None;
                            cx.notify();
                        });
                        v_clear.update(cx, |this, cx| {
                            this.filter_open = false;
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::Close, 11.0, pal.muted)),
            );
        }

        if self.filter_open {
            let all_on = !has_active_filter;
            let v_all = view_for_pop.clone();
            let v_unr = view_for_pop.clone();
            let v_grp = view_for_pop.clone();
            let v_pin = view_for_pop.clone();
            let v_mgr = view_for_pop.clone();
            let mut pop = popover_surface(224.0, pal)
                .child(menu_item(
                    "filter-pop-all",
                    t(lang, "Tất cả hội thoại", "All conversations"),
                    MenuItemOpts {
                        checked: all_on,
                        ..Default::default()
                    },
                    pal,
                    move |_, cx| {
                        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                            c.only_unread = false;
                            c.only_groups = false;
                            c.set_only_pinned(false);
                            c.label_filter = None;
                            cx.notify();
                        });
                        v_all.update(cx, |this, cx| {
                            this.filter_open = false;
                            cx.notify();
                        });
                    },
                ))
                .child(menu_item(
                    "filter-pop-unread",
                    t(lang, "Chưa đọc", "Unread"),
                    MenuItemOpts {
                        icon: Some(IconKind::Chat),
                        checked: props.only_unread,
                        ..Default::default()
                    },
                    pal,
                    move |_, cx| {
                        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                            c.only_unread = !c.only_unread;
                            cx.notify();
                        });
                        v_unr.update(cx, |this, cx| {
                            this.filter_open = false;
                            cx.notify();
                        });
                    },
                ))
                .child(menu_item(
                    "filter-pop-groups",
                    t(lang, "Nhóm", "Groups"),
                    MenuItemOpts {
                        icon: Some(IconKind::Users),
                        checked: props.only_groups,
                        ..Default::default()
                    },
                    pal,
                    move |_, cx| {
                        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                            c.only_groups = !c.only_groups;
                            cx.notify();
                        });
                        v_grp.update(cx, |this, cx| {
                            this.filter_open = false;
                            cx.notify();
                        });
                    },
                ))
                .child(menu_item(
                    "filter-pop-pinned",
                    t(lang, "Đã ghim", "Pinned"),
                    MenuItemOpts {
                        icon: Some(IconKind::Pin),
                        checked: props.only_pinned,
                        ..Default::default()
                    },
                    pal,
                    move |_, cx| {
                        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                            c.toggle_only_pinned();
                            cx.notify();
                        });
                        v_pin.update(cx, |this, cx| {
                            this.filter_open = false;
                            cx.notify();
                        });
                    },
                ));

            if !props.labels.is_empty() {
                pop = pop.child(menu_divider(pal));
                for lb in props.labels {
                    let lid = lb.id;
                    let is_sel = props.active_label == Some(lid);
                    let dot_col = parse_hex_color(&lb.color, pal.accent);
                    let v_lb = view_for_pop.clone();
                    let grp = SharedString::from(format!("filter-pop-lbl-grp-{lid}"));
                    pop = pop.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "filter-pop-lbl-{lid}"
                            ))))
                            .group(grp.clone())
                            .focusable()
                            .tab_stop(true)
                            .w_full()
                            .min_h(px(28.0))
                            .py(px(4.0))
                            .px(px(8.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .text_size(pal.fs(TypeScale::BODY))
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent).text_color(pal.accent_ink))
                            .active(move |s| {
                                s.bg(pal.accent).text_color(pal.accent_ink).opacity(0.86)
                            })
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                                    c.label_filter = if c.label_filter == Some(lid) {
                                        None
                                    } else {
                                        Some(lid)
                                    };
                                    cx.notify();
                                });
                                v_lb.update(cx, |this, cx| {
                                    this.filter_open = false;
                                    cx.notify();
                                });
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .size(px(8.0))
                                            .rounded_full()
                                            .bg(dot_col)
                                            .flex_shrink_0(),
                                    )
                                    .child(div().truncate().child(lb.text.clone())),
                            )
                            .when(is_sel, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .text_color(pal.accent_fg)
                                        .group_hover(grp, move |s| s.text_color(pal.accent_ink))
                                        .child(icon_inherited(IconKind::Check, 13.0)),
                                )
                            }),
                    );
                }
            }

            pop = pop.child(menu_divider(pal)).child(menu_item(
                "filter-pop-manage",
                t(lang, "Quản lý thẻ phân loại…", "Manage labels…"),
                MenuItemOpts {
                    icon: Some(IconKind::Tag),
                    ..Default::default()
                },
                pal,
                move |_, cx| {
                    v_mgr.update(cx, |this, cx| {
                        this.filter_open = false;
                        cx.notify();
                    });
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::LabelManager);
                        cx.notify();
                    });
                },
            ));

            filter_wrap = filter_wrap.child(
                gpui::deferred(
                    div()
                        .absolute()
                        .top(px(34.0))
                        .right(px(0.0))
                        .occlude()
                        .child(pop),
                )
                .with_priority(60),
            );
        }

        let mut tabs_row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(tab_seg);

        if props.stranger_mode {
            tabs_row = tabs_row.child(
                div()
                    .id("side-stranger-pill")
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(pal.amber_alpha(0.16))
                    .border_1()
                    .border_color(pal.amber_alpha(0.32))
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.amber)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                            c.stranger_filter = false;
                            cx.notify();
                        });
                    })
                    .child(t(lang, "Người lạ", "Strangers"))
                    .child("×"),
            );
        }

        tabs_row = tabs_row.child(div().flex_1()).child(filter_wrap);
        head = head.child(tabs_row);

        head
    }
}
