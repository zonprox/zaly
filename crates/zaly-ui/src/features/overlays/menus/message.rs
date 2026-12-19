//! Message context menu and "More options" submenu rendered at the window root layer.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{Animation, AnimationExt as _, AnyElement, App, Window, div, px};
use zalo_domain::i18n::t;
use zaly_state::{ActiveMenu, ActiveModal, AppRegistry, actions, runtime};

use crate::design::format::{clamp_popover_pos, local_offset_for};
use crate::design::icons::IconKind;
use crate::design::theme::palette_of;
use crate::features::chat::rows::media_run_for_idx;

use super::{
    CtxRowProps, MENU_W, MessageTargetKey, SUB_W, build_menu_ctx, clamp_submenu_pos,
    close_active_popovers, ctx_panel, ctx_row, ctx_sep, live_viewport, media_menu_of, menu_h,
    menu_items, more_items, open_quick_react_menu, popover_backdrop, resolve_message_menu_target,
};

fn run_msg_action(
    target: MessageTargetKey,
    flag: &'static str,
    anchor_x: f64,
    anchor_y: f64,
    cx: &mut App,
) {
    close_active_popovers(cx);
    let Some(idx) = target.resolve_idx(cx) else {
        return;
    };
    let reg = AppRegistry::cloned(cx);
    let (msg_opt, media) = {
        let ch = reg.chat.read(cx);
        let msg = ch.messages.get(idx).cloned();
        let mm = msg.as_ref().and_then(media_menu_of);
        (msg, mm)
    };

    match flag {
        "reply" => actions::message_archive::reply_to_msg(idx, cx),
        "forward" => {
            if let Some(msg) = msg_opt {
                actions::message::open_forward_for_message(msg, Some(idx), cx);
            }
        }
        "copy" => actions::message_archive::copy_msg(idx, cx),
        "select" => {
            if let Some(ref msg) = msg_opt {
                actions::message::enter_select_mode_for_message(msg, cx);
            } else {
                actions::message::enter_select_mode(idx, cx);
            }
        }
        "pin" => actions::message::pin_msg(idx, cx),
        "star" => {
            let currently_starred = msg_opt.as_ref().is_some_and(|m| m.starred);
            actions::message::star_msg(idx, !currently_starred, cx);
        }
        "remind" => actions::message_archive::remind_msg(idx, cx),
        "todo" => actions::productivity::todo_from_msg(idx, cx),
        "recall" => actions::message::recall_msg(idx, cx),
        "delete" => actions::message::delete_msg(idx, true, cx),
        "detail" => actions::message_archive::open_msg_detail(idx, cx),
        "react" => {
            open_quick_react_menu(idx, (anchor_x, anchor_y), cx);
        }
        "viewreact" => {
            reg.overlay.update(cx, |o, cx| {
                o.react_filter = Some((idx, String::new()));
                o.open_modal(ActiveModal::ReactDetail(idx));
                cx.notify();
            });
        }
        "open" => {
            if let Some(mm) = media {
                let is_sticker = msg_opt.as_ref().is_some_and(|m| m.sticker.is_some());
                let is_photo_or_video = msg_opt.as_ref().is_some_and(|m| {
                    matches!(
                        m.kind.as_str(),
                        "chat.photo" | "chat.doodle" | "chat.gif" | "chat.video" | "chat.video.msg"
                    )
                });
                if is_sticker {
                    actions::media::view_outside(mm.url, false, mm.name, cx);
                } else if is_photo_or_video && let Some(ref m) = msg_opt {
                    let is_video = matches!(m.kind.as_str(), "chat.video" | "chat.video.msg");
                    let thumb = m
                        .attachment
                        .as_ref()
                        .map(|a| a.thumb.clone())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| mm.url.clone());
                    let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
                    actions::media::open_media_lightbox(
                        mm.url,
                        thumb,
                        is_video,
                        tid,
                        m.id.clone(),
                        m.cli_id.clone(),
                        cx,
                    );
                } else if mm.savable {
                    actions::media::open_or_download_file(idx, true, cx);
                } else {
                    runtime::open_external(&mm.url);
                }
            }
        }
        "copylink" => {
            if let Some(mm) = media {
                actions::message_archive::copy_text(&mm.url, cx);
            }
        }
        "ocr" => {
            if let Some(mm) = media {
                actions::ocr::run_ocr_for_url(mm.url, cx);
            }
        }
        "save" => {
            crate::features::chat::bubbles::save_album_or_msg_media(idx, cx);
        }
        "savedoc" => {
            let cloud = reg.resolve_cloud_id(cx);
            match cloud {
                Some(cid) => {
                    if let Some(msg) = msg_opt {
                        actions::message::forward_message_now(msg, vec![cid], cx);
                    } else {
                        actions::message::forward_many_now(idx, vec![cid], cx);
                    }
                }
                None => {
                    let lang = reg.lang(cx);
                    reg.show_toast(
                        t(
                            lang,
                            "Không tìm thấy cuộc trò chuyện My Documents",
                            "My Documents conversation not found",
                        ),
                        true,
                        cx,
                    );
                }
            }
        }
        "hidemsg" => {
            let currently_hidden = msg_opt.as_ref().is_some_and(|m| m.hidden);
            actions::message_archive::toggle_msg_hidden_now(idx, !currently_hidden, cx);
        }
        "trashmsg" => {
            actions::message_archive::trash_msg_now(idx, cx);
        }
        _ => {}
    }
}

