//! Message context menu and "More Options" submenu rendered at the window root layer.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{Animation, AnimationExt as _, AnyElement, App, SharedString, Window, div, px};
use zalo_domain::i18n::t;
use zaly_state::{ActiveMenu, ActiveModal, AppRegistry, actions};

use crate::design::format::{clamp_popover_pos, local_offset_for};
use crate::design::icons::IconKind;
use crate::design::theme::palette_of;
use crate::features::chat::rows::media_run_for_idx;

use super::{
    CtxRowProps, MENU_W, MessageTargetKey, SUB_W, active_menu_selected_text, build_menu_ctx,
    clamp_submenu_pos, close_active_popovers, ctx_panel, ctx_row, ctx_sep, live_viewport,
    media_menu_of, menu_h, menu_items_for_tile, more_items, open_quick_react_menu,
    popover_backdrop, resolve_message_menu_target,
};

fn run_msg_action(
    target: MessageTargetKey,
    flag: &'static str,
    anchor_x: f64,
    anchor_y: f64,
    single_tile: bool,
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
            if single_tile {
                if let Some(msg) = msg_opt {
                    actions::message::open_forward_for_message(msg, Some(idx), cx);
                }
            } else {
                let offset = local_offset_for(Some(cx));
                let run = {
                    let ch = reg.chat.read(cx);
                    let is_group = reg
                        .conversation
                        .read(cx)
                        .active_thread()
                        .is_some_and(|th| th.group);
                    media_run_for_idx(&ch.messages, is_group, idx, offset)
                };
                if run.len() > 1 {
                    actions::message::open_forward_for_indices(&run, cx);
                } else if let Some(msg) = msg_opt {
                    actions::message::open_forward_for_message(msg, Some(idx), cx);
                }
            }
        }
        "copy" => actions::message_archive::copy_msg(idx, cx),
        "copycaption" => {
            if let Some(ref m) = msg_opt {
                let caption = crate::features::chat::bubbles::meta::photo_caption_of_msg(m);
                if !caption.is_empty() {
                    actions::message_archive::copy_text(&caption, cx);
                }
            }
        }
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
                    crate::features::open_url_or_group_invite(&mm.url, cx);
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
            if single_tile {
                if let Some(mm) = media {
                    actions::media::save_single_album_tile(mm.url, mm.name, cx);
                }
            } else {
                crate::features::chat::bubbles::save_album_or_msg_media(idx, cx);
            }
        }
        "save_all" => {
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
    let (raw_idx, raw_x, raw_y, more_open, single_tile) = match reg.overlay.read(cx).active_menu {
        Some(ActiveMenu::Message {
            idx,
            x,
            y,
            more,
            single_tile,
        }) => (idx, x, y, more, single_tile),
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
        let mut ctx = build_menu_ctx(&m, thread.as_ref(), s.shell_settings.ocr_enabled);
        if !single_tile {
            ctx.selected_text = active_menu_selected_text(cx);
        }
        (
            s.lang(),
            palette_of(s),
            live_viewport(ov, window),
            ctx,
            album_len,
        )
    };

    let items = menu_items_for_tile(&ctx, single_tile, album_len);
    let display_album_len = if single_tile { 1 } else { album_len };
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

    let act_row = |id: &'static str,
                   kind: IconKind,
                   label: SharedString,
                   danger: bool,
                   flag: &'static str| {
        let ov_h = reg.overlay.clone();
        let target_c = target.clone();
        let on_hover = Box::new(move |hovered: &bool, _w: &mut Window, cx: &mut App| {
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
        });
        ctx_row(
            CtxRowProps {
                id: id.into(),
                kind,
                label,
                danger,
                has_chevron: false,
                active: false,
                pal,
                on_hover: Some(on_hover),
            },
            move |_, cx| {
                run_msg_action(
                    target_c.clone(),
                    flag,
                    mx as f64,
                    my as f64,
                    single_tile,
                    cx,
                )
            },
        )
    };

    for flag in &items {
        match *flag {
            "copyselected" => {
                let sel_text = ctx.selected_text.clone().unwrap_or_default();
                let ov_h = reg.overlay.clone();
                let on_hover = Box::new(move |hovered: &bool, _w: &mut Window, cx: &mut App| {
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
                });
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-copyselected".into(),
                        kind: IconKind::Copy,
                        label: t(lang, "Sao chép đoạn đã chọn", "Copy selected text").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(on_hover),
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        if !sel_text.trim().is_empty() {
                            actions::message_archive::copy_text(&sel_text, cx);
                        }
                    },
                ));
            }
            "reply" => {
                panel = panel.child(act_row(
                    "mctx-reply",
                    IconKind::Reply,
                    t(lang, "Trả lời", "Reply").into(),
                    false,
                    "reply",
                ));
            }
            "copy" => {
                let is_img_msg = ctx.media.as_ref().is_some_and(|m| m.label == "photo");
                let lbl = if is_img_msg {
                    t(lang, "Copy hình ảnh", "Copy image")
                } else {
                    t(lang, "Copy tin nhắn", "Copy message")
                };
                panel = panel.child(act_row(
                    "mctx-copy",
                    IconKind::Copy,
                    lbl.into(),
                    false,
                    "copy",
                ));
            }
            "copycaption" => {
                panel = panel.child(act_row(
                    "mctx-copycaption",
                    IconKind::Copy,
                    t(lang, "Copy chú thích", "Copy caption").into(),
                    false,
                    "copycaption",
                ));
            }
            "react" => {
                panel = panel.child(act_row(
                    "mctx-react",
                    IconKind::Smile,
                    t(lang, "Thả cảm xúc", "React").into(),
                    false,
                    "react",
                ));
            }
            "forward" => {
                panel = panel.child(act_row(
                    "mctx-forward",
                    IconKind::Forward,
                    t(lang, "Chuyển tiếp", "Forward").into(),
                    false,
                    "forward",
                ));
            }
            "select" => {
                panel = panel.child(act_row(
                    "mctx-select",
                    IconKind::CheckSquare,
                    t(lang, "Chọn nhiều tin nhắn", "Select multiple messages").into(),
                    false,
                    "select",
                ));
            }
            "copypoll" => {
                let poll = ctx.poll.clone().unwrap_or_default();
                let ov_h = reg.overlay.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-copypoll".into(),
                        kind: IconKind::Poll,
                        label: t(lang, "Tạo bình chọn tương tự", "Create similar poll").into(),
                        danger: false,
                        has_chevron: false,
                        active: false,
                        pal,
                        on_hover: Some(Box::new(move |hovered: &bool, _, cx| {
                            if *hovered {
                                ov_h.update(cx, |o, cx| {
                                    if let Some(ActiveMenu::Message { more, .. }) =
                                        &mut o.active_menu
                                        && *more
                                    {
                                        *more = false;
                                        cx.notify();
                                    }
                                });
                            }
                        })),
                    },
                    move |_, cx| {
                        close_active_popovers(cx);
                        actions::productivity::poll_copy_new(poll.clone(), cx);
                    },
                ));
            }
            "open" => {
                let media_lbl = match ctx.media.as_ref().map(|mm| mm.label) {
                    Some("photo") => t(lang, "ảnh", "photo"),
                    Some("video") => t(lang, "video", "video"),
                    Some("file") => t(lang, "tệp", "file"),
                    Some("sticker") => t(lang, "sticker", "sticker"),
                    Some("voice") => t(lang, "giọng nói", "voice message"),
                    Some("link") => t(lang, "liên kết", "link"),
                    _ => t(lang, "media", "media"),
                };
                panel = panel.child(act_row(
                    "mctx-open",
                    IconKind::ExternalLink,
                    format!("{} {media_lbl}", t(lang, "Mở", "Open")).into(),
                    false,
                    "open",
                ));
            }
            "copylink" => {
                panel = panel.child(act_row(
                    "mctx-copylink",
                    IconKind::Link,
                    t(lang, "Copy liên kết", "Copy link").into(),
                    false,
                    "copylink",
                ));
            }
            "ocr" => {
                panel = panel.child(act_row(
                    "mctx-ocr",
                    IconKind::Sparkles,
                    t(lang, "Đọc chữ từ ảnh (OCR)", "Extract text (OCR)").into(),
                    false,
                    "ocr",
                ));
            }
            "save" => {
                let save_lbl = if display_album_len > 1 {
                    if lang.is_en() {
                        format!("Save all ({display_album_len})")
                    } else {
                        format!("Lưu tất cả ({display_album_len})")
                    }
                } else {
                    t(lang, "Lưu về máy", "Save to device").to_string()
                };
                panel = panel.child(act_row(
                    "mctx-save",
                    IconKind::Download,
                    save_lbl.into(),
                    false,
                    "save",
                ));
            }
            "save_all" => {
                let save_lbl = if lang.is_en() {
                    format!("Save all ({album_len})")
                } else {
                    format!("Lưu tất cả ({album_len})")
                };
                panel = panel.child(act_row(
                    "mctx-save-all",
                    IconKind::Download,
                    save_lbl.into(),
                    false,
                    "save_all",
                ));
            }
            "pin" => {
                panel = panel.child(act_row(
                    "mctx-pin",
                    IconKind::Pin,
                    t(lang, "Ghim tin nhắn", "Pin message").into(),
                    false,
                    "pin",
                ));
            }
            "star" => {
                panel = panel.child(act_row(
                    "mctx-star",
                    if ctx.starred {
                        IconKind::StarFilled
                    } else {
                        IconKind::Star
                    },
                    if ctx.starred {
                        t(lang, "Bỏ đánh dấu", "Unstar message")
                    } else {
                        t(lang, "Đánh dấu tin nhắn", "Star message")
                    }
                    .into(),
                    false,
                    "star",
                ));
            }
            "remind" => {
                panel = panel.child(act_row(
                    "mctx-remind",
                    IconKind::Clock,
                    t(lang, "Nhắc hẹn (+10′)", "Remind (+10m)").into(),
                    false,
                    "remind",
                ));
            }
            "todo" => {
                panel = panel.child(act_row(
                    "mctx-todo",
                    IconKind::Check,
                    t(lang, "Giao việc từ tin nhắn", "Create To-Do from message").into(),
                    false,
                    "todo",
                ));
            }
            "viewreact" => {
                panel = panel.child(act_row(
                    "mctx-viewreact",
                    IconKind::Heart,
                    t(lang, "Xem cảm xúc", "View reactions").into(),
                    false,
                    "viewreact",
                ));
            }
            "detail" => {
                panel = panel.child(act_row(
                    "mctx-detail",
                    IconKind::Info,
                    t(lang, "Xem chi tiết", "View details").into(),
                    false,
                    "detail",
                ));
            }
            "more" => {
                let ov_mo = reg.overlay.clone();
                let ov_mc = reg.overlay.clone();
                panel = panel.child(ctx_row(
                    CtxRowProps {
                        id: "mctx-more".into(),
                        kind: IconKind::MoreHoriz,
                        label: t(lang, "Tuỳ chọn khác", "More Options").into(),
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
                let del_lbl = if display_album_len > 1 {
                    if lang.is_en() {
                        format!("Delete all ({display_album_len}) for me")
                    } else {
                        format!("Xóa tất cả ({display_album_len}) ở phía tôi")
                    }
                } else {
                    t(lang, "Xóa chỉ ở phía tôi", "Delete for me only").to_string()
                };
                panel = panel.child(ctx_sep(pal)).child(act_row(
                    "mctx-delete",
                    IconKind::Trash,
                    del_lbl.into(),
                    true,
                    "delete",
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
                            run_msg_action(
                                target_c.clone(),
                                "savedoc",
                                mx as f64,
                                my as f64,
                                single_tile,
                                cx,
                            )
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
                            run_msg_action(
                                target_c.clone(),
                                "remind",
                                mx as f64,
                                my as f64,
                                single_tile,
                                cx,
                            )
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
                            run_msg_action(
                                target_c.clone(),
                                "detail",
                                mx as f64,
                                my as f64,
                                single_tile,
                                cx,
                            )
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
                            run_msg_action(
                                target_c.clone(),
                                "hidemsg",
                                mx as f64,
                                my as f64,
                                single_tile,
                                cx,
                            )
                        },
                    ));
                }
                "trashmsg" => {
                    let target_c = target.clone();
                    let trash_lbl = if display_album_len > 1 {
                        if lang.is_en() {
                            format!("Move all ({display_album_len}) to Trash")
                        } else {
                            format!("Chuyển tất cả ({display_album_len}) vào Thùng rác")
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
                            run_msg_action(
                                target_c.clone(),
                                "trashmsg",
                                mx as f64,
                                my as f64,
                                single_tile,
                                cx,
                            )
                        },
                    ));
                }
                "recall" => {
                    let target_c = target.clone();
                    let rec_lbl = if display_album_len > 1 {
                        if lang.is_en() {
                            format!("Recall all ({display_album_len})")
                        } else {
                            format!("Thu hồi tất cả ({display_album_len})")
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
                            run_msg_action(
                                target_c.clone(),
                                "recall",
                                mx as f64,
                                my as f64,
                                single_tile,
                                cx,
                            )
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
