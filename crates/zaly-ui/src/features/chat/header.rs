//! Conversation header with avatar/title/presence, call buttons, search toggle, menu, and info toggle.

use gpui::Role;
use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, div, px};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveMenu, ActiveModal, AppRegistry, actions};

use crate::design::format::presence_text;
use crate::design::icons::{IconKind, icon, icon_inherited};
use crate::design::primitives::avatar::{
    GroupAvatarProps, render_avatar_in_group, render_group_avatar_in_group,
};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::primitives::title_bar::attach_header_drag;
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Layout, Radius};

use super::pane::ChatPaneView;

pub(super) struct ChatHeaderProps<'a> {
    pub tid: &'a str,
    pub thread: Option<&'a domain::Thread>,
    pub is_group: bool,
    pub is_oa: bool,
    pub is_cloud: bool,
    pub typing: bool,
    pub member_total: i64,
    pub loading_chat: bool,
    pub chat_search_open: bool,
    pub chat_menu_open: bool,
    pub show_info: bool,
    pub lang: Lang,
    pub pal: Palette,
}

impl ChatPaneView {
    pub(super) fn render_header(
        &self,
        props: ChatHeaderProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::cloned(cx);
        let pal = props.pal;
        let lang = props.lang;
        let tid = props.tid;
        let thread = props.thread;
        let is_group = props.is_group;
        let is_oa = props.is_oa;
        let is_cloud = props.is_cloud;
        let member_total = props.member_total;

        let title = if is_cloud {
            zalo_domain::model::resolve_cloud_display_name(
                thread.map(|x| x.name.as_str()).unwrap_or(""),
                tid,
            )
        } else {
            thread
                .map(|x| x.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| tid.to_string())
        };
        let avatar = thread.map(|x| x.avatar.clone()).unwrap_or_default();

        let is_online = !is_oa
            && !is_group
            && matches!(thread.map(|x| x.presence.as_str()), Some("online" | "1"));

        let sub = if is_oa {
            t(lang, "Tài khoản OA", "Official Account").to_string()
        } else if is_cloud {
            t(lang, "Lưu trữ cá nhân", "Personal Storage").to_string()
        } else if is_group {
            if member_total > 0 {
                if lang.is_en() {
                    if member_total == 1 {
                        "1 member".to_string()
                    } else {
                        format!("{member_total} members")
                    }
                } else {
                    format!("{member_total} thành viên")
                }
            } else {
                thread.map(|x| x.presence.clone()).unwrap_or_default()
            }
        } else if is_online {
            t(lang, "Đang hoạt động", "Online").to_string()
        } else {
            let raw_p = thread.map(|x| x.presence.as_str()).unwrap_or("");
            let mapped = presence_text(raw_p, lang);
            if !mapped.is_empty() {
                mapped.to_string()
            } else if raw_p.starts_with("Truy cập")
                || raw_p.starts_with("Active ")
                || raw_p.starts_with("Last seen ")
            {
                raw_p.to_string()
            } else {
                String::new()
            }
        };

        let flags = AntiPeekFlags::from_app(cx);
        let tid_open = tid.to_string();
        let avatar_sz = if is_group { 40.0 } else { 36.0 };
        let header_member_avatars: Vec<String> = {
            let gi = &reg.info.read(cx).group_info;
            if gi.id == tid && !gi.member_avatars.is_empty() {
                gi.member_avatars.clone()
            } else {
                thread.map(|x| x.member_avatars.clone()).unwrap_or_default()
            }
        };
        let header_avatar_el = if is_cloud && avatar.trim().is_empty() {
            div()
                .size(px(avatar_sz))
                .flex_shrink_0()
                .rounded_full()
                .bg(pal.accent)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(IconKind::Cloud, 18.0, pal.white()))
                .into_any_element()
        } else if is_group {
            render_group_avatar_in_group(
                GroupAvatarProps {
                    src: &avatar,
                    name: &title,
                    member_avatars: &header_member_avatars,
                    member_count: member_total,
                    size_px: avatar_sz,
                    ring_color: pal.bg2,
                    pal,
                },
                "prv-chat-header",
                cx,
            )
        } else {
            render_avatar_in_group(
                &avatar,
                &title,
                avatar_sz,
                is_online,
                "prv-chat-header",
                pal,
                cx,
            )
        };

