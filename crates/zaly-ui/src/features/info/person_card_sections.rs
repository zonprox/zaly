//! Secondary sections for `render_person_card` (self account/data, shared photos, mutual groups, actions).

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, div, px};
use zalo_content::preview::media_src;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_content_area, mask_flex_text_dots, masked_media_placeholder,
};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::panel::ClickHandler;
use super::person_card::close_person_card;
use super::{is_video_media, photo_hint};

pub(super) fn render_self_account_section(lang: Lang, pal: Palette) -> AnyElement {
    let pie_fg = pal.purple_fg();
    div()
        .pt(px(8.0))
        .border_t_1()
        .border_color(pal.border)
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text2)
                .child(t(lang, "Tài khoản & dữ liệu", "Account & data")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("pc-self-sync")
                        .flex_1()
                        .h(px(34.0))
                        .px(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent_border())
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.accent_hover()))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::Sync);
                                cx.notify();
                            });
                            actions::sync::sync_check(cx);
                        })
                        .child(icon(IconKind::Cloud, 13.5, pal.accent_fg))
                        .child(t(lang, "Đồng bộ", "Sync")),
                )
                .child(
                    div()
                        .id("pc-self-storage")
                        .flex_1()
                        .h(px(34.0))
                        .px(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.purple_alpha(if pal.is_dark { 0.14 } else { 0.08 }))
                        .border_1()
                        .border_color(pal.purple_alpha(if pal.is_dark { 0.30 } else { 0.22 }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pie_fg)
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(pal.purple_alpha(if pal.is_dark { 0.22 } else { 0.15 }))
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::Storage);
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::PieChart, 13.5, pie_fg))
                        .child(t(lang, "Dung lượng", "Storage")),
                )
                .child(
                    div()
                        .id("pc-self-logout")
                        .flex_1()
                        .h(px(34.0))
                        .px(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.danger_alpha(if pal.is_dark { 0.12 } else { 0.08 }))
                        .border_1()
                        .border_color(pal.danger_alpha(0.28))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.danger_fg)
                        .cursor_pointer()
                        .hover(|s| s.bg(pal.danger_alpha(0.20)))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let reg = AppRegistry::cloned(cx);
                            reg.session.update(cx, |s, _| s.logout_wipe = false);
                            reg.overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::LogoutConfirm);
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::Logout, 13.5, pal.danger_fg))
                        .child(t(lang, "Đăng xuất", "Sign out")),
                ),
        )
        .into_any_element()
}

pub(super) fn render_shared_photos_section(
    uid: &str,
    shared_photos: &[domain::MediaPhoto],
    lang: Lang,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let flags = AntiPeekFlags::from_app(cx);
    let mut ph_row = div().flex().items_center().gap(px(6.0));
    for (idx_p, item) in shared_photos.iter().take(4).enumerate() {
        let hint = photo_hint(&item.kind);
        let ms = media_src(hint, &item.thumb, &item.url, &item.href);
        let preview = if ms.preview.is_empty() {
            ms.full.clone()
        } else {
            ms.preview.clone()
        };
        let is_vid = is_video_media(&item.kind, &item.url, &item.href, ms.video);
        let full_u = ms.full;
        let prev_u = preview.clone();
        let uid_p = uid.to_string();
        let mut thumb_cell = div()
            .id(SharedString::from(format!("pc-shph-{idx_p}")))
            .relative()
            .size(px(88.0))
            .rounded(px(Radius::SM))
            .overflow_hidden()
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                actions::media::open_media_lightbox(
                    full_u.clone(),
                    prev_u.clone(),
                    is_vid,
                    uid_p.clone(),
                    String::new(),
                    String::new(),
                    cx,
                );
            })
            .child(render_async_img(
                AsyncImgProps {
                    src: &preview,
                    width_hint: 180,
                    rot: 0,
                    w: 88.0,
                    h: 88.0,
                    radius: 8.0,
                    pal,
                },
                cx,
            ));
        if is_vid {
            thumb_cell = thumb_cell.child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(pal.black_alpha(0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(32.0))
                            .rounded_full()
                            .bg(pal.black_alpha(0.62))
                            .border_1()
                            .border_color(pal.white_alpha(0.85))
                            .flex()
                            .items_center()
                            .justify_center()
                            .pl(px(2.0))
                            .child(icon(IconKind::Play, 14.0, pal.white())),
                    ),
            );
        }
        ph_row = ph_row.child(mask_content_area(
            thumb_cell.into_any_element(),
            flags.hide_info,
            "prv-person-card",
            0.0,
            Some(masked_media_placeholder(pal, 8.0, 14.0)),
        ));
    }
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text2)
                .child(format!(
                    "{} ({})",
                    t(lang, "Ảnh đã chia sẻ", "Shared photos"),
                    shared_photos.len()
                )),
        )
        .child(ph_row)
        .into_any_element()
}

