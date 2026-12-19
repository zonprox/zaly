//! Conversation row, group avatar badge, strangers group row, filter chips, and empty states.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Hsla, MouseButton, SharedString, Window, div, px,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveMenu, AppRegistry, actions};

use crate::design::brand::zaly_brand_mark_opacity;
use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::render_inline_preview_text;
use crate::design::primitives::avatar::{
    GroupAvatarProps, render_avatar_raw, render_group_avatar_raw,
};
use crate::design::primitives::badge::count_badge;
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_avatar_el, mask_content_area, mask_flex_text_dots, mask_text_dots,
};
use crate::design::theme::Palette;
use crate::design::tokens::{Layout, Radius, TypeScale};
use crate::features::chat::reaction::render_reaction_glyph;

use super::entries::{
    format_unread_pill, localize_preview, parse_hex_color, preview_icon_kind, preview_parts,
    push_recent_search, short_sender_name,
};

pub struct ThreadRowProps<'a> {
    pub thread: &'a domain::Thread,
    pub active: bool,
    pub win_active: bool,
    pub label_colors: &'a [String],
    pub id_prefix: &'static str,
    pub from_search: bool,
    pub pal: Palette,
    pub lang: Lang,
}

pub fn render_thread_row(props: ThreadRowProps<'_>, cx: &mut App) -> AnyElement {
    let thread = props.thread;
    let active = props.active;
    let pal = props.pal;
    let lang = props.lang;
    let tid = thread.id.clone();
    let offset = local_offset_for(Some(cx));
    let time = fmt_rel_time(thread.last_ts, lang, offset);

    let sender_prefix = if thread.last.is_empty() || thread.oa {
        String::new()
    } else if thread.last_mine {
        t(lang, "Bạn: ", "You: ").to_string()
    } else if thread.group && !thread.last_sender.is_empty() {
        format!("{}: ", short_sender_name(&thread.last_sender))
    } else {
        String::new()
    };

    let stripped_last = {
        let mut p = thread.last.clone();
        if !sender_prefix.is_empty() {
            loop {
                let mut stripped = false;
                for pat in ["Bạn: ", "You: ", "Bạn:", "You:"] {
                    if let Some(rest) = p.strip_prefix(pat) {
                        p = rest.trim_start().to_string();
                        stripped = true;
                        break;
                    }
                }
                if !stripped && thread.group && !thread.last_sender.is_empty() {
                    let full_s = thread.last_sender.trim();
                    let short_s = short_sender_name(full_s);
                    for name in [full_s, short_s.as_str()] {
                        if !name.is_empty() {
                            let pref_sp = format!("{name}: ");
                            let pref_raw = format!("{name}:");
                            if let Some(rest) = p
                                .strip_prefix(&pref_sp)
                                .or_else(|| p.strip_prefix(&pref_raw))
                            {
                                p = rest.trim_start().to_string();
                                stripped = true;
                                break;
                            }
                        }
                    }
                }
                if !stripped {
                    break;
                }
            }
        }
        p
    };

    let preview_icon = preview_parts(&stripped_last).map(|(ic, _)| preview_icon_kind(ic));
    let preview = if stripped_last.is_empty() {
        if thread.group {
            t(lang, "Nhóm", "Group").to_string()
        } else {
            t(lang, "Chưa có tin nhắn", "No messages yet").to_string()
        }
    } else if let Some(loc) = localize_preview(&stripped_last, lang) {
        loc.to_string()
    } else {
        stripped_last
    };

    let flags = AntiPeekFlags::from_app(cx);
    let hover_group = format!("prv-conv-{tid}");
    let is_online = !thread.group
        && !thread.oa
        && !thread.cloud
        && matches!(thread.presence.as_str(), "online" | "1");
    let has_unread = thread.unread > 0 && !active;

    let avatar_el = render_thread_avatar_in_group(thread, is_online, Some(&hover_group), pal, cx);
    let avatar_btn = div().flex_shrink_0().child(avatar_el);

    let name_color = if active || has_unread {
        pal.text
    } else {
        pal.text2
    };
    let display_name = if thread.cloud {
        t(lang, "Cloud của tôi", "My Cloud").to_string()
    } else {
        thread.name.clone()
    };
    let name_el = div()
        .flex_1()
        .min_w_0()
        .text_size(pal.fs(TypeScale::HEADLINE))
        .font_weight(if has_unread || active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(name_color)
        .truncate()
        .child(display_name)
        .into_any_element();
    let mut name_row =
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(5.0))
            .child(mask_flex_text_dots(
                name_el,
                "••••••",
                flags.hide_names,
                &hover_group,
                TypeScale::HEADLINE,
                name_color,
            ));

    if thread.oa {
        name_row = name_row.child(
            div()
                .px(px(5.0))
                .py(px(1.0))
                .rounded_full()
                .bg(pal.amber_alpha(0.16))
                .text_size(pal.fs(TypeScale::MICRO))
                .font_weight(FontWeight::BOLD)
                .text_color(pal.amber)
                .flex_shrink_0()
                .child("OA"),
        );
    }
    if thread.pinned {
        name_row = name_row.child(icon(IconKind::Pin, 12.0, pal.accent_fg));
    }
    if !time.is_empty() {
        name_row = name_row.child(
            div()
                .flex_shrink_0()
                .text_size(pal.fs(TypeScale::CAPTION))
                .text_color(if has_unread { pal.accent_fg } else { pal.faint })
                .child(time),
        );
    }

    let mut sub_row = div().w_full().flex().items_center().gap(px(5.0));

    for col in props.label_colors {
        sub_row = sub_row.child(
            div()
                .size(px(7.0))
                .rounded_full()
                .flex_shrink_0()
                .bg(parse_hex_color(col, pal.accent)),
        );
    }

    let preview_color = if has_unread { pal.text2 } else { pal.muted };
    let preview_weight = if has_unread {
        FontWeight::MEDIUM
    } else {
        FontWeight::NORMAL
    };
    let mut box_row = div().flex_1().min_w_0().flex().items_center().gap(px(4.0));
    if let Some(ico) = preview_icon {
        box_row = box_row.child(icon(ico, 12.0, pal.muted));
    }
    if !sender_prefix.is_empty() {
        let sender_el = div()
            .flex_shrink_0()
            .child(render_inline_preview_text(
                &sender_prefix,
                TypeScale::CALLOUT,
                preview_color,
                preview_weight,
                cx,
            ))
            .into_any_element();
        box_row = box_row.child(mask_text_dots(
            sender_el,
            "••:",
            flags.hide_preview || (flags.hide_names && !thread.last_mine),
            &hover_group,
            TypeScale::CALLOUT,
            preview_color,
        ));
    }
    let body_el = div()
        .flex_1()
        .min_w_0()
        .child(render_inline_preview_text(
            &preview,
            TypeScale::CALLOUT,
            preview_color,
            preview_weight,
            cx,
        ))
        .into_any_element();
    box_row = box_row.child(mask_flex_text_dots(
        body_el,
        "••••••",
        flags.hide_preview,
        &hover_group,
        TypeScale::CALLOUT,
        preview_color,
    ));
    sub_row = sub_row.child(box_row);

    if thread.muted {
        sub_row = sub_row.child(icon(IconKind::Mute, 12.0, pal.faint));
    }
    if thread.hidden {
        sub_row = sub_row.child(icon(IconKind::EyeOff, 12.0, pal.amber));
    }
    if thread.unread_mention && !active {
        let (m_bg, m_fg) = if thread.muted {
            (pal.surface3, pal.muted)
        } else {
            (pal.accent_soft, pal.accent_fg)
        };
        sub_row = sub_row.child(
            div()
                .px(px(5.0))
                .h(px(18.0))
                .rounded_full()
                .bg(m_bg)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .text_size(pal.fs(TypeScale::MICRO))
                .font_weight(FontWeight::BOLD)
                .text_color(m_fg)
                .child("@"),
        );
    }
    if has_unread {
        let unread_label = format_unread_pill(thread.unread);
        let (bg, fg) = if thread.muted {
            (pal.surface3, pal.muted)
        } else {
            (pal.badge, pal.white())
        };
        sub_row = sub_row.child(count_badge(unread_label, bg, fg, !thread.muted));
    }

    let mut meta_col = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .child(name_row)
        .child(sub_row);

    if let Some((ricon, rwho)) = thread.last_reaction.as_ref().filter(|_| !active) {
        let rx_glyph = mask_content_area(
            render_reaction_glyph(ricon, 14.0, cx),
            flags.hide_preview,
            &hover_group,
            0.0,
            None,
        );
        let rx_who = mask_flex_text_dots(
            div()
                .flex_1()
                .min_w_0()
                .text_size(pal.fs(11.0))
                .text_color(pal.muted)
                .truncate()
                .child(rwho.clone())
                .into_any_element(),
            "••••••",
            flags.hide_preview || flags.hide_names,
            &hover_group,
            11.0,
            pal.muted,
        );
        meta_col = meta_col.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(rx_glyph)
                .child(rx_who),
        );
    }

    let active_bg = if props.win_active {
        pal.accent_soft
    } else {
        pal.hover_subtle
    };
    let row_bg = if active {
        active_bg
    } else {
        gpui::transparent_black()
    };
    let row_border = gpui::transparent_black();
    let hover_bg = if active { active_bg } else { pal.hover_subtle };

    let tid_left = tid.clone();
    let tid_right = tid.clone();
    let from_search = props.from_search;

    div()
        .w_full()
        .h(px(Layout::thread_row_h(pal.ui_scale_pct)))
        .flex_shrink_0()
        .overflow_hidden()
        .px(px(8.0))
        .py(px(2.0))
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "{}-{tid}",
                    props.id_prefix
                ))))
                .group(SharedString::from(hover_group))
                .relative()
                .w_full()
                .h_full()
                .overflow_hidden()
                .px(px(10.0))
                .rounded(px(Radius::MD))
                .bg(row_bg)
                .border_1()
                .border_color(row_border)
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(pal.active_subtle))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let reg = AppRegistry::cloned(cx);
                    reg.overlay.update(cx, |o, cx| {
                        o.close_popovers();
                        cx.notify();
                    });
                    if from_search {
                        reg.conversation.update(cx, |c, cx| {
                            push_recent_search(c, tid_left.clone());
                            c.search_open = false;
                            c.search.clear();
                            c.pin_check_query.clear();
                            c.pin_matched_tids.clear();
                            c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                            c.search_scope = 0;
                            c.search_msg_filter = None;
                            c.global_msg_search_hits.clear();
                            c.global_msg_search_limit = 20;
                            cx.notify();
                        });
                    }
                    actions::chat::select_thread(tid_left.clone(), cx);
                })
                .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                    cx.stop_propagation();
                    let x = f64::from(ev.position.x);
                    let y = f64::from(ev.position.y);
                    let reg = AppRegistry::cloned(cx);
                    reg.overlay.update(cx, |o, cx| {
                        o.active_menu = Some(ActiveMenu::Thread {
                            tid: tid_right.clone(),
                            x,
                            y,
                            mute_sub: false,
                        });
                        cx.notify();
                    });
                })
                .child(avatar_btn)
                .child(meta_col),
        )
        .into_any_element()
}

