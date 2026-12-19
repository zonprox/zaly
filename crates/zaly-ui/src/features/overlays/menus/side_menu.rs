//! Info-board side context menu (Poll / Reminder / Pinned message items).

use gpui::prelude::*;
use gpui::{AnyElement, App, Window, div};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{
    ActiveMenu, ActiveModal, AppRegistry, MsgPreviewModalState, ReminderDetailState, SideCtxTarget,
    actions,
};

use crate::design::format::{clamp_popover_pos, fmt_time, local_offset_for};
use crate::design::icons::IconKind;
use crate::design::theme::palette_of;

use super::{
    CtxRowProps, close_active_popovers, ctx_panel, ctx_row, ctx_sep, live_viewport, menu_h,
    popover_backdrop,
};

pub fn render_side_context_menu(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let offset = local_offset_for(Some(cx));
    let (lang, pal, menu, vp) = {
        let ov = reg.overlay.read(cx);
        let menu = match &ov.active_menu {
            Some(ActiveMenu::SideCtx(m)) => m.clone(),
            _ => return None,
        };
        let s = reg.settings.read(cx);
        (s.lang(), palette_of(s), menu, live_viewport(ov, window))
    };

    let mw = 240.0;
    let (item_cnt, sep_cnt) = match &menu.target {
        SideCtxTarget::Poll { .. } => (3, 0),
        SideCtxTarget::Reminder { id, .. } => {
            if id.is_empty() {
                (3, 0)
            } else {
                (4, 1)
            }
        }
        SideCtxTarget::Pinned { id, .. } => {
            if id.is_empty() {
                (2, 0)
            } else {
                (3, 1)
            }
        }
    };
    let mh = menu_h(item_cnt, sep_cnt);
    let (mx, my) = clamp_popover_pos(menu.x + 2.0, menu.y + 2.0, mw, mh, vp);
    let mut panel = ctx_panel(mx, my, mw as f32, pal);

    match menu.target {
        SideCtxTarget::Poll { poll, ts } => {
            let poll_dup = poll.clone();
            let poll_view = poll;
            panel = panel
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-poll-jump".into(),
                        kind: IconKind::Search,
                        label: t(lang, "Tìm lại vị trí", "Jump to message").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::chat_search::jump_to(ts, cx);
                    },
                ))
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-poll-dup".into(),
                        kind: IconKind::Poll,
                        label: t(lang, "Tạo bình chọn tương tự", "Create similar poll").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::productivity::poll_copy_new(poll_dup.clone(), cx);
                    },
                ))
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-poll-view".into(),
                        kind: IconKind::Info,
                        label: t(lang, "Xem chi tiết", "View details").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::productivity::open_poll_detail(
                            domain::PollModalState {
                                poll: poll_view.clone(),
                                msg: domain::Message::default(),
                                creator: String::new(),
                            },
                            cx,
                        );
                    },
                ));
        }
        SideCtxTarget::Reminder {
            id,
            title,
            ts,
            creator,
        } => {
            let id_open = id.clone();
            let title_open = title.clone();
            let title_copy = title;
            let ov_r = reg.overlay.clone();
            panel = panel
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-rem-view".into(),
                        kind: IconKind::Info,
                        label: t(lang, "Xem chi tiết", "View details").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        ov_r.update(cx, |o, cx| {
                            o.open_modal(ActiveModal::ReminderDetail(ReminderDetailState {
                                id: id_open.clone(),
                                title: title_open.clone(),
                                creator: creator.clone(),
                                created_ts: ts,
                                due_text: fmt_time(ts, offset),
                                due_ts: ts,
                                repeat_label: t(lang, "Không lặp lại", "Does not repeat")
                                    .to_string(),
                            }));
                            cx.notify();
                        });
                    },
                ))
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-rem-jump".into(),
                        kind: IconKind::Search,
                        label: t(lang, "Tìm lại vị trí", "Jump to message").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::chat_search::jump_to(ts, cx);
                    },
                ))
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-rem-copy".into(),
                        kind: IconKind::Copy,
                        label: t(lang, "Copy nội dung", "Copy content").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::message_archive::copy_text(&title_copy, cx);
                    },
                ));
            if !id.is_empty() {
                panel = panel.child(ctx_sep(pal)).child(ctx_row(
                    CtxRowProps {
                        id: "sctx-rem-del".into(),
                        kind: IconKind::Trash,
                        label: t(lang, "Xoá nhắc hẹn", "Delete reminder").into(),
                        danger: true,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::productivity::reminder_remove_now(id.clone(), cx);
                    },
                ));
            }
        }
        SideCtxTarget::Pinned {
            id,
            msg_id,
            cli_id,
            ts,
            sender,
            title,
        } => {
            let title_jump = title.clone();
            let title_copy = title;
            panel = panel
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-pin-jump".into(),
                        kind: IconKind::Search,
                        label: t(lang, "Tìm lại vị trí", "Jump to message").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        let reg = AppRegistry::cloned(cx);
                        let found_in_mem = reg.chat.read(cx).messages.iter().any(|m| {
                            (!msg_id.is_empty() && m.id == msg_id)
                                || (!cli_id.is_empty() && m.cli_id == cli_id)
                                || (ts > 0 && m.ts == ts)
                        });
                        if found_in_mem {
                            actions::chat_search::jump_to_msg(
                                ts,
                                msg_id.clone(),
                                cli_id.clone(),
                                cx,
                            );
                        } else {
                            let url_fb = title_jump
                                .split_whitespace()
                                .find(|w| w.starts_with("http://") || w.starts_with("https://"))
                                .unwrap_or("")
                                .to_string();
                            let fb = MsgPreviewModalState {
                                title: t(lang, "Tin nhắn đã ghim", "Pinned message").to_string(),
                                sender: sender.clone(),
                                body: title_jump.clone(),
                                url: url_fb,
                                ts,
                                hint: t(
                                    lang,
                                    "Tin ghim nằm trước mốc lịch sử đã đồng bộ trên máy",
                                    "Pinned message is older than locally synced history",
                                )
                                .to_string(),
                                restore_item: None,
                            };
                            reg.overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::MsgPreview(Box::new(fb)));
                                cx.notify();
                            });
                        }
                    },
                ))
                .child(ctx_row(
                    CtxRowProps {
                        id: "sctx-pin-copy".into(),
                        kind: IconKind::Copy,
                        label: t(lang, "Copy nội dung", "Copy content").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::message_archive::copy_text(&title_copy, cx);
                    },
                ));
            if !id.is_empty() {
                panel = panel.child(ctx_sep(pal)).child(ctx_row(
                    CtxRowProps {
                        id: "sctx-pin-unpin".into(),
                        kind: IconKind::PinOff,
                        label: t(lang, "Bỏ ghim", "Unpin").into(),
                        danger: true,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: None,
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::message::unpin_msg_now(id.clone(), cx);
                    },
                ));
            }
        }
    }

    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .child(popover_backdrop("side-menu-backdrop", move |_, cx| {
                close_active_popovers(cx);
            }))
            .child(panel)
            .into_any_element(),
    )
}