pub(super) fn render_mutual_groups_section(
    mutual_groups: &[domain::Thread],
    lang: Lang,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let flags = AntiPeekFlags::from_app(cx);
    let mut g_col = div().flex().flex_col().gap(px(5.0)).child(
        div()
            .text_size(pal.fs(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.text2)
            .child(format!(
                "{} ({})",
                t(lang, "Nhóm chung", "Mutual groups"),
                mutual_groups.len()
            )),
    );
    for (gi, grp) in mutual_groups.iter().enumerate() {
        let gid = grp.id.clone();
        let grp_name_el = mask_flex_text_dots(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(pal.fs(12.0))
                .text_color(pal.text)
                .truncate()
                .child(grp.name.clone())
                .into_any_element(),
            "••••••",
            flags.hide_names,
            "prv-person-card",
            12.5,
            pal.text,
        );
        g_col = g_col.child(
            div()
                .id(SharedString::from(format!("pc-mgrp-{gi}")))
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .flex()
                .items_center()
                .gap(px(8.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| {
                    close_person_card(cx);
                    actions::chat::open_direct_chat(gid.clone(), cx);
                })
                .child(render_avatar_in_group(
                    &grp.avatar,
                    &grp.name,
                    26.0,
                    false,
                    "prv-person-card",
                    pal,
                    cx,
                ))
                .child(grp_name_el)
                .child(icon(IconKind::ChevronRight, 13.0, pal.muted)),
        );
    }
    g_col.into_any_element()
}

pub(super) struct PersonActionsProps<'a> {
    pub uid: &'a str,
    pub display: &'a str,
    pub has_thread: bool,
    pub is_pinned: bool,
    pub is_muted: bool,
    pub is_oa: bool,
    pub is_friend: bool,
    pub lang: Lang,
    pub pal: Palette,
}

pub(super) fn render_person_actions_section(props: PersonActionsProps<'_>) -> AnyElement {
    let pal = props.pal;
    let lang = props.lang;
    let menu_row = |id: &'static str,
                    kind: IconKind,
                    label: &'static str,
                    active: bool,
                    danger: bool,
                    on_click: ClickHandler|
     -> AnyElement {
        let fg = if danger {
            pal.danger_fg
        } else if active {
            pal.accent_fg
        } else {
            pal.text
        };
        let ico_fg = if danger {
            pal.danger_fg
        } else if active {
            pal.accent_fg
        } else {
            pal.muted
        };
        let hover_bg = if danger {
            pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.09 })
        } else {
            pal.surface2
        };
        div()
            .id(id)
            .w_full()
            .h(px(36.0))
            .px(px(10.0))
            .rounded(px(Radius::SM))
            .flex()
            .items_center()
            .gap(px(10.0))
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_click(window, cx);
            })
            .child(icon(kind, 15.0, ico_fg))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(pal.fs(13.0))
                    .font_weight(if danger || active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(fg)
                    .truncate()
                    .child(label),
            )
            .when(!danger, |el| {
                el.child(icon(IconKind::ChevronRight, 13.0, pal.faint))
            })
            .into_any_element()
    };

    let mut mlist = div()
        .pt(px(8.0))
        .border_t_1()
        .border_color(pal.border)
        .flex()
        .flex_col()
        .gap(px(2.0));

    if props.has_thread {
        let uid_p = props.uid.to_string();
        let uid_m = props.uid.to_string();
        let is_pinned = props.is_pinned;
        let is_muted = props.is_muted;
        mlist = mlist
            .child(menu_row(
                "pc-m-pin",
                if is_pinned {
                    IconKind::PinOff
                } else {
                    IconKind::Pin
                },
                if is_pinned {
                    t(lang, "Bỏ ghim hội thoại", "Unpin conversation")
                } else {
                    t(lang, "Ghim hội thoại", "Pin conversation")
                },
                is_pinned,
                false,
                Box::new(move |_, cx| {
                    actions::conv::conv_for_thread(uid_p.clone(), "pin", !is_pinned, cx);
                }),
            ))
            .child(menu_row(
                "pc-m-mute",
                if is_muted {
                    IconKind::Unmute
                } else {
                    IconKind::Mute
                },
                if is_muted {
                    t(lang, "Bật thông báo", "Unmute notifications")
                } else {
                    t(lang, "Tắt thông báo", "Mute notifications")
                },
                is_muted,
                false,
                Box::new(move |_, cx| {
                    actions::conv::conv_for_thread(uid_m.clone(), "mute", !is_muted, cx);
                }),
            ));
    }

    if !props.is_oa {
        let uid_ag = props.uid.to_string();
        mlist = mlist.child(menu_row(
            "pc-m-addgrp",
            IconKind::Users,
            t(lang, "Thêm vào nhóm", "Add to group"),
            false,
            false,
            Box::new(move |_, cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::AddToGroup(uid_ag.clone()));
                    cx.notify();
                });
            }),
        ));

        if props.is_friend {
            let uid_bf = props.uid.to_string();
            mlist = mlist.child(menu_row(
                "pc-m-blockfeed",
                IconKind::EyeOff,
                t(lang, "Chặn xem Nhật ký", "Block Timeline"),
                false,
                false,
                Box::new(move |_, cx| {
                    actions::social::block_feed_now(uid_bf.clone(), true, cx);
                }),
            ));
        }

        let mut danger_list = div()
            .mt(px(4.0))
            .pt(px(6.0))
            .border_t_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(2.0));

        if props.is_friend {
            let uid_uf = props.uid.to_string();
            let nm_uf = props.display.to_string();
            danger_list = danger_list.child(menu_row(
                "pc-m-unfriend",
                IconKind::Trash,
                t(lang, "Huỷ kết bạn", "Unfriend"),
                false,
                true,
                Box::new(move |_, cx| {
                    close_person_card(cx);
                    actions::social::remove_friend_now(uid_uf.clone(), nm_uf.clone(), cx);
                }),
            ));
        }

        let uid_bl = props.uid.to_string();
        danger_list = danger_list.child(menu_row(
            "pc-m-block",
            IconKind::Shield,
            t(lang, "Chặn tin nhắn và cuộc gọi", "Block messages & calls"),
            false,
            true,
            Box::new(move |_, cx| {
                close_person_card(cx);
                actions::social::block_friend_now(uid_bl.clone(), true, cx);
            }),
        ));

        mlist = mlist.child(danger_list);
    }

    mlist.into_any_element()
}