pub fn render_thread_avatar(
    thread: &domain::Thread,
    is_online: bool,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    render_thread_avatar_in_group(thread, is_online, None, pal, cx)
}

fn render_thread_avatar_in_group(
    thread: &domain::Thread,
    is_online: bool,
    hover_group: Option<&str>,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let flags = AntiPeekFlags::from_app(cx);
    let avatar_src = thread.avatar.trim();
    let has_group_stack = thread.group
        && avatar_src.is_empty()
        && thread.member_avatars.iter().any(|u| !u.trim().is_empty());

    let core_el: AnyElement = if thread.cloud && avatar_src.is_empty() {
        div()
            .size(px(44.0))
            .rounded_full()
            .bg(pal.accent)
            .flex()
            .items_center()
            .justify_center()
            .child(icon(IconKind::Cloud, 22.0, pal.white()))
            .into_any_element()
    } else if has_group_stack {
        render_group_avatar_raw(
            GroupAvatarProps {
                src: avatar_src,
                name: &thread.name,
                member_avatars: &thread.member_avatars,
                member_count: thread.member,
                size_px: 44.0,
                ring_color: pal.bg2,
                pal,
            },
            cx,
        )
    } else {
        render_avatar_raw(
            avatar_src,
            if thread.oa && avatar_src.is_empty() {
                "OA"
            } else {
                &thread.name
            },
            44.0,
            is_online,
            pal,
            cx,
        )
    };

    let mut wrap = div()
        .relative()
        .size(px(44.0))
        .flex_shrink_0()
        .child(core_el);

    if !is_online {
        if thread.oa {
            wrap = wrap.child(
                div()
                    .absolute()
                    .bottom(px(-1.0))
                    .right(px(-1.0))
                    .size(px(16.0))
                    .rounded_full()
                    .bg(pal.amber)
                    .border_2()
                    .border_color(pal.bg2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Check, 9.0, pal.white())),
            );
        } else if thread.group && !has_group_stack {
            wrap = wrap.child(
                div()
                    .absolute()
                    .bottom(px(-1.0))
                    .right(px(-1.0))
                    .size(px(16.0))
                    .rounded_full()
                    .bg(pal.surface3)
                    .border_2()
                    .border_color(pal.bg2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Users, 9.0, pal.text2)),
            );
        } else if thread.cloud && !avatar_src.is_empty() {
            wrap = wrap.child(
                div()
                    .absolute()
                    .bottom(px(-1.0))
                    .right(px(-1.0))
                    .size(px(16.0))
                    .rounded_full()
                    .bg(pal.accent)
                    .border_2()
                    .border_color(pal.bg2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Cloud, 9.0, pal.white())),
            );
        }
    }

    mask_avatar_el(
        wrap.into_any_element(),
        thread.group,
        44.0,
        flags.hide_avatars,
        hover_group,
        pal,
    )
}

