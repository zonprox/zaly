//! In-app Zalo group invite link preview & join modal (`https://zalo.me/g/<code>`).

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, div, px};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{GroupInvitePreviewState, actions, runtime};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::{GroupAvatarProps, render_group_avatar};
use crate::design::primitives::badge::pill_badge;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::close_active_modal;

pub(super) fn render_group_invite_modal(
    state: &GroupInvitePreviewState,
    lang: Lang,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let url = state.url.clone();
    let body: AnyElement = if state.loading {
        div()
            .p(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .size(px(44.0))
                    .rounded_full()
                    .bg(pal.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Users, 20.0, pal.accent_fg)),
            )
            .child(
                div()
                    .text_size(pal.fs(TypeScale::BODY))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text)
                    .child(t(lang, "Đang tải thông tin nhóm…", "Loading group info…")),
            )
            .child(
                div()
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .text_color(pal.muted)
                    .truncate()
                    .max_w(px(360.0))
                    .child(url.clone()),
            )
            .into_any_element()
    } else if let Some(info) = state.info.as_ref() {
        let gname = if info.name.trim().is_empty() {
            t(lang, "Nhóm Zalo", "Zalo Group").to_string()
        } else {
            info.name.clone()
        };
        let member_lbl = if lang.is_en() {
            format!("{} members", info.total_member.max(0))
        } else {
            format!("{} thành viên", info.total_member.max(0))
        };
        let avatar = render_group_avatar(
            GroupAvatarProps {
                src: &info.avatar,
                name: &gname,
                member_avatars: &info.member_avatars,
                member_count: info.total_member,
                size_px: 64.0,
                ring_color: pal.sheet_bg(),
                pal,
            },
            cx,
        );
        let url_join = if info.link.trim().is_empty() {
            url.clone()
        } else {
            info.link.clone()
        };
        let gid_open = info.group_id.clone();
        let joining = state.joining;

        let mut content = div().p(px(18.0)).flex().flex_col().gap(px(14.0)).child(
            div()
                .flex()
                .items_center()
                .gap(px(14.0))
                .child(avatar)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::TITLE2))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(gname),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(pal.fs(TypeScale::CAPTION))
                                        .text_color(pal.muted)
                                        .child(member_lbl),
                                )
                                .when(info.require_approval, |d| {
                                    d.child(pill_badge(
                                        t(lang, "Cần duyệt", "Approval Required"),
                                        pal.amber_alpha(0.16),
                                        pal.amber_fg,
                                    ))
                                })
                                .when(info.already_member, |d| {
                                    d.child(pill_badge(
                                        t(lang, "Đã tham gia", "Member"),
                                        pal.green_alpha(0.16),
                                        pal.green_fg,
                                    ))
                                }),
                        ),
                ),
        );

        if !info.desc.trim().is_empty() {
            content = content.child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(Radius::MD))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.line_soft)
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(pal.text2)
                    .child(info.desc.clone()),
            );
        }

        if let Some(err) = state.error.as_deref().filter(|e| !e.trim().is_empty()) {
            content = content.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.danger_alpha(0.12))
                    .border_1()
                    .border_color(pal.danger_alpha(0.28))
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .text_color(pal.danger_fg)
                    .child(err.to_string()),
            );
        }

        let primary_btn: AnyElement = if info.already_member && !gid_open.is_empty() {
            action_btn(
                "ginv-open-group",
                t(lang, "Mở nhóm", "Open Group"),
                true,
                false,
                pal,
                move |_, cx| {
                    close_active_modal(cx);
                    actions::chat::select_thread(gid_open.clone(), cx);
                },
            )
        } else {
            let lbl = if joining {
                t(lang, "Đang tham gia…", "Joining…")
            } else if info.require_approval {
                t(lang, "Gửi yêu cầu tham gia", "Request to Join")
            } else {
                t(lang, "Tham gia nhóm", "Join Group")
            };
            action_btn("ginv-join", lbl, true, false, pal, move |_, cx| {
                if !joining {
                    actions::group::join_group_invite_link(url_join.clone(), cx);
                }
            })
        };

        content
            .child(
                div()
                    .pt(px(12.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(action_btn(
                        "ginv-cancel",
                        t(lang, "Huỷ", "Cancel"),
                        false,
                        false,
                        pal,
                        move |_, cx| close_active_modal(cx),
                    ))
                    .child(primary_btn),
            )
            .into_any_element()
    } else {
        let err_msg = state
            .error
            .clone()
            .filter(|e| !e.trim().is_empty())
            .unwrap_or_else(|| {
                t(
                    lang,
                    "Không thể tải thông tin liên kết nhóm.",
                    "Could not load group invite link.",
                )
                .to_string()
            });
        let retry_url = url.clone();
        let browser_url = url.clone();
        div()
            .p(px(18.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(IconKind::AlertCircle, 20.0, pal.danger_fg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(pal.fs(TypeScale::BODY))
                            .text_color(pal.text)
                            .child(err_msg),
                    ),
            )
            .child(
                div()
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(action_btn(
                        "ginv-err-browser",
                        t(lang, "Mở trình duyệt", "Open in Browser"),
                        false,
                        false,
                        pal,
                        move |_, cx| {
                            close_active_modal(cx);
                            runtime::open_external(&browser_url);
                        },
                    ))
                    .child(action_btn(
                        "ginv-err-retry",
                        t(lang, "Thử lại", "Retry"),
                        true,
                        false,
                        pal,
                        move |_, cx| {
                            actions::group::open_group_invite_link(retry_url.clone(), cx);
                        },
                    )),
            )
            .into_any_element()
    };

    let card = div()
        .w(px(440.0))
        .max_w(px(460.0))
        .rounded(px(Radius::SHEET))
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(modal_header(
            t(lang, "Lời mời tham gia nhóm", "Group Invitation"),
            pal,
            move |_, cx| close_active_modal(cx),
        ))
        .child(body);

    modal_backdrop(
        "group-invite-backdrop",
        pal,
        move |_, cx| close_active_modal(cx),
        card,
    )
}
