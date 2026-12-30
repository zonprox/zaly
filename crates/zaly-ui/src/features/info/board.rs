//! Group controls, pinned messages, and polls sections for `InfoPanelView`.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, div, px};
use zalo_content::text::links::extract_first_url;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{
    ActiveMenu, ActiveModal, AppRegistry, MsgPreviewModalState, SideCtxMenu, SideCtxTarget, actions,
};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::button::{
    ButtonShape, ButtonSize, ButtonStyle, ButtonVariant, apple_button,
};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_content_area_full, mask_text_dots};
use crate::design::primitives::switch::render_toggle_switch;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::panel::{InfoPanelView, SectionHeadProps};

pub(super) struct GroupSectionProps<'a> {
    pub tid: &'a str,
    pub group: &'a domain::GroupInfo,
    pub group_total: i64,
    pub is_admin: bool,
    pub lang: Lang,
    pub pal: Palette,
}

impl InfoPanelView {
    pub(super) fn render_group_section(
        &self,
        props: GroupSectionProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let GroupSectionProps {
            tid,
            group,
            group_total,
            is_admin,
            lang,
            pal,
        } = props;

        let tid_s = tid.to_string();
        let gid_l1 = tid.to_string();
        let gid_l2 = tid.to_string();
        let gid_l3 = tid.to_string();
        let gid_ltog = tid.to_string();
        let view_l1 = cx.entity().clone();
        let view_l2 = cx.entity().clone();
        let view_l3 = cx.entity().clone();

        let flags = AntiPeekFlags::from_app(cx);
        let link_enabled = group.settings.enable_link;
        let cur_link = self.group_link.clone();
        let copy_link = cur_link.clone();

        let mut grp_sec = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .id("info-members-entry")
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        actions::chat_search::load_info_coalesced(cx);
                        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                            o.open_modal(ActiveModal::GroupPopup {
                                settings: false,
                                members: true,
                            });
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::Users, 15.0, pal.accent_fg))
                    .child(
                        div()
                            .flex_1()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .child(t(lang, "Thành viên nhóm", "Group members")),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.muted)
                            .child(group_total.to_string()),
                    )
                    .child(icon(IconKind::ChevronRight, 12.0, pal.muted)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(apple_button(
                        "info-grp-invite-inline",
                        t(lang, "Thêm thành viên", "Add Members"),
                        ButtonStyle {
                            variant: ButtonVariant::Tinted,
                            size: ButtonSize::Sm,
                            shape: ButtonShape::Rounded,
                            leading_icon: Some(IconKind::UserPlus),
                            disabled: false,
                        },
                        pal,
                        move |_, cx| {
                            let reg = AppRegistry::cloned(cx);
                            if reg.social.read(cx).friends.is_empty() {
                                actions::social::load_contacts_now(cx);
                            }
                            reg.overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::InviteGroup);
                                cx.notify();
                            });
                        },
                    ))
                    .child(apple_button(
                        "info-grp-settings-inline",
                        t(lang, "Quản lý nhóm", "Manage Group"),
                        ButtonStyle {
                            variant: ButtonVariant::Secondary,
                            size: ButtonSize::Sm,
                            shape: ButtonShape::Rounded,
                            leading_icon: Some(IconKind::Settings),
                            disabled: false,
                        },
                        pal,
                        move |_, cx| {
                            actions::group::open_group_settings_popup(tid_s.clone(), cx);
                        },
                    )),
            )
            .child(
                div()
                    .id("info-grp-link-toggle")
                    .flex()
                    .items_center()
                    .justify_between()
                    .when(is_admin, |el| {
                        el.cursor_pointer().on_click(move |_, _, cx| {
                            actions::group::toggle_group_link_now(
                                gid_ltog.clone(),
                                !link_enabled,
                                cx,
                            );
                        })
                    })
                    .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Link tham gia nhóm",
                        "Group invite link",
                    )))
                    .child(render_toggle_switch(link_enabled, is_admin, pal)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(apple_button(
                        "info-glink-view",
                        t(lang, "Xem link", "View Link"),
                        ButtonStyle {
                            variant: ButtonVariant::Secondary,
                            size: ButtonSize::Sm,
                            shape: ButtonShape::Rounded,
                            leading_icon: None,
                            disabled: false,
                        },
                        pal,
                        move |_, cx| {
                            view_l1.update(cx, |this, cx| {
                                this.run_group_link_action(gid_l1.clone(), "detail", cx);
                            });
                        },
                    ))
                    .child(apple_button(
                        "info-glink-new",
                        t(lang, "Tạo mới", "Reset"),
                        ButtonStyle {
                            variant: ButtonVariant::DangerTinted,
                            size: ButtonSize::Sm,
                            shape: ButtonShape::Rounded,
                            leading_icon: None,
                            disabled: false,
                        },
                        pal,
                        move |_, cx| {
                            view_l2.update(cx, |this, cx| {
                                this.run_group_link_action(gid_l2.clone(), "new", cx);
                            });
                        },
                    ))
                    .when(!cur_link.is_empty(), |el| {
                        el.child(apple_button(
                            "info-glink-off",
                            t(lang, "Tắt", "Disable"),
                            ButtonStyle {
                                variant: ButtonVariant::Danger,
                                size: ButtonSize::Sm,
                                shape: ButtonShape::Rounded,
                                leading_icon: None,
                                disabled: false,
                            },
                            pal,
                            move |_, cx| {
                                view_l3.update(cx, |this, cx| {
                                    this.run_group_link_action(gid_l3.clone(), "disable", cx);
                                });
                            },
                        ))
                    }),
            );

        if !cur_link.is_empty() {
            let link_card = div()
                .p(px(7.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(pal.fs(12.0))
                        .text_color(pal.accent_fg)
                        .truncate()
                        .child(cur_link),
                )
                .child(apple_button(
                    "info-glink-copy",
                    t(lang, "Sao chép", "Copy"),
                    ButtonStyle {
                        variant: ButtonVariant::Primary,
                        size: ButtonSize::Sm,
                        shape: ButtonShape::Rounded,
                        leading_icon: None,
                        disabled: false,
                    },
                    pal,
                    move |_, cx| {
                        actions::message_archive::copy_text(&copy_link, cx);
                    },
                ))
                .into_any_element();
            grp_sec = grp_sec.child(mask_content_area_full(
                link_card,
                flags.hide_info,
                "prv-info-body",
                0.06,
                None,
            ));
        }

        grp_sec.into_any_element()
    }

    pub(super) fn render_pinned_section(
        &self,
        pinned: &[domain::PinnedItem],
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let mut pin_sec = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "pinned",
                    title: format!(
                        "{} ({})",
                        t(lang, "Tin nhắn đã ghim", "Pinned messages"),
                        pinned.len()
                    ),
                    right_el: None,
                    load_todos_on_open: false,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("pinned") {
            if pinned.is_empty() {
                pin_sec =
                    pin_sec.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Chưa có tin nhắn ghim",
                        "No pinned messages",
                    )));
            } else {
                for (pi, pin_it) in pinned.iter().enumerate() {
                    let p_jump = pin_it.clone();
                    let p_ctx = pin_it.clone();
                    let pin_id = pin_it.id.clone();

                    let pin_card = div()
                        .id(SharedString::from(format!("info-pin-{pi}")))
                        .w_full()
                        .px(px(9.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let x = f32::from(ev.position.x) as f64;
                            let y = f32::from(ev.position.y) as f64;
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.close_popovers();
                                o.active_menu = Some(ActiveMenu::SideCtx(SideCtxMenu {
                                    target: SideCtxTarget::Pinned {
                                        id: p_ctx.id.clone(),
                                        msg_id: p_ctx.msg_id.clone(),
                                        cli_id: p_ctx.cli_id.clone(),
                                        ts: p_ctx.ts,
                                        sender: p_ctx.sender.clone(),
                                        title: p_ctx.title.clone(),
                                    },
                                    x,
                                    y,
                                }));
                                cx.notify();
                            });
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if !p_jump.msg_id.is_empty()
                                || !p_jump.cli_id.is_empty()
                                || p_jump.ts > 0
                            {
                                actions::chat_search::jump_to_msg(
                                    p_jump.ts,
                                    p_jump.msg_id.clone(),
                                    p_jump.cli_id.clone(),
                                    cx,
                                );
                            } else {
                                let fb = MsgPreviewModalState {
                                    title: t(lang, "Tin nhắn đã ghim", "Pinned message")
                                        .to_string(),
                                    sender: p_jump.sender.clone(),
                                    body: p_jump.title.clone(),
                                    url: extract_first_url(&p_jump.title).unwrap_or_default(),
                                    ts: p_jump.ts,
                                    hint: t(
                                        lang,
                                        "Tin ghim nằm trước mốc lịch sử đã đồng bộ trên máy",
                                        "Pinned message is older than locally synced history",
                                    )
                                    .to_string(),
                                    restore_item: None,
                                };
                                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                    o.open_modal(ActiveModal::MsgPreview(Box::new(fb)));
                                    cx.notify();
                                });
                            }
                        })
                        .child(icon(IconKind::Pin, 14.0, pal.accent_fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(pin_it.title.clone()),
                                )
                                .when(!pin_it.sender.is_empty(), |el| {
                                    el.child(mask_text_dots(
                                        div()
                                            .w_full()
                                            .text_size(pal.fs(11.0))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(pin_it.sender.clone())
                                            .into_any_element(),
                                        "••••••",
                                        flags.hide_names && !flags.hide_info,
                                        "prv-info-body",
                                        10.5,
                                        pal.muted,
                                    ))
                                }),
                        )
                        .when(!pin_id.is_empty(), |el| {
                            el.child(
                                div()
                                    .id(SharedString::from(format!("info-unpin-{pi}")))
                                    .size(px(22.0))
                                    .rounded(px(Radius::MENU_ITEM))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(pal.danger_alpha(0.18)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        actions::message::unpin_msg_now(pin_id.clone(), cx);
                                    })
                                    .child(icon(IconKind::PinOff, 12.0, pal.danger_fg)),
                            )
                        })
                        .into_any_element();
                    pin_sec = pin_sec.child(mask_content_area_full(
                        pin_card,
                        flags.hide_info,
                        "prv-info-body",
                        0.06,
                        None,
                    ));
                }
            }
        }
        pin_sec.into_any_element()
    }

    pub(super) fn render_polls_section(
        &mut self,
        tid: &str,
        poll_cache: &HashMap<i64, domain::PollInfo>,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let reg = AppRegistry::cloned(cx);
        let raw_polls = reg.polls_for_thread(tid);
        let mut need_hyd = Vec::new();
        let polls: Vec<(domain::PollInfo, i64)> = raw_polls
            .into_iter()
            .map(|e| {
                let p = if let Some(cached) = poll_cache.get(&e.poll.poll_id) {
                    let mut merged = cached.clone();
                    if merged.question.trim().is_empty() {
                        merged.question = e.poll.question.clone();
                    }
                    let opt_sum: i64 = merged.options.iter().map(|o| o.votes).sum();
                    merged.total_votes = merged.total_votes.max(opt_sum);
                    merged
                } else {
                    if e.poll.poll_id > 0
                        && (e.poll.question.trim().is_empty()
                            || e.poll.options.is_empty()
                            || e.poll.total_votes == 0)
                    {
                        need_hyd.push(e.poll.poll_id);
                    }
                    e.poll
                };
                (p, e.ts)
            })
            .collect();

        if !need_hyd.is_empty() {
            let hkey = format!("{tid}:{}", need_hyd.len());
            if self.poll_hyd_key != hkey {
                self.poll_hyd_key = hkey;
                actions::productivity::hydrate_board_polls(need_hyd, cx);
            }
        }

        let create_poll_btn = div()
            .id("info-create-poll-btn")
            .px(px(7.0))
            .py(px(2.0))
            .rounded(px(Radius::MENU_ITEM))
            .bg(pal.accent_soft)
            .border_1()
            .border_color(pal.accent)
            .text_size(pal.fs(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.accent_fg)
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::PollCreate { prefill: None });
                    cx.notify();
                });
            })
            .child(t(lang, "+ Tạo", "+ New"))
            .into_any_element();

        let mut poll_sec = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "polls",
                    title: format!("{} ({})", t(lang, "Bình chọn", "Polls"), polls.len()),
                    right_el: Some(create_poll_btn),
                    load_todos_on_open: false,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("polls") {
            if polls.is_empty() {
                poll_sec =
                    poll_sec.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Chưa có bình chọn nào trong nhóm.",
                        "No polls in this group yet.",
                    )));
            } else {
                for (pi, (p, p_ts)) in polls.iter().enumerate() {
                    let p_click = p.clone();
                    let p_ctx = p.clone();
                    let ts_v = *p_ts;
                    let votes = p
                        .total_votes
                        .max(p.options.iter().map(|o| o.votes).sum::<i64>());
                    let q_disp = if p.question.trim().is_empty() {
                        format!("{} #{}", t(lang, "Bình chọn", "Poll"), p.poll_id)
                    } else {
                        p.question.clone()
                    };

                    let poll_card = div()
                        .id(SharedString::from(format!("info-poll-{pi}")))
                        .w_full()
                        .px(px(9.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let x = f32::from(ev.position.x) as f64;
                            let y = f32::from(ev.position.y) as f64;
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.close_popovers();
                                o.active_menu = Some(ActiveMenu::SideCtx(SideCtxMenu {
                                    target: SideCtxTarget::Poll {
                                        poll: p_ctx.clone(),
                                        ts: ts_v,
                                    },
                                    x,
                                    y,
                                }));
                                cx.notify();
                            });
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::productivity::open_poll_detail(
                                domain::PollModalState {
                                    poll: p_click.clone(),
                                    msg: domain::Message::default(),
                                    creator: String::new(),
                                },
                                cx,
                            );
                        })
                        .child(icon(IconKind::Poll, 15.0, pal.accent_fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(q_disp),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.muted)
                                        .child(format!("{votes} {}", t(lang, "phiếu", "votes")))
                                        .when(p.closed, |el| {
                                            el.child(div().text_color(pal.danger_fg).child(t(
                                                lang,
                                                "Đã khoá",
                                                "Closed",
                                            )))
                                        }),
                                ),
                        )
                        .child(icon(IconKind::ChevronRight, 12.0, pal.muted))
                        .into_any_element();
                    poll_sec = poll_sec.child(mask_content_area_full(
                        poll_card,
                        flags.hide_info,
                        "prv-info-body",
                        0.06,
                        None,
                    ));
                }
            }
        }
        poll_sec.into_any_element()
    }
}
