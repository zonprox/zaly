//! Thread context menu (with mute duration submenu and label tags).

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, FontWeight, MouseButton, SharedString, Window,
    div, px,
};
use zalo_domain::i18n::t;
use zaly_state::{ActiveMenu, ActiveModal, AppRegistry, actions};

use crate::design::format::clamp_popover_pos;
use crate::design::icons::IconKind;
use crate::design::theme::palette_of;
use crate::features::sidebar::entries::is_other_thread;

use super::{
    CtxRowProps, HoverHandler, clamp_submenu_pos, close_active_popovers, ctx_panel, ctx_row,
    ctx_sep, live_viewport, menu_h, parse_css_hex_color, popover_backdrop,
};

pub fn render_thread_context_menu(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let (lang, pal, tid, raw_x, raw_y, thread, labels, mute_sub, vp) = {
        let ov = reg.overlay.read(cx);
        let (tid, raw_x, raw_y, mute_sub) = match &ov.active_menu {
            Some(ActiveMenu::Thread {
                tid,
                x,
                y,
                mute_sub,
            }) => (tid.clone(), *x, *y, *mute_sub),
            _ => return None,
        };
        let conv = reg.conversation.read(cx);
        let thread = conv.threads.iter().find(|t| t.id == tid)?.clone();
        let s = reg.settings.read(cx);
        (
            s.lang(),
            palette_of(s),
            tid,
            raw_x,
            raw_y,
            thread,
            conv.conv_labels.clone(),
            mute_sub,
            live_viewport(ov, window),
        )
    };

    let mw = 248.0;
    let est_h = if labels.is_empty() { 340.0 } else { 408.0 };
    let (mx, my) = clamp_popover_pos(raw_x + 2.0, raw_y + 2.0, mw, est_h, vp);

    let mute_row_idx = if labels.is_empty() { 3 } else { 5 };
    let mute_sub_w = 224.0;
    let mute_sub_h = menu_h(4, 0);
    let (sub_x, sub_y, _) = clamp_submenu_pos(
        (mx as f64, my as f64),
        mw,
        mute_row_idx,
        (mute_sub_w, mute_sub_h),
        vp,
    );

    let is_other = is_other_thread(&thread);
    let mut panel = ctx_panel(mx, my, mw as f32, pal);

    let make_close_mute = |ov_entity: gpui::Entity<zaly_state::OverlayStore>| -> HoverHandler {
        Box::new(move |hovered, _, cx| {
            if *hovered {
                let is_open = matches!(
                    ov_entity.read(cx).active_menu,
                    Some(ActiveMenu::Thread { mute_sub: true, .. })
                );
                if is_open {
                    ov_entity.update(cx, |o, cx| {
                        if let Some(ActiveMenu::Thread { mute_sub, .. }) = &mut o.active_menu {
                            *mute_sub = false;
                            cx.notify();
                        }
                    });
                }
            }
        })
    };

    {
        let tid_p = tid.clone();
        let pinned = thread.pinned;
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-pin".into(),
                kind: if pinned {
                    IconKind::PinOff
                } else {
                    IconKind::Pin
                },
                label: if pinned {
                    t(lang, "Bỏ ghim hội thoại", "Unpin conversation")
                } else {
                    t(lang, "Ghim hội thoại", "Pin conversation")
                }
                .into(),
                danger: false,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                actions::conv::conv_for_thread(tid_p.clone(), "pin", !pinned, cx);
            },
        ));
    }

    {
        let tid_a = tid.clone();
        let archived = thread.archived;
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-archive".into(),
                kind: IconKind::Filter,
                label: if is_other {
                    t(lang, "Chuyển sang Ưu tiên", "Move to Focused")
                } else {
                    t(lang, "Chuyển sang Khác", "Move to Other")
                }
                .into(),
                danger: false,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                actions::conv::conv_for_thread(tid_a.clone(), "archive", !archived, cx);
            },
        ));
    }

    {
        let tid_u = tid.clone();
        let has_unread = thread.unread > 0;
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-unread".into(),
                kind: IconKind::Chat,
                label: if has_unread {
                    t(lang, "Đánh dấu đã đọc", "Mark as read")
                } else {
                    t(lang, "Đánh dấu chưa đọc", "Mark as unread")
                }
                .into(),
                danger: false,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                actions::conv::conv_for_thread(tid_u.clone(), "unread", !has_unread, cx);
            },
        ));
    }

    if !labels.is_empty() {
        let mut chips = div().flex().flex_wrap().gap(px(5.0)).pt(px(4.0));
        for lb in &labels {
            let on = thread.label_ids.contains(&lb.id);
            let dot_color = parse_css_hex_color(&lb.color, pal.accent);
            let tid_l = tid.clone();
            let is_grp = thread.group;
            let lid = lb.id;
            chips = chips.child(
                div()
                    .id(SharedString::from(format!("tctx-lbl-{lid}")))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded_full()
                    .bg(if on { pal.accent_soft } else { pal.surface2 })
                    .border_1()
                    .border_color(if on { pal.accent } else { pal.border })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::conv::toggle_thread_label_now(tid_l.clone(), is_grp, lid, cx);
                    })
                    .child(
                        div()
                            .size(px(8.0))
                            .rounded_full()
                            .bg(dot_color)
                            .flex_shrink_0(),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(if on {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if on { pal.accent_fg } else { pal.text2 })
                            .child(lb.text.clone()),
                    ),
            );
        }
        panel = panel.child(ctx_sep(pal)).child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.muted)
                        .child(t(lang, "Phân loại", "Labels")),
                )
                .child(chips),
        );
    }

    panel = panel.child(ctx_sep(pal));

    if thread.muted {
        let tid_m = tid.clone();
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-unmute".into(),
                kind: IconKind::Unmute,
                label: t(lang, "Bật lại thông báo", "Unmute notifications").into(),
                danger: false,
                has_chevron: false,
                active: false,
                pal,
                on_hover: None,
            },
            move |_, cx| {
                close_active_popovers(cx);
                actions::conv::mute_thread_duration(
                    tid_m.clone(),
                    false,
                    -1,
                    t(lang, "Đã bật lại thông báo", "Notifications unmuted"),
                    cx,
                );
            },
        ));
    } else {
        let ov_h = reg.overlay.clone();
        let ov_c = reg.overlay.clone();
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-mute".into(),
                kind: IconKind::Mute,
                label: t(lang, "Tắt thông báo", "Mute notifications").into(),
                danger: false,
                has_chevron: true,
                active: mute_sub,
                pal,
                on_hover: Some(Box::new(move |hovered, _, cx| {
                    if *hovered {
                        ov_h.update(cx, |o, cx| {
                            if let Some(ActiveMenu::Thread { mute_sub, .. }) = &mut o.active_menu
                                && !*mute_sub
                            {
                                *mute_sub = true;
                                cx.notify();
                            }
                        });
                    }
                })),
            },
            move |_, cx| {
                ov_c.update(cx, |o, cx| {
                    if let Some(ActiveMenu::Thread { mute_sub, .. }) = &mut o.active_menu {
                        *mute_sub = !*mute_sub;
                        cx.notify();
                    }
                });
            },
        ));
    }

    if !thread.group && !thread.oa && !thread.cloud {
        let tid_g = tid.clone();
        let ov_g = reg.overlay.clone();
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-add-group".into(),
                kind: IconKind::UserPlus,
                label: t(lang, "Thêm vào nhóm", "Add to group").into(),
                danger: false,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                ov_g.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::AddToGroup(tid_g.clone()));
                    cx.notify();
                });
            },
        ));
    } else {
        let tid_i = tid.clone();
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-info".into(),
                kind: IconKind::Info,
                label: t(lang, "Xem thông tin hội thoại", "View conversation info").into(),
                danger: false,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                actions::social::open_thread_profile(tid_i.clone(), cx);
            },
        ));
    }

    {
        let tid_h = tid.clone();
        let name_h = thread.name.clone();
        let hidden = thread.hidden;
        let ov_h = reg.overlay.clone();
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-hide".into(),
                kind: if hidden {
                    IconKind::Eye
                } else {
                    IconKind::EyeOff
                },
                label: if hidden {
                    t(lang, "Bỏ ẩn trò chuyện", "Unhide conversation")
                } else {
                    t(lang, "Ẩn trò chuyện", "Hide conversation")
                }
                .into(),
                danger: false,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                if hidden {
                    actions::conv::unhide_conv_now(tid_h.clone(), cx);
                } else {
                    ov_h.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::HideConversation {
                            tid: tid_h.clone(),
                            name: name_h.clone(),
                        });
                        cx.notify();
                    });
                }
            },
        ));
    }

    panel = panel.child(ctx_sep(pal));

    if thread.group {
        let tid_lv = tid.clone();
        let name_lv = thread.name.clone();
        let ov_lv = reg.overlay.clone();
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-leave".into(),
                kind: IconKind::Logout,
                label: t(lang, "Rời nhóm", "Leave group").into(),
                danger: true,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                ov_lv.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::ConfirmThreadAction {
                        tid: tid_lv.clone(),
                        kind: "leave".to_string(),
                        label: name_lv.clone(),
                    });
                    cx.notify();
                });
            },
        ));
    }

    {
        let tid_d = tid.clone();
        let name_d = thread.name.clone();
        let ov_d = reg.overlay.clone();
        panel = panel.child(ctx_row(
            CtxRowProps {
                id: "tctx-delete".into(),
                kind: IconKind::Trash,
                label: t(lang, "Xoá hội thoại", "Delete conversation").into(),
                danger: true,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(make_close_mute(reg.overlay.clone())),
            },
            move |_, cx| {
                close_active_popovers(cx);
                ov_d.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::ConfirmThreadAction {
                        tid: tid_d.clone(),
                        kind: "delete".to_string(),
                        label: name_d.clone(),
                    });
                    cx.notify();
                });
            },
        ));
    }

    let mut layer = div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .child(popover_backdrop("thread-menu-backdrop", move |_, cx| {
            close_active_popovers(cx);
        }))
        .child(if pal.reduce_motion {
            panel.into_any_element()
        } else {
            panel
                .with_animation(
                    "thread-menu-enter",
                    Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                    |el, delta| el.opacity(0.25 + 0.75 * delta).mt(px((1.0 - delta) * 4.0)),
                )
                .into_any_element()
        });

    if mute_sub && !thread.muted {
        let mut sub_panel = ctx_panel(sub_x, sub_y, mute_sub_w as f32, pal);
        for (i, (vi_lbl, en_lbl, dur)) in [
            ("Trong 1 giờ", "For 1 hour", 3600i64),
            ("Trong 4 giờ", "For 4 hours", 14400i64),
            ("Đến 8:00 sáng", "Until 8:00 AM", 28800i64),
            ("Cho đến khi mở lại", "Until turned back on", -1i64),
        ]
        .iter()
        .enumerate()
        {
            let tid_m = tid.clone();
            let dur_v = *dur;
            sub_panel = sub_panel.child(ctx_row(
                CtxRowProps {
                    id: SharedString::from(format!("tctx-mute-dur-{i}")).into(),
                    kind: IconKind::Clock,
                    label: t(lang, vi_lbl, en_lbl).into(),
                    danger: false,
                    has_chevron: false,
                    active: false,
                    pal,
                    on_hover: None,
                },
                move |_, cx| {
                    close_active_popovers(cx);
                    actions::conv::mute_thread_duration(
                        tid_m.clone(),
                        true,
                        dur_v,
                        t(lang, "Đã tắt thông báo", "Notifications muted"),
                        cx,
                    );
                },
            ));
        }
        layer = layer.child(sub_panel);
    }

    Some(layer.into_any_element())
}

