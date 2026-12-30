//! Canonical contacts navigation sidebar (`Contacts` rail tab).

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, div, px};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{ActiveModal, AppRegistry, ContactsTab, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::count_badge;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

/// Render the canonical Contacts navigation sidebar.
pub fn render_contacts_sidebar(pal: Palette, lang: Lang, cx: &mut App) -> AnyElement {
    let reg = AppRegistry::get(cx);
    let tab = reg.overlay.read(cx).contacts_tab;
    let hidden_ids = super::locked_hidden_thread_ids(cx);
    let groups_count = reg
        .conversation
        .read(cx)
        .threads
        .iter()
        .filter(|th| th.group && !hidden_ids.contains(&th.id))
        .count();
    let (friends_count, incoming_count, sent_count, loading) = {
        let s = reg.social.read(cx);
        (
            s.friends
                .iter()
                .filter(|f| !hidden_ids.contains(&f.uid))
                .count(),
            s.incoming_reqs.iter().filter(|r| r.incoming).count(),
            s.sent_reqs.len(),
            s.friends_loading || s.reqs_loading,
        )
    };

    let header =
        div()
            .w_full()
            .px(px(14.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .min_w_0()
                    .child(icon(IconKind::Users, 18.0, pal.accent_fg))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(pal.fs(15.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Danh bạ", "Contacts")),
                            )
                            .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                                format!(
                                    "{friends_count} {} · {groups_count} {}",
                                    t(lang, "bạn bè", "friends"),
                                    t(lang, "nhóm", "groups")
                                ),
                            )),
                    ),
            )
            .child(
                div()
                    .id("contacts-side-refresh")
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
                            actions::social::load_contacts_force(cx);
                        }
                    })
                    .child(icon(
                        IconKind::Refresh,
                        15.0,
                        if loading { pal.accent_fg } else { pal.text2 },
                    )),
            );

    let nav_item = |id: &'static str,
                    target: ContactsTab,
                    kind: IconKind,
                    label: &'static str,
                    badge: Option<(String, bool)>| {
        let active = tab == target;
        let mut row = div()
            .id(id)
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(Radius::SM))
            .bg(if active {
                pal.accent_soft
            } else {
                gpui::transparent_black()
            })
            .flex()
            .items_center()
            .gap(px(10.0))
            .cursor_pointer()
            .hover(move |s| if active { s } else { s.bg(pal.surface2) })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.contacts_tab = target;
                    if o.compact_layout {
                        o.compact_sidebar_open = false;
                    }
                    cx.notify();
                });
                if target == ContactsTab::Friends {
                    actions::social::load_contacts_now(cx);
                } else if target == ContactsTab::Requests {
                    actions::social::load_friend_requests_now(cx);
                }
            })
            .child(icon(
                kind,
                17.0,
                if active { pal.accent_fg } else { pal.text2 },
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(pal.fs(13.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if active { pal.accent_fg } else { pal.text })
                    .truncate()
                    .child(label),
            );
        if let Some((txt, is_red)) = badge {
            row = row.child(count_badge(
                txt,
                if is_red { pal.badge } else { pal.surface3 },
                if is_red { pal.white() } else { pal.muted },
                is_red,
            ));
        }
        row
    };

    let req_badge = if incoming_count > 0 {
        Some((incoming_count.to_string(), true))
    } else if sent_count > 0 {
        Some((sent_count.to_string(), false))
    } else {
        None
    };

    let create_group_btn = div()
        .id("contacts-side-create-group")
        .w_full()
        .py(px(9.0))
        .rounded(px(Radius::SM))
        .bg(pal.accent)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .text_size(pal.fs(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.accent_ink)
        .cursor_pointer()
        .hover(move |s| s.bg(pal.accent2))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let reg = AppRegistry::cloned(cx);
            if reg.social.read(cx).friends.is_empty() {
                actions::social::load_contacts_now(cx);
            }
            reg.overlay.update(cx, |o, cx| {
                o.open_modal(ActiveModal::CreateGroup);
                cx.notify();
            });
        })
        .child(icon(IconKind::Plus, 15.0, pal.accent_ink))
        .child(t(lang, "Tạo nhóm mới", "Create New Group"));

    div()
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .flex_1()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(nav_item(
                    "cnav-friends",
                    ContactsTab::Friends,
                    IconKind::Users,
                    t(lang, "Danh sách bạn bè", "Friends list"),
                    (friends_count > 0).then(|| (friends_count.to_string(), false)),
                ))
                .child(nav_item(
                    "cnav-groups",
                    ContactsTab::Groups,
                    IconKind::Chat,
                    t(lang, "Danh sách nhóm", "Groups list"),
                    (groups_count > 0).then(|| (groups_count.to_string(), false)),
                ))
                .child(nav_item(
                    "cnav-requests",
                    ContactsTab::Requests,
                    IconKind::UserPlus,
                    t(lang, "Lời mời kết bạn", "Friend requests"),
                    req_badge,
                ))
                .child(nav_item(
                    "cnav-search-phone",
                    ContactsTab::FindByPhone,
                    IconKind::Search,
                    t(lang, "Tìm & Thêm bạn (SĐT)", "Find & Add friend (Phone)"),
                    None,
                )),
        )
        .child(
            div()
                .p(px(12.0))
                .border_t_1()
                .border_color(pal.border)
                .child(create_group_btn),
        )
        .into_any_element()
}