        let title_el = mask_text_dots(
            div()
                .w_full()
                .text_size(pal.fs(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .truncate()
                .child(title.clone())
                .into_any_element(),
            "••••••",
            flags.hide_names,
            "prv-chat-header",
            14.5,
            pal.text,
        );

        let id_btn = div()
            .id("chat-header-id")
            .group("prv-chat-header")
            .flex()
            .items_center()
            .gap(px(10.0))
            .min_w(px(0.0))
            .px(px(4.0))
            .py(px(3.0))
            .rounded(px(Radius::MD))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.hover_subtle))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if is_group {
                    let reg = AppRegistry::cloned(cx);
                    let need_load = {
                        let info = reg.info.read(cx);
                        info.group_info.id != tid_open || info.group_info.members.is_empty()
                    };
                    reg.overlay.update(cx, |o, cx| {
                        o.close_popovers();
                        o.open_modal(ActiveModal::GroupPopup {
                            settings: false,
                            members: false,
                        });
                        cx.notify();
                    });
                    if need_load {
                        actions::chat_search::load_info_now(cx);
                    }
                } else if !tid_open.is_empty() {
                    actions::social::open_thread_profile(tid_open.clone(), cx);
                }
            })
            .child(header_avatar_el)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child(title_el)
                    .when(!sub.is_empty(), |el| {
                        el.child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(if props.typing {
                                    pal.accent_fg
                                } else if is_online {
                                    pal.green_fg
                                } else {
                                    pal.muted
                                })
                                .truncate()
                                .child(sub),
                        )
                    }),
            );

        let mut act_row = div().flex().items_center().gap(px(4.0)).flex_shrink_0();

        if props.loading_chat {
            act_row = act_row.child(
                div()
                    .mr(px(4.0))
                    .size(px(7.0))
                    .rounded_full()
                    .bg(pal.accent2),
            );
        }

        if !is_oa && !is_cloud {
            if !is_group {
                let is_stranger = thread.is_some_and(|th| {
                    let my_uid = reg.session.read(cx).effective_uid().trim().to_string();
                    let in_friends = reg.social.read(cx).friends.iter().any(|f| f.uid == tid);
                    !th.is_friend && !in_friends && (my_uid.is_empty() || tid != my_uid)
                });
                if is_stranger {
                    let uid_fr = tid.to_string();
                    let nm_fr = title.clone();
                    let av_fr = avatar.clone();
                    act_row = act_row.child(header_action_btn(
                        "chat-hdr-add-friend",
                        t(lang, "Kết bạn", "Add Friend"),
                        IconKind::UserPlus,
                        16.0,
                        false,
                        pal,
                        move |cx| {
                            crate::features::overlays::open_add_friend_greeting_modal(
                                uid_fr.clone(),
                                nm_fr.clone(),
                                av_fr.clone(),
                                None,
                                cx,
                            );
                        },
                    ));
                }
                act_row = act_row.child(header_action_btn(
                    "chat-hdr-call-audio",
                    t(lang, "Gọi thoại", "Voice Call"),
                    IconKind::Phone,
                    16.0,
                    false,
                    pal,
                    move |cx| {
                        actions::call::start_call(false, cx);
                    },
                ));
            }

            act_row = act_row.child(header_action_btn(
                "chat-hdr-call-video",
                if is_group {
                    t(lang, "Gọi video nhóm", "Group Video Call")
                } else {
                    t(lang, "Gọi video", "Video Call")
                },
                IconKind::Video,
                16.0,
                false,
                pal,
                move |cx| {
                    actions::call::start_call(true, cx);
                },
            ));
        } else {
            act_row = act_row.child(header_action_btn(
                "chat-hdr-search",
                t(lang, "Tìm kiếm tin nhắn", "Find in Chat"),
                IconKind::Search,
                16.0,
                props.chat_search_open,
                pal,
                move |cx| {
                    AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                        c.chat_search_open = !c.chat_search_open;
                        if !c.chat_search_open {
                            c.chat_search_q.clear();
                            c.chat_search_hits.clear();
                            c.chat_search_idx = 0;
                        }
                        cx.notify();
                    });
                },
            ));
        }

        act_row = act_row.child(header_action_btn(
            "chat-hdr-info",
            t(lang, "Thông tin hội thoại", "Conversation Info"),
            IconKind::Info,
            16.0,
            props.show_info,
            pal,
            move |cx| {
                actions::chat_search::toggle_info(cx);
            },
        ));

        act_row = act_row.child(header_action_btn(
            "chat-hdr-menu",
            t(lang, "Tuỳ chọn khác", "More Options"),
            IconKind::MoreHoriz,
            17.0,
            props.chat_menu_open,
            pal,
            move |cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    let was_open = o.active_menu == Some(ActiveMenu::ChatHeader);
                    o.close_popovers();
                    if !was_open {
                        o.active_menu = Some(ActiveMenu::ChatHeader);
                    }
                    cx.notify();
                });
            },
        ));

        let left_cluster = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .min_w_0()
            .child(id_btn);

        let drag_spacer = attach_header_drag(
            div()
                .id("chat-header-drag")
                .flex_1()
                .h_full()
                .min_w(px(24.0)),
        );

        let right_cluster = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(act_row);

        div()
            .id("chat-header")
            .h(px(Layout::HEADER_H))
            .w_full()
            .flex_shrink_0()
            .px(px(14.0))
            .rounded_t(px(Radius::PANEL - 1.0))
            .bg(pal.bg2)
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(left_cluster)
            .child(drag_spacer)
            .child(right_cluster)
            .into_any_element()
    }
}

fn header_action_btn(
    id: &'static str,
    tooltip: &'static str,
    kind: IconKind,
    icon_sz: f32,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let bg = if active {
        pal.accent_soft
    } else {
        gpui::transparent_black()
    };
    let hover_bg = if active {
        pal.accent_hover()
    } else {
        pal.hover_subtle
    };
    let fg = if active { pal.accent_fg } else { pal.muted };
    let on_click = std::rc::Rc::new(on_click);
    let on_key_cb = std::rc::Rc::clone(&on_click);
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(tooltip)
        .aria_selected(active)
        .focusable()
        .tab_stop(true)
        .size(px(32.0))
        .rounded(px(Radius::SM))
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(pal.active_subtle))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .on_key_down(move |ev: &gpui::KeyDownEvent, _, cx| {
            let k = ev.keystroke.key.as_str();
            if (k == "enter" || k == "space")
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                on_key_cb(cx);
            }
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_click(cx);
        })
        .child(icon_inherited(kind, icon_sz))
        .into_any_element()
}