/// Context menu for the aggregated "Messages from Strangers" sidebar row (pin/unpin).
pub fn render_strangers_group_menu(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let (lang, pal, raw_x, raw_y, pinned, vp) = {
        let ov = reg.overlay.read(cx);
        let (raw_x, raw_y) = match &ov.active_menu {
            Some(ActiveMenu::StrangersGroup { x, y }) => (*x, *y),
            _ => return None,
        };
        let s = reg.settings.read(cx);
        (
            s.lang(),
            palette_of(s),
            raw_x,
            raw_y,
            s.shell_settings.pin_strangers_group,
            live_viewport(ov, window),
        )
    };

    let mw = 236.0;
    let est_h = menu_h(1, 0);
    let (mx, my) = clamp_popover_pos(raw_x + 2.0, raw_y + 2.0, mw, est_h, vp);

    let next_pin = !pinned;
    let panel = ctx_panel(mx, my, mw as f32, pal).child(ctx_row(
        CtxRowProps {
            id: "strangers-pin-toggle".into(),
            kind: if pinned {
                IconKind::PinOff
            } else {
                IconKind::Pin
            },
            label: if pinned {
                t(lang, "Bỏ ghim tin nhắn người lạ", "Unpin Stranger Messages")
            } else {
                t(
                    lang,
                    "Ghim tin nhắn người lạ lên đầu",
                    "Pin Stranger Messages to Top",
                )
            }
            .into(),
            danger: false,
            has_chevron: false,
            active: false,
            pal,
            on_hover: None,
        },
        move |_, cx| {
            close_active_popovers(cx);
            let reg = AppRegistry::cloned(cx);
            let _ = reg.update_shell_settings(
                &zalo_domain::model::settings::ShellSettingsPatch {
                    pin_strangers_group: Some(next_pin),
                    ..Default::default()
                },
                cx,
            );
        },
    ));

    let layer = div()
        .id("strangers-menu-layer")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .child(popover_backdrop("strangers-menu-backdrop", move |_, cx| {
            close_active_popovers(cx);
        }))
        .child(if pal.reduce_motion {
            panel.into_any_element()
        } else {
            panel
                .with_animation(
                    "strangers-menu-enter",
                    Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                    |el, delta| el.opacity(0.25 + 0.75 * delta).mt(px((1.0 - delta) * 4.0)),
                )
                .into_any_element()
        });

    Some(layer.into_any_element())
}