pub fn render_message_menu(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let offset = local_offset_for(Some(cx));
    let (raw_idx, raw_x, raw_y, more_open) = match reg.overlay.read(cx).active_menu {
        Some(ActiveMenu::Message { idx, x, y, more }) => (idx, x, y, more),
        _ => return None,
    };
    let Some((idx, target)) = resolve_message_menu_target(raw_idx, cx) else {
        close_active_popovers(cx);
        return None;
    };
    let (lang, pal, vp, ctx, album_len) = {
        let ov = reg.overlay.read(cx);
        let ch = reg.chat.read(cx);
        let m = ch.messages.get(idx)?.clone();
        let thread = reg.conversation.read(cx).active_thread().cloned();
        let is_group = thread.as_ref().is_some_and(|th| th.group);
        let album_len = media_run_for_idx(&ch.messages, is_group, idx, offset).len();
        let s = reg.settings.read(cx);
        let ctx = build_menu_ctx(&m, thread.as_ref(), s.shell_settings.ocr_enabled);
        (
            s.lang(),
            palette_of(s),
            live_viewport(ov, window),
            ctx,
            album_len,
        )
    };

    let items = menu_items(&ctx);
    let seps = usize::from(items.contains(&"delete"));
    let est_h = menu_h(items.len(), seps);
    let (mx, my) = clamp_popover_pos(raw_x + 4.0, raw_y + 4.0, MENU_W, est_h, vp);

    let sub_list = more_items(&ctx);
    let sub_seps = usize::from(sub_list.contains(&"recall"));
    let sub_h = menu_h(sub_list.len(), sub_seps);
    let more_idx = items
        .iter()
        .position(|f| *f == "more")
        .unwrap_or(items.len().saturating_sub(2));
    let (sub_x, sub_y, _) =
        clamp_submenu_pos((mx as f64, my as f64), MENU_W, more_idx, (SUB_W, sub_h), vp);

    let mut panel = ctx_panel(mx, my, MENU_W as f32, pal);

    for flag in &items {
        let ov_h = reg.overlay.clone();
        let close_more_hover = move |hovered: &bool, _w: &mut Window, cx: &mut App| {
            if *hovered {
                let is_more = matches!(
                    ov_h.read(cx).active_menu,
                    Some(ActiveMenu::Message { more: true, .. })
                );
                if is_more {
                    ov_h.update(cx, |o, cx| {
                        if let Some(ActiveMenu::Message { more, .. }) = &mut o.active_menu {
                            *more = false;
                            cx.notify();
                        }
                    });
                }
            }
        };

        match *flag {
            "reply" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-reply".into(),
                        kind: IconKind::Reply,
                        label: t(lang, "Trả lời", "Reply").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "reply", mx as f64, my as f64, cx)
                    },
                ));
            }
            "copy" => {
                let target_c = target.clone();
                let is_img_msg = ctx.media.as_ref().is_some_and(|m| m.label == "photo");
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-copy".into(),
                        kind: IconKind::Copy,
                        label: if is_img_msg {
                            t(lang, "Copy hình ảnh", "Copy image")
                        } else {
                            t(lang, "Copy tin nhắn", "Copy message")
                        }
                        .into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| run_msg_action(target_c.clone(), "copy", mx as f64, my as f64, cx),
                ));
            }
            "react" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-react".into(),
                        kind: IconKind::Smile,
                        label: t(lang, "Thả cảm xúc", "React").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "react", mx as f64, my as f64, cx)
                    },
                ));
            }
            "forward" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-forward".into(),
                        kind: IconKind::Forward,
                        label: t(lang, "Chuyển tiếp", "Forward").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "forward", mx as f64, my as f64, cx)
                    },
                ));
            }
            "select" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-select".into(),
                        kind: IconKind::CheckSquare,
                        label: t(lang, "Chọn nhiều tin nhắn", "Select multiple messages").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "select", mx as f64, my as f64, cx)
                    },
                ));
            }
            "copypoll" => {
                let poll = ctx.poll.clone().unwrap_or_default();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-copypoll".into(),
                        kind: IconKind::Poll,
                        label: t(lang, "Tạo bình chọn tương tự", "Create similar poll").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::productivity::poll_copy_new(poll.clone(), cx);
                    },
                ));
            }
            "open" => {
                let target_c = target.clone();
                let media_lbl = match ctx.media.as_ref().map(|mm| mm.label) {
                    Some("photo") => t(lang, "ảnh", "photo"),
                    Some("video") => t(lang, "video", "video"),
                    Some("file") => t(lang, "tệp", "file"),
                    Some("sticker") => t(lang, "sticker", "sticker"),
                    Some("voice") => t(lang, "giọng nói", "voice message"),
                    Some("link") => t(lang, "liên kết", "link"),
                    _ => t(lang, "media", "media"),
                };
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-open".into(),
                        kind: IconKind::ExternalLink,
                        label: format!("{} {media_lbl}", t(lang, "Mở", "Open")).into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| run_msg_action(target_c.clone(), "open", mx as f64, my as f64, cx),
                ));
            }
            "copylink" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-copylink".into(),
                        kind: IconKind::Link,
                        label: t(lang, "Copy liên kết", "Copy link").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "copylink", mx as f64, my as f64, cx)
                    },
                ));
            }
            "ocr" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-ocr".into(),
                        kind: IconKind::Sparkles,
                        label: t(lang, "Đọc chữ từ ảnh (OCR)", "Extract text (OCR)").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| run_msg_action(target_c.clone(), "ocr", mx as f64, my as f64, cx),
                ));
            }
            "save" => {
                let target_c = target.clone();
                let save_lbl = if album_len > 1 {
                    if lang.is_en() {
                        format!("Save all ({album_len})")
                    } else {
                        format!("Lưu tất cả ({album_len})")
                    }
                } else {
                    t(lang, "Lưu về máy", "Save to device").to_string()
                };
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-save".into(),
                        kind: IconKind::Download,
                        label: save_lbl.into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| run_msg_action(target_c.clone(), "save", mx as f64, my as f64, cx),
                ));
            }
            "pin" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-pin".into(),
                        kind: IconKind::Pin,
                        label: t(lang, "Ghim tin nhắn", "Pin message").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| run_msg_action(target_c.clone(), "pin", mx as f64, my as f64, cx),
                ));
            }
            "star" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-star".into(),
                        kind: if ctx.starred {
                            IconKind::StarFilled
                        } else {
                            IconKind::Star
                        },
                        label: if ctx.starred {
                            t(lang, "Bỏ đánh dấu", "Unstar message")
                        } else {
                            t(lang, "Đánh dấu tin nhắn", "Star message")
                        }
                        .into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| run_msg_action(target_c.clone(), "star", mx as f64, my as f64, cx),
                ));
            }
            "remind" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-remind".into(),
                        kind: IconKind::Clock,
                        label: t(lang, "Nhắc hẹn (+10′)", "Remind (+10m)").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "remind", mx as f64, my as f64, cx)
                    },
                ));
            }
            "todo" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-todo".into(),
                        kind: IconKind::Check,
                        label: t(lang, "Giao việc từ tin nhắn", "Create To-Do from message").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| run_msg_action(target_c.clone(), "todo", mx as f64, my as f64, cx),
                ));
            }
            "viewreact" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-viewreact".into(),
                        kind: IconKind::Heart,
                        label: t(lang, "Xem cảm xúc", "View reactions").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "viewreact", mx as f64, my as f64, cx)
                    },
                ));
            }
            "detail" => {
                let target_c = target.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-detail".into(),
                        kind: IconKind::Info,
                        label: t(lang, "Xem chi tiết", "View details").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "detail", mx as f64, my as f64, cx)
                    },
                ));
            }
            "more" => {
                let ov_mo = reg.overlay.clone();
                let ov_mc = reg.overlay.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-more".into(),
                        kind: IconKind::MoreHoriz,
                        label: t(lang, "Tuỳ chọn khác", "More options").into(),
                        danger: false,
                        has_chevron: true,
                        active: more_open,
                        pal,
                        on_hover: Some(Box::new(move |hovered, _, cx| {
                            if *hovered {
                                ov_mo.update(cx, |o, cx| {
                                    if let Some(ActiveMenu::Message { more, .. }) =
                                        &mut o.active_menu
                                        && !*more
                                    {
                                        *more = true;
                                        cx.notify();
                                    }
                                });
                            }
                        })),
                    },
                    move |_, cx| {
                        ov_mc.update(cx, |o, cx| {
                            if let Some(ActiveMenu::Message { more, .. }) = &mut o.active_menu {
                                *more = !*more;
                                cx.notify();
                            }
                        });
                    },
                ));
            }
            "delete" => {
                let target_c = target.clone();
                let del_lbl = if album_len > 1 {
                    if lang.is_en() {
                        format!("Delete all ({album_len}) for me")
                    } else {
                        format!("Xóa tất cả ({album_len}) ở phía tôi")
                    }
                } else {
                    t(lang, "Xóa chỉ ở phía tôi", "Delete for me only").to_string()
                };
                panel = panel.child(ctx_sep(pal)).child(ctx_row(
                    CtxRowProps {
                        id: "mctx-delete".into(),
                        kind: IconKind::Trash,
                        label: del_lbl.into(),
                        danger: true,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(close_more_hover)),
                    },
                    move |_, cx| {
                        run_msg_action(target_c.clone(), "delete", mx as f64, my as f64, cx)
                    },
                ));
            }
            _ => {}
        }
    }

    let mut layer = div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .child(popover_backdrop("msg-menu-backdrop", move |_, cx| {
            close_active_popovers(cx);
        }))
        .child(if pal.reduce_motion {
            panel.into_any_element()
        } else {
            panel
                .with_animation(
                    "msg-menu-enter",
                    Animation::new(Duration::from_millis(135)).with_easing(gpui::ease_out_quint()),
                    |el, delta| el.opacity(0.25 + 0.75 * delta).mt(px((1.0 - delta) * 4.0)),
                )
                .into_any_element()
        });

    if more_open {
        let mut sub_panel = ctx_panel(sub_x, sub_y, SUB_W as f32, pal);
        for mflag in &sub_list {
            match *mflag {
                "savedoc" => {
                    let target_c = target.clone();
                    sub_panel = sub_panel.child(ctx_row(
                        CtxRowProps {
                            id: "mctx-sub-savedoc".into(),
                            kind: IconKind::Cloud,
                            label: t(lang, "Lưu vào My Documents", "Save to My Documents").into(),
                            danger: false,
                            has_chevron: false,
                            active: false,
                            pal,
                            on_hover: None,
                        },
                        move |_, cx| {
                            run_msg_action(target_c.clone(), "savedoc", mx as f64, my as f64, cx)
                        },
                    ));
                }
                "remind" => {
                    let target_c = target.clone();
                    sub_panel = sub_panel.child(ctx_row(
                        CtxRowProps {
                            id: "mctx-sub-remind".into(),
                            kind: IconKind::Bell,
                            label: t(lang, "Tạo nhắc hẹn (+10′)", "Create reminder (+10m)").into(),
                            danger: false,
                            has_chevron: false,
                            active: false,
                            pal,
                            on_hover: None,
                        },
                        move |_, cx| {
                            run_msg_action(target_c.clone(), "remind", mx as f64, my as f64, cx)
                        },
                    ));
                }
                "detail" => {
                    let target_c = target.clone();
                    sub_panel = sub_panel.child(ctx_row(
                        CtxRowProps {
                            id: "mctx-sub-detail".into(),
                            kind: IconKind::Info,
                            label: t(lang, "Xem chi tiết", "View details").into(),
                            danger: false,
                            has_chevron: false,
                            active: false,
                            pal,
                            on_hover: None,
                        },
                        move |_, cx| {
                            run_msg_action(target_c.clone(), "detail", mx as f64, my as f64, cx)
                        },
                    ));
                }
                "hidemsg" => {
                    let target_c = target.clone();
                    sub_panel = sub_panel.child(ctx_row(
                        CtxRowProps {
                            id: "mctx-sub-hide".into(),
                            kind: if ctx.hidden {
                                IconKind::Eye
                            } else {
                                IconKind::EyeOff
                            },
                            label: if ctx.hidden {
                                t(lang, "Bỏ ẩn tin nhắn", "Unhide message")
                            } else {
                                t(lang, "Ẩn tin nhắn", "Hide message")
                            }
                            .into(),
                            danger: false,
                            has_chevron: false,
                            active: false,
                            pal,
                            on_hover: None,
                        },
                        move |_, cx| {
                            run_msg_action(target_c.clone(), "hidemsg", mx as f64, my as f64, cx)
                        },
                    ));
                }
                "trashmsg" => {
                    let target_c = target.clone();
                    let trash_lbl = if album_len > 1 {
                        if lang.is_en() {
                            format!("Move all ({album_len}) to Trash")
                        } else {
                            format!("Chuyển tất cả ({album_len}) vào Thùng rác")
                        }
                    } else {
                        t(lang, "Chuyển vào Thùng rác", "Move to Trash").to_string()
                    };
                    sub_panel = sub_panel.child(ctx_row(
                        CtxRowProps {
                            id: "mctx-sub-trash".into(),
                            kind: IconKind::Trash,
                            label: trash_lbl.into(),
                            danger: false,
                            has_chevron: false,
                            active: false,
                            pal,
                            on_hover: None,
                        },
                        move |_, cx| {
                            run_msg_action(target_c.clone(), "trashmsg", mx as f64, my as f64, cx)
                        },
                    ));
                }
                "recall" => {
                    let target_c = target.clone();
                    let rec_lbl = if album_len > 1 {
                        if lang.is_en() {
                            format!("Recall all ({album_len})")
                        } else {
                            format!("Thu hồi tất cả ({album_len})")
                        }
                    } else {
                        t(lang, "Thu hồi", "Recall").to_string()
                    };
                    sub_panel = sub_panel.child(ctx_sep(pal)).child(ctx_row(
                        CtxRowProps {
                            id: "mctx-sub-recall".into(),
                            kind: IconKind::RotateCw,
                            label: rec_lbl.into(),
                            danger: false,
                            has_chevron: false,
                            active: false,
                            pal,
                            on_hover: None,
                        },
                        move |_, cx| {
                            run_msg_action(target_c.clone(), "recall", mx as f64, my as f64, cx)
                        },
                    ));
                }
                _ => {}
            }
        }
        layer = layer.child(sub_panel);
    }

    Some(layer.into_any_element())
}
