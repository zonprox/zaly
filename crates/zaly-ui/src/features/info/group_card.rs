//! Group profile card modal (`render_group_card`) and Overview view.

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, Window, div, px};
use zalo_content::preview::media_src;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img};
use crate::design::primitives::avatar::{
    GroupAvatarProps, render_avatar_in_group, render_group_avatar,
};
use crate::design::primitives::modal_frame::{CardBtnStyle, card_icon_btn, modal_backdrop};
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_content_area, mask_text_dots, masked_media_placeholder,
};
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::Radius;

use super::group_card_views::{render_members_subview, render_settings_subview};
use super::panel::ClickHandler;
use super::{
    current_uid, group_roles, photo_hint, render_clean_header_gradient, same_group_id,
    sorted_members,
};

pub(super) struct GroupCardCtx {
    pub lang: Lang,
    pub pal: Palette,
    pub gid: String,
    pub gname: String,
    pub av_src: String,
    pub total: i64,
    pub group_matched: bool,
    pub group: domain::GroupInfo,
    pub media: domain::MediaArchive,
    pub is_leader: bool,
    pub is_admin: bool,
    pub can_edit_meta: bool,
    pub my_uid: String,
}

pub(super) fn close_group_popup(cx: &mut App) {
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_modal();
        cx.notify();
    });
}

pub(super) fn set_group_popup_view(settings: bool, members: bool, cx: &mut App) {
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::GroupPopup { settings, members });
        cx.notify();
    });
}

