//! Unified notification center pane inside the sidebar.

use std::collections::HashSet;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, AsyncApp, Context, ElementId, FontWeight, MouseButton, SharedString, div, px,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, ContactsTab, MainTab, actions};

use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::badge::pill_badge;
use crate::design::primitives::empty_state::render_icon_empty_state;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots, mask_text_dots};
use crate::design::primitives::skeleton::render_skeleton_rows;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::view::SidebarView;

impl SidebarView {
    pub(super) fn render_notifications_pane(
        &mut self,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::get(cx);
        let (threads, unlocked_hidden) = {
            let conv = reg.conversation.read(cx);
            (conv.threads.clone(), conv.unlocked_hidden.clone())
        };
        let locked_hidden_tids: HashSet<&str> = threads
            .iter()
            .filter(|th| th.hidden && !unlocked_hidden.contains(&th.id))
            .map(|th| th.id.as_str())
            .collect();
        let (loading, all) = {
            let s = reg.social.read(cx);
            (s.notifs_loading, s.notifications.clone())
        };
        let visible_notifs: Vec<&domain::NotificationItem> = all
            .iter()
            .filter(|n| {
                n.thread_id.is_empty() || !locked_hidden_tids.contains(n.thread_id.as_str())
            })
            .collect();
        let unread_cnt = {
            let s = reg.social.read(cx);
            visible_notifs
                .iter()
                .filter(|n| s.is_notif_unread(n, &threads))
                .count()
        };
        let active_f = self.notif_filter;

        let rows: Vec<&domain::NotificationItem> = visible_notifs
            .iter()
            .copied()
            .filter(|n| match active_f {
                1 => n.kind == "reminder",
                2 => n.kind == "friend_req" || n.kind == "friend",
                3 => n.kind == "call",
                4 => n.kind == "activity" || n.kind == "unread",
                _ => true,
            })
            .collect();

        let count_rem = visible_notifs
            .iter()
            .filter(|n| n.kind == "reminder")
            .count();
        let count_fr = visible_notifs
            .iter()
            .filter(|n| n.kind == "friend_req" || n.kind == "friend")
            .count();
        let count_call = visible_notifs.iter().filter(|n| n.kind == "call").count();
        let count_act = visible_notifs
            .iter()
            .filter(|n| n.kind == "activity" || n.kind == "unread")
            .count();

        let mut head = div()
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
                            .child(icon(IconKind::Bell, 18.0, pal.accent_fg))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(pal.fs(15.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text)
                                            .child(t(lang, "Thông báo", "Notifications")),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .text_color(if unread_cnt > 0 {
                                                pal.accent_fg
                                            } else {
                                                pal.muted
                                            })
                                            .child(if unread_cnt > 0 {
                                                format!(
                                                    "{} {} · {} {}",
                                                    unread_cnt,
                                                    t(lang, "chưa xem", "unread"),
                                                    visible_notifs.len(),
                                                    t(lang, "sự kiện", "events")
                                                )
                                            } else {
                                                format!(
                                                    "{} · {} {}",
                                                    t(lang, "Đã xem tất cả", "All caught up"),
                                                    visible_notifs.len(),
                                                    t(lang, "sự kiện", "events")
                                                )
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("notifs-mark-all-read")
                                    .h(px(28.0))
                                    .px(px(9.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if unread_cnt > 0 {
                                        pal.accent_soft
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .border_1()
                                    .border_color(if unread_cnt > 0 {
                                        pal.accent_border()
                                    } else {
                                        pal.border
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if unread_cnt > 0 {
                                        pal.accent_fg
                                    } else {
                                        pal.text2
                                    })
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let reg = AppRegistry::cloned(cx);
                                        let l = reg.lang(cx);
                                        reg.mark_all_notifs_read(cx);
                                        reg.show_toast(
                                            t(
                                                l,
                                                "Đã đánh dấu tất cả đã đọc và đồng bộ máy chủ",
                                                "Marked all as read and synced with server",
                                            ),
                                            false,
                                            cx,
                                        );
                                    })
                                    .child(icon(
                                        IconKind::CheckDouble,
                                        13.5,
                                        if unread_cnt > 0 {
                                            pal.accent_fg
                                        } else {
                                            pal.text2
                                        },
                                    ))
                                    .child(t(lang, "Đọc hết", "Read all")),
                            )
                            .child(
                                div()
                                    .id("notifs-refresh")
                                    .size(px(30.0))
                                    .rounded(px(Radius::SM))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if !loading {
                                            actions::chat_search::load_notifications_now(cx);
                                        }
                                    })
                                    .child(icon(
                                        IconKind::Refresh,
                                        15.0,
                                        if loading { pal.accent_fg } else { pal.text2 },
                                    )),
                            ),
                    ),
            );

        let chips: [(usize, &str, usize); 5] = [
            (0, t(lang, "Tất cả", "All"), visible_notifs.len()),
            (1, t(lang, "Nhắc hẹn", "Reminders"), count_rem),
            (2, t(lang, "Kết bạn", "Friends"), count_fr),
            (3, t(lang, "Cuộc gọi", "Calls"), count_call),
            (4, t(lang, "Hoạt động", "Activity"), count_act),
        ];

        let mut chip_bar = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(5.0));
        for (idx, lbl, cnt) in chips {
            let active = active_f == idx;
            let text = if cnt > 0 && idx > 0 {
                format!("{lbl} ({cnt})")
            } else {
                lbl.to_string()
            };
            chip_bar = chip_bar.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "nf-chip-{idx}"
                    ))))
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
                    .text_size(pal.fs(12.0))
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
                        this.notif_filter = idx;
                        cx.notify();
                    }))
                    .child(text),
            );
        }
        head = head.child(chip_bar);

        let mut list = div()
            .id("sidebar-notifs-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(6.0));

        if loading && rows.is_empty() {
            list = list.child(render_skeleton_rows(5, pal));
        } else if rows.is_empty() {
            let empty_title = match active_f {
                1 => t(lang, "Chưa có nhắc hẹn", "No reminders"),
                2 => t(lang, "Chưa có lời mời kết bạn", "No friend updates"),
                3 => t(lang, "Chưa có cuộc gọi gần đây", "No recent calls"),
                4 => t(lang, "Chưa có hoạt động mới", "No new activity"),
                _ => t(lang, "Không có thông báo", "No notifications"),
            };
            list = list.child(render_icon_empty_state(
                IconKind::Bell,
                empty_title,
                t(
                    lang,
                    "Nhắc hẹn, kết bạn, cuộc gọi và nhắc tên sẽ hiển thị tại đây.",
                    "Reminders, friend requests, calls, and mentions appear here.",
                ),
                pal,
            ));
        } else {
            let social_read = AppRegistry::get(cx).social.clone();
            for item in rows {
                let is_unread = social_read.read(cx).is_notif_unread(item, &threads);
                list = list.child(self.render_notif_card(item, is_unread, pal, lang, cx));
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

    fn render_notif_card(
        &self,
        item: &domain::NotificationItem,
        is_unread: bool,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kind_icon = match item.kind.as_str() {
            "friend_req" | "friend" => IconKind::UserPlus,
            "reminder" => IconKind::Clock,
            "call" => IconKind::Phone,
            "unread" => IconKind::Chat,
            _ => IconKind::Info,
        };
        let (tag_bg, tag_fg) = if !is_unread {
            (pal.surface2, pal.muted)
        } else {
            match item.kind.as_str() {
                "call" if item.missed => (pal.danger_alpha(0.18), pal.danger),
                "friend_req" | "unread" => (pal.accent_soft, pal.accent_fg),
                "reminder" => (pal.amber_alpha(0.18), pal.amber),
                _ => (pal.surface3, pal.text2),
            }
        };
        let badge_lbl = match item.kind.as_str() {
            "friend_req" => t(lang, "Lời mời", "Request"),
            "friend" => t(lang, "Bạn mới", "New friend"),
            "reminder" => t(lang, "Nhắc hẹn", "Reminder"),
            "call" if item.missed => t(lang, "Gọi nhỡ", "Missed call"),
            "call" => t(lang, "Cuộc gọi", "Call"),
            "unread" => t(lang, "Chưa đọc", "Unread"),
            _ => t(lang, "Hoạt động", "Activity"),
        };
        let is_fresh = is_unread;
        let offset = local_offset_for(Some(cx));
        let when = fmt_rel_time(
            if item.due_ts > 0 {
                item.due_ts
            } else {
                item.ts
            },
            lang,
            offset,
        );

        let flags = AntiPeekFlags::from_app(cx);
        let grp = format!("prv-notif-{}", item.id);
        let left_av: AnyElement = if !item.avatar.is_empty() || !item.thread_name.is_empty() {
            render_avatar_in_group(&item.avatar, &item.thread_name, 38.0, false, &grp, pal, cx)
        } else {
            div()
                .size(px(38.0))
                .rounded_full()
                .bg(pal.surface3)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(kind_icon, 16.0, pal.accent_fg))
                .into_any_element()
        };

        let left_wrap = div().relative().flex_shrink_0().child(left_av).child(
            div()
                .absolute()
                .bottom(px(-2.0))
                .right(px(-2.0))
                .size(px(16.0))
                .rounded_full()
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.bg2)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(kind_icon, 9.5, tag_fg)),
        );

        let mut top_row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(5.0))
            .child(pill_badge(badge_lbl, tag_bg, tag_fg));

        if !item.thread_name.is_empty() && item.kind != "unread" && item.kind != "friend_req" {
            top_row = top_row.child(mask_flex_text_dots(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.muted)
                    .truncate()
                    .child(item.thread_name.clone())
                    .into_any_element(),
                "••••••",
                flags.hide_names,
                &grp,
                11.5,
                pal.muted,
            ));
        } else {
            top_row = top_row.child(div().flex_1());
        }
        if !when.is_empty() {
            top_row = top_row.child(
                div()
                    .flex_shrink_0()
                    .text_size(pal.fs(11.0))
                    .text_color(if is_fresh { pal.accent_fg } else { pal.faint })
                    .child(when),
            );
        }
        if is_fresh {
            top_row = top_row.child(
                div()
                    .size(px(8.0))
                    .rounded_full()
                    .flex_shrink_0()
                    .bg(pal.accent),
            );
        }

        let title_color = if is_fresh { pal.text } else { pal.muted };
        let mut main_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(top_row)
            .child(mask_text_dots(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(pal.fs(13.0))
                    .font_weight(if is_fresh {
                        FontWeight::BOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(title_color)
                    .truncate()
                    .child(item.title.clone())
                    .into_any_element(),
                "••••••",
                flags.hide_names || flags.hide_preview,
                &grp,
                13.0,
                title_color,
            ));

        if !item.body.trim().is_empty() {
            let body_color = if is_fresh { pal.text2 } else { pal.faint };
            main_col = main_col.child(mask_text_dots(
                div()
                    .w_full()
                    .min_w_0()
                    .text_size(pal.fs(12.0))
                    .text_color(body_color)
                    .truncate()
                    .child(item.body.clone())
                    .into_any_element(),
                "••••••",
                flags.hide_preview,
                &grp,
                12.0,
                body_color,
            ));
        }

        if item.kind == "friend_req" && !item.action_uid.is_empty() {
            let uid_acc = item.action_uid.clone();
            let name_acc = item.thread_name.clone();
            let uid_rej = item.action_uid.clone();

            main_col = main_col.child(
                div()
                    .pt(px(4.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "nf-acc-{}",
                                item.id
                            ))))
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.accent)
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_ink)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent2))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::social::accept_friend_now(
                                    uid_acc.clone(),
                                    name_acc.clone(),
                                    cx,
                                );
                            })
                            .child(t(lang, "Đồng ý", "Accept")),
                    )
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "nf-rej-{}",
                                item.id
                            ))))
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface3)
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface2))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::social::reject_friend_now(uid_rej.clone(), cx);
                            })
                            .child(t(lang, "Từ chối", "Decline")),
                    ),
            );
        }

        let item_click = item.clone();
        div()
            .id(ElementId::Name(SharedString::from(format!(
                "notif-card-{}",
                item.id
            ))))
            .group(SharedString::from(grp))
            .w_full()
            .p(px(10.0))
            .rounded(px(Radius::MD))
            .bg(if is_fresh {
                pal.accent_alpha(if pal.is_dark { 0.14 } else { 0.08 })
            } else {
                pal.surface
            })
            .border_1()
            .border_color(if is_fresh {
                pal.accent_alpha(if pal.is_dark { 0.40 } else { 0.28 })
            } else {
                pal.line_soft
            })
            .when(!is_fresh, |el| el.opacity(0.76))
            .flex()
            .items_start()
            .gap(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface2))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let reg = AppRegistry::cloned(cx);
                if item_click.kind != "friend_req"
                    && !item_click.thread_id.is_empty()
                    && !reg
                        .conversation
                        .read(cx)
                        .is_thread_unlocked(&item_click.thread_id)
                {
                    return;
                }
                reg.mark_notif_read(&item_click.id, &item_click.thread_id, cx);
                if item_click.kind == "friend_req" {
                    reg.overlay.update(cx, |o, cx| {
                        o.rail_tab = MainTab::Contacts;
                        o.contacts_tab = ContactsTab::Requests;
                        cx.notify();
                    });
                    actions::social::load_friend_requests_now(cx);
                } else if !item_click.thread_id.is_empty() {
                    let tid = item_click.thread_id.clone();
                    let mid = item_click.msg_id.clone();
                    let cid = item_click.cli_id.clone();
                    let ts = item_click.ts;
                    let is_rem = item_click.kind == "reminder";
                    let has_jump = !mid.is_empty() || !cid.is_empty() || ts > 0;
                    reg.overlay.update(cx, |o, cx| {
                        o.rail_tab = MainTab::Messages;
                        cx.notify();
                    });
                    if is_rem {
                        actions::chat::select_thread(tid, cx);
                        reg.info.update(cx, |i, cx| {
                            i.show_info = true;
                            i.info_tab = 2;
                            cx.notify();
                        });
                    } else if has_jump {
                        actions::chat::select_thread_with_highlight(tid, ts, cx);
                        cx.spawn(async move |cx: &mut AsyncApp| {
                            cx.background_executor()
                                .timer(Duration::from_millis(140))
                                .await;
                            cx.update(|cx| {
                                actions::chat_search::jump_to_msg(ts, mid, cid, cx);
                            });
                        })
                        .detach();
                    } else {
                        actions::chat::select_thread(tid, cx);
                    }
                }
            })
            .child(left_wrap)
            .child(main_col)
            .into_any_element()
    }
}