pub fn render_strangers_group_row(
    count: usize,
    unread: i64,
    last_ts: i64,
    pinned: bool,
    pal: Palette,
    lang: Lang,
    cx: &App,
) -> AnyElement {
    let offset = local_offset_for(Some(cx));
    let time = fmt_rel_time(last_ts, lang, offset);

    let mut sub_row = div().w_full().flex().items_center().gap(px(6.0)).child(
        div()
            .flex_1()
            .min_w_0()
            .text_size(pal.fs(12.0))
            .text_color(if unread > 0 { pal.text2 } else { pal.muted })
            .truncate()
            .child(format!(
                "{count} · {}",
                t(lang, "Chưa có trong danh bạ", "Not in contacts")
            )),
    );
    if unread > 0 {
        sub_row = sub_row.child(count_badge(
            format_unread_pill(unread),
            pal.badge,
            pal.white(),
            true,
        ));
    }

    let hover_bg = pal.hover_subtle;

    div()
        .w_full()
        .h(px(Layout::thread_row_h(pal.ui_scale_pct)))
        .px(px(7.0))
        .py(px(1.0))
        .child(
            div()
                .id("sidebar-strangers-group-row")
                .w_full()
                .h_full()
                .px(px(10.0))
                .rounded(px(Radius::MD))
                .border_1()
                .border_color(gpui::transparent_black())
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.bg(pal.active_subtle))
                .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                    cx.stop_propagation();
                    let reg = AppRegistry::cloned(cx);
                    let x = f32::from(ev.position.x) as f64;
                    let y = f32::from(ev.position.y) as f64;
                    reg.overlay.update(cx, |o, cx| {
                        o.close_popovers();
                        o.active_menu = Some(ActiveMenu::StrangersGroup { x, y });
                        cx.notify();
                    });
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let reg = AppRegistry::cloned(cx);
                    reg.overlay.update(cx, |o, cx| {
                        o.close_popovers();
                        cx.notify();
                    });
                    reg.conversation.update(cx, |c, cx| {
                        c.stranger_filter = true;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .size(px(44.0))
                        .rounded_full()
                        .bg(pal.amber_alpha(0.16))
                        .border_1()
                        .border_color(pal.amber_alpha(0.32))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(icon(IconKind::Users, 20.0, pal.amber)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(pal.fs(14.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(t(
                                            lang,
                                            "Tin nhắn từ người lạ",
                                            "Stranger Messages",
                                        )),
                                )
                                .when(pinned, |d| {
                                    d.child(icon(IconKind::Pin, 12.0, pal.pin_orange()))
                                })
                                .children((!time.is_empty()).then(|| {
                                    div()
                                        .flex_shrink_0()
                                        .text_size(pal.fs(TypeScale::CAPTION))
                                        .text_color(if unread > 0 {
                                            pal.accent_fg
                                        } else {
                                            pal.faint
                                        })
                                        .child(time)
                                })),
                        )
                        .child(sub_row),
                ),
        )
        .into_any_element()
}

pub fn filter_chip_el(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    dot_color: Option<Hsla>,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let mut chip = div()
        .id(id)
        .px(px(8.0))
        .py(px(4.0))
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
        .text_size(pal.fs(12.0))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active { pal.accent_fg } else { pal.text2 })
        .cursor_pointer()
        .hover(move |s| s.bg(pal.surface3))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        });

    if let Some(c) = dot_color {
        chip = chip.child(div().size(px(7.0)).rounded_full().bg(c).flex_shrink_0());
    }
    chip.child(label.into()).into_any_element()
}