fn render_overview_subview(
    ctx: &GroupCardCtx,
    reg: &AppRegistry,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let pal = ctx.pal;
    let lang = ctx.lang;
    let gid = &ctx.gid;
    let total = ctx.total;

    let members_preview: Vec<domain::GroupMember> = if ctx.group_matched {
        sorted_members(reg, &ctx.group)
            .into_iter()
            .take(4)
            .collect()
    } else {
        Vec::new()
    };

    let gc_mavs: Vec<String> = if !ctx.group.member_avatars.is_empty() {
        ctx.group.member_avatars.clone()
    } else {
        members_preview
            .iter()
            .map(|m| m.avatar.clone())
            .filter(|u| !u.trim().is_empty())
            .collect()
    };
    let gc_mcnt = ctx.group.total.max(members_preview.len() as i64);
    let av_ring = div()
        .p(px(3.0))
        .rounded_full()
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .child(render_group_avatar(
            GroupAvatarProps {
                src: &ctx.av_src,
                name: &ctx.gname,
                member_avatars: &gc_mavs,
                member_count: gc_mcnt,
                size_px: 72.0,
                ring_color: pal.surface,
                pal,
            },
            cx,
        ));
    let mut av_box = div().relative().child(av_ring);
    if ctx.can_edit_meta && !gid.is_empty() {
        let gid_av = gid.clone();
        av_box = av_box.child(
            div()
                .id("gc-av-cam")
                .absolute()
                .bottom(px(0.0))
                .right(px(0.0))
                .size(px(24.0))
                .rounded_full()
                .bg(pal.accent)
                .border_2()
                .border_color(pal.sheet_bg())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent2))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::group::pick_and_upload_group_avatar(gid_av.clone(), cx);
                })
                .child(icon(IconKind::Camera, 12.0, pal.accent_ink)),
        );
    }

    let gc_cover = render_clean_header_gradient(pal, 96.0);
    let gc_close_btn = div()
        .id("gc-close-btn")
        .absolute()
        .top(px(10.0))
        .right(px(10.0))
        .size(px(28.0))
        .rounded_full()
        .bg(pal.black_alpha(0.42))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(pal.black_alpha(0.68)))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            close_group_popup(cx);
        })
        .child(icon(IconKind::Close, 15.0, pal.white()));

    let flags = AntiPeekFlags::from_app(cx);
    let vp_g = window.viewport_size();
    let gc_scroll_max = (f32::from(vp_g.height) - 48.0).max(240.0);
    let mut body = div()
        .px(px(18.0))
        .pb(px(18.0))
        .pt(px(0.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .mt(px(-40.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .child(av_box)
                .child(mask_text_dots(
                    div()
                        .text_size(pal.fs(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text)
                        .text_center()
                        .child(ctx.gname.clone())
                        .into_any_element(),
                    "••••••",
                    flags.hide_names,
                    "prv-group-card",
                    16.5,
                    pal.text,
                ))
                .when(total > 0, |el| {
                    el.child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(format!("{total} {}", t(lang, "thành viên", "members"))),
                    )
                }),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(card_icon_btn(
                    "gc-btn-msg",
                    IconKind::Chat,
                    t(lang, "Nhắn tin", "Message"),
                    CardBtnStyle::Primary,
                    pal,
                    move |_, cx| close_group_popup(cx),
                ))
                .child(card_icon_btn(
                    "gc-open-settings",
                    IconKind::Settings,
                    t(lang, "Quản lý nhóm", "Manage Group"),
                    CardBtnStyle::AccentSoft,
                    pal,
                    move |_, cx| set_group_popup_view(true, false, cx),
                )),
        );

    let mut av_strip = div().flex().items_center().pl(px(8.0));
    for (mi, mem) in members_preview.iter().enumerate() {
        let mem_c = mem.clone();
        av_strip = av_strip.child(
            div()
                .id(SharedString::from(format!("gc-mprev-{mi}")))
                .when(mi > 0, |el| el.ml(px(-8.0)))
                .rounded_full()
                .border_2()
                .border_color(pal.sheet_bg())
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    actions::social::open_person_card(mem_c.clone(), cx);
                })
                .child(render_avatar_in_group(
                    &mem.avatar,
                    &mem.name,
                    36.0,
                    false,
                    "prv-group-card",
                    pal,
                    cx,
                )),
        );
    }
    av_strip = av_strip.child(
        div()
            .id("gc-open-members-dot")
            .ml(px(6.0))
            .size(px(36.0))
            .rounded_full()
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .on_click(move |_, _, cx| set_group_popup_view(false, true, cx))
            .child(icon(IconKind::MoreHoriz, 15.0, pal.text2)),
    );

    body = body.child(
        div()
            .pt(px(10.0))
            .border_t_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(format!("{} ({total})", t(lang, "Thành viên", "Members"))),
                    )
                    .child(
                        div()
                            .id("gc-open-members")
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .text_size(pal.fs(12.0))
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .on_click(move |_, _, cx| set_group_popup_view(false, true, cx))
                            .child(t(lang, "Xem tất cả", "View all"))
                            .child(icon(IconKind::ChevronRight, 12.0, pal.accent_fg)),
                    ),
            )
            .child(av_strip),
    );

    if !ctx.media.photos.is_empty() {
        let mut ph_row = div().flex().items_center().gap(px(6.0));
        for (i, p) in ctx.media.photos.iter().take(4).enumerate() {
            let hint = photo_hint(&p.kind);
            let ms = media_src(hint, &p.thumb, &p.url, &p.href);
            let preview = if ms.preview.is_empty() {
                ms.full.clone()
            } else {
                ms.preview.clone()
            };
            let full_u = ms.full;
            let prev_u = preview.clone();
            let is_vid = ms.video;
            let gid_p = gid.clone();
            ph_row = ph_row.child(mask_content_area(
                div()
                    .id(SharedString::from(format!("gc-ph-{i}")))
                    .size(px(86.0))
                    .rounded(px(Radius::SM))
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        actions::media::open_media_lightbox(
                            full_u.clone(),
                            prev_u.clone(),
                            is_vid,
                            gid_p.clone(),
                            String::new(),
                            String::new(),
                            cx,
                        );
                    })
                    .child(render_async_img(
                        AsyncImgProps {
                            src: &preview,
                            width_hint: 160,
                            rot: 0,
                            w: 86.0,
                            h: 86.0,
                            radius: 8.0,
                            pal,
                        },
                        cx,
                    ))
                    .into_any_element(),
                flags.hide_chat,
                "prv-group-card",
                0.0,
                Some(masked_media_placeholder(pal, 8.0, 14.0)),
            ));
        }
        body = body.child(
            div()
                .pt(px(10.0))
                .border_t_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(t(lang, "Ảnh / Video", "Photos / Videos")),
                )
                .child(ph_row),
        );
    }

    let danger_row = |id: &'static str,
                      kind: IconKind,
                      label: &'static str,
                      on_click: ClickHandler|
     -> AnyElement {
        let hover_bg = pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.09 });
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
            .child(icon(kind, 15.0, pal.danger_fg))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(pal.fs(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.danger_fg)
                    .truncate()
                    .child(label),
            )
            .into_any_element()
    };

    let gid_lv = gid.clone();
    let nm_lv = ctx.gname.clone();
    let mut foot = div()
        .pt(px(8.0))
        .border_t_1()
        .border_color(pal.border)
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(danger_row(
            "gc-leave-btn",
            IconKind::Logout,
            t(lang, "Rời nhóm", "Leave Group"),
            Box::new(move |_, cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::ConfirmThreadAction {
                        tid: gid_lv.clone(),
                        kind: "leave".to_string(),
                        label: nm_lv.clone(),
                    });
                    cx.notify();
                });
            }),
        ));

    if ctx.is_leader {
        let gid_dis = gid.clone();
        let nm_dis = ctx.gname.clone();
        foot = foot.child(danger_row(
            "gc-disband-btn",
            IconKind::Trash,
            t(lang, "Giải tán nhóm", "Disband group"),
            Box::new(move |_, cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::ConfirmThreadAction {
                        tid: gid_dis.clone(),
                        kind: "disperse".to_string(),
                        label: nm_dis.clone(),
                    });
                    cx.notify();
                });
            }),
        ));
    }

    body = body.child(foot);

    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .child(
            div()
                .id("gc-v1-scroll")
                .flex_1()
                .min_h(px(0.0))
                .max_h(px(gc_scroll_max))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(gc_cover)
                .child(body),
        )
        .child(gc_close_btn)
        .into_any_element()
}

/// Render the Group Card modal (Overview, Settings, or Members view).
pub fn render_group_card(
    in_settings: bool,
    in_members: bool,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let reg = AppRegistry::cloned(cx);
    let ctx = {
        let me_uid = current_uid(cx);
        let conv = reg.conversation.read(cx);
        let info = reg.info.read(cx);
        let settings = reg.settings.read(cx);
        let thread = conv.active_thread().cloned().unwrap_or_default();
        let gid = if !thread.id.is_empty() {
            thread.id.clone()
        } else {
            info.group_info.id.clone()
        };
        let group_matched = same_group_id(&info.group_info.id, &gid);
        let (is_leader, is_admin) = if group_matched {
            group_roles(&me_uid, &info.group_info)
        } else {
            (false, false)
        };
        let gname = if !thread.name.is_empty() {
            thread.name.clone()
        } else {
            info.group_info.name.clone()
        };
        let av_src = if group_matched && !info.group_info.avatar.is_empty() {
            info.group_info.avatar.clone()
        } else {
            thread.avatar.clone()
        };
        let total = if group_matched {
            info.group_info
                .total
                .max(thread.member)
                .max(info.group_info.members.len() as i64)
        } else {
            thread.member
        };
        let gs = if group_matched {
            info.group_info.settings.clone()
        } else {
            domain::GroupSettings::default()
        };
        GroupCardCtx {
            lang: settings.lang(),
            pal: palette_of(settings),
            gid,
            gname,
            av_src,
            total,
            group_matched,
            group: info.group_info.clone(),
            media: info.media.clone(),
            is_leader,
            is_admin,
            can_edit_meta: is_admin || !gs.block_name,
            my_uid: me_uid,
        }
    };

    let card_inner = if in_settings {
        render_settings_subview(&ctx)
    } else if in_members {
        render_members_subview(&ctx, &reg, window, cx)
    } else {
        render_overview_subview(&ctx, &reg, window, cx)
    };

    let vp_gc = window.viewport_size();
    let max_gc_w = (f32::from(vp_gc.width) - 32.0).max(280.0);
    let max_gc_h = (f32::from(vp_gc.height) - 48.0).max(280.0);
    let card = div()
        .group("prv-group-card")
        .hover(|s| s)
        .w(px(390.0_f32.min(max_gc_w)))
        .max_w(px(max_gc_w))
        .max_h(px(max_gc_h))
        .rounded(px(Radius::PANEL))
        .bg(ctx.pal.sheet_bg())
        .border_1()
        .border_color(ctx.pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(card_inner);

    modal_backdrop(
        "group-card-backdrop",
        ctx.pal,
        move |_, cx| close_group_popup(cx),
        card,
    )
}