pub fn render_threads_empty_state(
    stranger_mode: bool,
    tab_other: bool,
    no_threads_at_all: bool,
    pal: Palette,
    lang: Lang,
    cx: &App,
) -> AnyElement {
    let title = if stranger_mode {
        t(
            lang,
            "Không có tin nhắn từ người lạ",
            "No stranger messages",
        )
    } else if no_threads_at_all {
        t(lang, "Chưa có hội thoại", "No conversations yet")
    } else if tab_other {
        t(lang, "Không có tin nhắn khác", "No other messages")
    } else {
        t(lang, "Không có hội thoại khớp", "No matching conversations")
    };
    let sub = if stranger_mode {
        t(
            lang,
            "Tin nhắn từ người chưa có trong danh bạ sẽ xuất hiện ở đây.",
            "Messages from people not in your contacts will appear here.",
        )
    } else if tab_other {
        t(
            lang,
            "Hội thoại chuyển sang Khác sẽ xuất hiện ở đây.",
            "Archived conversations will appear here.",
        )
    } else if no_threads_at_all {
        t(
            lang,
            "Bắt đầu trò chuyện mới hoặc đồng bộ lịch sử từ điện thoại.",
            "Start a new chat or sync history from your phone.",
        )
    } else {
        t(
            lang,
            "Thử xoá bộ lọc chưa đọc hoặc thẻ phân loại hiện tại.",
            "Try clearing the unread or label filter.",
        )
    };

    let logo_el = zaly_brand_mark_opacity(44.0, 0.82, pal, cx);

    div()
        .w_full()
        .flex_1()
        .px(px(22.0))
        .py(px(36.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(logo_el)
        .child(
            div()
                .text_size(pal.fs(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text2)
                .text_center()
                .child(title),
        )
        .child(
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .text_center()
                .child(sub),
        )
        .into_any_element()
}
