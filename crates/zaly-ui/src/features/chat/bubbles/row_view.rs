//! Chat message row renderer: day dividers, message bubbles, avatars, hover actions, and ticks.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Background, ElementId, FontWeight, MouseButton, SharedString, Window, div, px,
};
use zalo_domain::i18n::t;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{fmt_day_sep, fmt_time, is_placeholder_text, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_content_area, mask_content_area_full, masked_media_placeholder,
};
use crate::design::theme::{Palette, msg_font_px};
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::super::reaction::{render_heart_bursts, render_reaction_pills};
use super::super::rows::Row;
use super::body::{BubbleBodyProps, render_bubble_body};
use super::meta::{
    SenderCardResolveProps, chat_pane_width, decor_accent_color, decor_bubble_background,
    decor_class_of, is_groupable_photo_msg, photo_caption_of_msg, poll_of, quote_of, reminder_of,
    resolve_sender_person_for_card, responsive_bubble_max_w, sender_avatar_for_msg, set_msg_hover,
    sticker_url_hint,
};
use super::poll::render_poll_bubble;
use super::quote::render_quote_block;
use super::rich_card::render_rich_card;
use super::row_parts::{
    SenderHeaderProps, render_hover_toolbar, render_sender_header, render_tick,
};
use super::special_system::{render_reminder_row, render_system_note};
use super::text_select::{set_active_render_msg_idx, snapshot_selected_text_for_msg};

pub fn render_message_row(
    row: &Row,
    is_group: bool,
    pal: Palette,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let reg = AppRegistry::cloned(cx);
    let lang = reg.lang(cx);
    let offset = local_offset_for(Some(cx));
    match row {
        Row::Day { ts } => {
            let label = fmt_day_sep(*ts, lang, offset);
            div()
                .w_full()
                .px(px(24.0))
                .py(px(12.0))
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(div().flex_1().h(px(1.0)).bg(pal.line_soft))
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.faint)
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(div().flex_1().h(px(1.0)).bg(pal.line_soft))
                .into_any_element()
        }
        Row::Time { ts } => {
            let label = fmt_time(*ts, offset);
            div()
                .w_full()
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .text_color(pal.faint)
                        .child(label),
                )
                .into_any_element()
        }
        Row::E2eeGroup {
            indices,
            first_ts,
            last_ts,
        } => {
            let count = indices.len();
            let t_start = fmt_time(*first_ts, offset);
            let t_end = fmt_time(*last_ts, offset);
            let time_range = if t_start == t_end || t_end.is_empty() {
                t_start
            } else {
                format!("{t_start} – {t_end}")
            };
            let title = if lang.is_en() {
                format!("{count} end-to-end encrypted messages")
            } else {
                format!("{count} tin nhắn được mã hoá đầu cuối")
            };
            div()
                .w_full()
                .px(px(20.0))
                .py(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .max_w(px(440.0))
                        .px(px(12.0))
                        .py(px(7.0))
                        .rounded_full()
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.line_soft)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(icon(IconKind::Lock, 13.0, pal.muted))
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::CAPTION))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text2)
                                .truncate()
                                .child(title),
                        )
                        .when(!time_range.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.faint)
                                    .whitespace_nowrap()
                                    .child(time_range),
                            )
                        }),
                )
                .into_any_element()
        }
        Row::Msg {
            idx,
            run,
            mine,
            system: is_sys,
            show_avatar,
            show_sender,
            first_of_group,
            last_of_group,
        } => {
            let (
                msg_opt,
                select_mode,
                is_selected,
                flash_ts,
                reveal_hidden_msgs,
                font_px,
                thread_av,
                thread_name,
                member_index,
                group_creator_id,
                sign_admin_msg,
                is_row_hovered,
            ) = {
                let c = reg.chat.read(cx);
                let conv = reg.conversation.read(cx);
                let info = reg.info.read(cx);
                let ov = reg.overlay.read(cx);
                let sett = reg.settings.read(cx);
                let th = conv.active_thread();
                (
                    c.messages.get(*idx).cloned(),
                    c.select_mode,
                    c.is_idx_selected(*idx),
                    c.flash_ts,
                    c.reveal_hidden_msgs,
                    msg_font_px(&sett.shell_settings.font_size),
                    th.map(|t| t.avatar.clone()).unwrap_or_default(),
                    th.map(|t| t.name.clone()).unwrap_or_default(),
                    Arc::clone(&info.group_member_index),
                    info.group_info.creator_id.clone(),
                    info.group_info.settings.sign_admin_msg,
                    ov.lightbox.is_none() && ov.hovered_msg_idx == Some(*idx),
                )
            };
            let Some(msg) = msg_opt else {
                return div().into_any_element();
            };

            let flags = AntiPeekFlags::from_app(cx);
            let chat_w = chat_pane_width(window, cx);
            let is_narrow_chat = chat_w < 560.0;
            let bubble_max_w = responsive_bubble_max_w(chat_w, *mine);
            let inner_text_max_w = (bubble_max_w - 28.0).max(140.0);

            let is_recalled = msg.recalled || msg.kind == "recall" || msg.kind == "chat.undo";
            let is_masked_hidden = msg.hidden && !reveal_hidden_msgs && !is_recalled;

            if *is_sys && !is_masked_hidden {
                return mask_content_area_full(
                    render_system_note(&msg, chat_w, flags.hide_names, pal, lang),
                    flags.hide_chat,
                    "prv-chat-pane",
                    0.06,
                    None,
                );
            }

            if !is_masked_hidden
                && let Some(rich) = msg.rich.as_ref().filter(|r| r.greeting.is_some())
            {
                return div()
                    .w_full()
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mask_content_area(
                        render_rich_card(&msg, rich, pal, window, cx),
                        flags.hide_chat,
                        "prv-chat-pane",
                        0.06,
                        None,
                    ))
                    .into_any_element();
            }

            if !is_masked_hidden && let Some(rem) = reminder_of(&msg, lang, Some(cx)) {
                return mask_content_area_full(
                    render_reminder_row(*idx, &msg, rem, pal, lang),
                    flags.hide_chat,
                    "prv-chat-pane",
                    0.06,
                    None,
                );
            }

            let is_sticker_row = !is_recalled
                && (msg.sticker.is_some()
                    || msg.attachment.as_ref().and_then(sticker_url_hint).is_some());

            if !is_masked_hidden
                && !is_recalled
                && !is_sticker_row
                && let Some(poll) = poll_of(&msg)
            {
                return div()
                    .w_full()
                    .py(px(8.0))
                    .px(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(400.0f32.min((chat_w - 32.0).max(240.0))))
                            .max_w_full()
                            .child(mask_content_area_full(
                                render_poll_bubble(poll, &msg, bubble_max_w, pal, lang, cx),
                                flags.hide_chat,
                                "prv-chat-pane",
                                0.06,
                                None,
                            )),
                    )
                    .into_any_element();
            }

            let ecard_from_system =
                !msg.mine && (msg.sender_uid.trim().is_empty() || msg.sender_uid.trim() == "0");
            if !is_masked_hidden
                && !is_recalled
                && ecard_from_system
                && msg.kind == "chat.ecard"
                && msg.rich.as_ref().is_none_or(|r| !r.renderable())
            {
                return mask_content_area_full(
                    render_system_note(&msg, chat_w, flags.hide_names, pal, lang),
                    flags.hide_chat,
                    "prv-chat-pane",
                    0.06,
                    None,
                );
            }

            let is_poll = false;
            let is_rich_card = !is_recalled
                && !is_sticker_row
                && !is_poll
                && msg.rich.as_ref().is_some_and(|r| r.renderable());
            let is_photo_album = !is_recalled
                && !is_sticker_row
                && !is_poll
                && !is_rich_card
                && run.len() > 1
                && msg.sticker.is_none()
                && is_groupable_photo_msg(&msg);
            let is_single_media = !is_recalled
                && !is_sticker_row
                && !is_poll
                && !is_rich_card
                && !is_photo_album
                && msg
                    .attachment
                    .as_ref()
                    .is_some_and(|a| matches!(a.kind.as_str(), "image" | "gif" | "video"));
            let is_flashing = flash_ts > 0 && msg.ts == flash_ts;

            let quote = if is_recalled || is_sticker_row {
                None
            } else {
                quote_of(&msg, lang)
            };
            let single_media_caption = if is_single_media {
                photo_caption_of_msg(&msg)
            } else {
                String::new()
            };
            let has_caption = !single_media_caption.trim().is_empty()
                && !is_placeholder_text(&single_media_caption);
            let is_media_only = is_single_media && !has_caption && quote.is_none();
            let is_has_media = (is_single_media && !is_media_only) || is_photo_album;

            let decor_cls = if !is_recalled && !is_sticker_row && !is_poll && !is_media_only {
                decor_class_of(&msg.raw)
            } else {
                None
            };
            let has_renderable_rich = msg.rich.as_ref().is_some_and(|r| r.renderable());
            let has_vibrant_mine = *mine
                && !is_recalled
                && !is_sticker_row
                && !is_poll
                && !is_media_only
                && !is_has_media
                && !has_renderable_rich
                && decor_cls.is_none();
            let content_pal = if has_vibrant_mine {
                pal.for_mine_bubble()
            } else {
                pal
            };

            let body_el = if is_masked_hidden {
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "msg-hid-{idx}"
                    ))))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .py(px(2.0))
                    .text_size(pal.fs((font_px - 1.0).round().max(TypeScale::CALLOUT)))
                    .italic()
                    .text_color(content_pal.muted)
                    .cursor_pointer()
                    .hover(move |s| s.text_color(content_pal.accent_fg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                            c.reveal_hidden_msgs = true;
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::EyeOff, 14.0, content_pal.muted))
                    .child(t(
                        lang,
                        "Tin nhắn đã ẩn · Bấm để xem",
                        "Hidden message · Click to view",
                    ))
                    .into_any_element()
            } else {
                set_active_render_msg_idx(Some(*idx), cx);
                let body = render_bubble_body(
                    BubbleBodyProps {
                        idx: *idx,
                        run,
                        msg: &msg,
                        is_group,
                        font_px,
                        bubble_max_w,
                        inner_text_max_w,
                        thread_av: &thread_av,
                        thread_name: &thread_name,
                        member_index: &member_index,
                        pal: content_pal,
                        lang,
                    },
                    window,
                    cx,
                );
                set_active_render_msg_idx(None, cx);
                body
            };

            let time_str = fmt_time(msg.ts, offset);
            let mut footer = div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(4.0))
                .when(!is_media_only && !is_has_media, |el| el.pt(px(3.0)))
                .when(is_has_media, |el| el.px(px(12.0)).pt(px(2.0)).pb(px(8.0)));
            if msg.hidden && reveal_hidden_msgs {
                footer = footer.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded_full()
                        .bg(content_pal.accent_soft)
                        .text_size(pal.fs(TypeScale::MICRO))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(content_pal.accent_fg)
                        .child(icon(IconKind::EyeOff, 10.0, content_pal.accent_fg))
                        .child(t(lang, "Đã ẩn", "Hidden")),
                );
            }
            if msg.starred {
                footer = footer.child(icon(IconKind::StarFilled, 11.0, pal.star));
            }
            if !time_str.is_empty() {
                footer = footer.child(
                    div()
                        .text_size(pal.fs(TypeScale::MICRO))
                        .text_color(if is_media_only {
                            pal.stage_text
                        } else if has_vibrant_mine {
                            pal.mine_muted
                        } else {
                            pal.faint
                        })
                        .child(time_str),
                );
            }
            if *mine {
                let thread_send_allowed = {
                    let reg = AppRegistry::get(cx);
                    actions::chat_send::can_send_in_thread(
                        reg.conversation.read(cx),
                        reg.info.read(cx),
                        reg.session.read(cx).effective_uid(),
                    )
                };
                footer = footer.child(render_tick(
                    *idx,
                    &msg,
                    thread_send_allowed,
                    lang,
                    content_pal,
                ));
            }

            let bubble_bg: Background = if is_sticker_row || is_poll || is_media_only {
                gpui::transparent_black().into()
            } else if is_recalled {
                pal.surface.into()
            } else if let Some(dc) = decor_cls {
                decor_bubble_background(dc, pal.is_dark)
            } else if *mine {
                pal.mine.into()
            } else {
                pal.surface2.into()
            };
            let bubble_border = if is_flashing {
                pal.accent2
            } else if msg.failed {
                pal.danger
            } else if is_recalled {
                pal.amber_alpha(if pal.is_dark { 0.42 } else { 0.48 })
            } else if let Some(dc) = decor_cls {
                decor_accent_color(dc)
            } else if is_sticker_row || is_poll || has_vibrant_mine {
                gpui::transparent_black()
            } else if is_media_only {
                pal.border
            } else {
                pal.line_soft
            };

            let r_big = px(Radius::BUBBLE);
            let r_tight = px(Radius::BUBBLE_GROUPED);
            let mut bubble_box = div()
                .id(ElementId::Name(SharedString::from(format!(
                    "msg-bub-{idx}"
                ))))
                .relative()
                .max_w(px(bubble_max_w))
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .bg(bubble_bg)
                .when(msg.pending, |el| el.opacity(0.76));

            if is_media_only || is_has_media {
                bubble_box = bubble_box
                    .rounded(px(Radius::PANEL))
                    .overflow_hidden()
                    .border_1()
                    .border_color(bubble_border);
                if is_flashing {
                    bubble_box = bubble_box.border_2().shadow_md();
                }
            } else if !is_sticker_row && !is_poll {
                bubble_box = bubble_box
                    .px(px(12.5))
                    .pt(px(7.0))
                    .pb(px(5.0))
                    .border_1()
                    .border_color(bubble_border)
                    .rounded_tl(if !*mine && !*first_of_group && !is_flashing {
                        r_tight
                    } else {
                        r_big
                    })
                    .rounded_bl(if !*mine && !*last_of_group && !is_flashing {
                        r_tight
                    } else {
                        r_big
                    })
                    .rounded_tr(if *mine && !*first_of_group && !is_flashing {
                        r_tight
                    } else {
                        r_big
                    })
                    .rounded_br(if *mine && !*last_of_group && !is_flashing {
                        r_tight
                    } else {
                        r_big
                    });
                if is_flashing {
                    bubble_box = bubble_box.border_color(pal.accent2).shadow(Elevation::glow(
                        pal.accent_ring(),
                        12.0,
                        1.5,
                    ));
                }
            } else if is_flashing {
                bubble_box = bubble_box
                    .rounded(px(Radius::PANEL))
                    .shadow(Elevation::glow(pal.accent_ring(), 12.0, 1.5));
            }

            let msg_idx = *idx;
            bubble_box = bubble_box
                .capture_any_mouse_down(move |ev, _window, cx| {
                    if ev.button == MouseButton::Right {
                        snapshot_selected_text_for_msg(msg_idx, cx);
                    }
                })
                .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                    cx.stop_propagation();
                    let x = f32::from(ev.position.x) as f64;
                    let y = f32::from(ev.position.y) as f64;
                    crate::features::overlays::menus::open_message_menu(msg_idx, x, y, cx);
                });

            if !is_masked_hidden && let Some(q) = quote {
                bubble_box = bubble_box.child(render_quote_block(
                    q,
                    &msg,
                    inner_text_max_w,
                    content_pal,
                    lang,
                    cx,
                ));
            }
            bubble_box = bubble_box.child(body_el);
            let show_footer = *last_of_group
                || msg.starred
                || msg.failed
                || msg.pending
                || is_media_only
                || is_sticker_row;
            if is_media_only {
                bubble_box = bubble_box.child(
                    div()
                        .absolute()
                        .right(px(8.0))
                        .bottom(px(8.0))
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded_full()
                        .bg(pal.stage_glass)
                        .border_1()
                        .border_color(pal.stage_border)
                        .child(footer),
                );
            } else if !is_poll && show_footer {
                bubble_box = bubble_box.child(footer);
            }
            if let Some(bursts) = render_heart_bursts(&msg, pal, cx) {
                bubble_box = bubble_box.child(bursts);
            }

            let can_show_toolbar = !select_mode && !is_recalled;
            let album_count = if is_photo_album { run.len() } else { 0 };
            let album_run = if is_photo_album && run.len() > 1 {
                run.clone()
            } else {
                Vec::new()
            };
            let hover_toolbar_w = if album_count > 1 {
                if is_narrow_chat { 122.0 } else { 138.0 }
            } else if is_narrow_chat {
                99.0
            } else {
                112.0
            };
            let hover_toolbar = if can_show_toolbar && is_row_hovered {
                Some(render_hover_toolbar(
                    msg_idx,
                    album_run,
                    is_narrow_chat,
                    lang,
                    pal,
                ))
            } else {
                None
            };

            let rx_pills = if !is_recalled {
                render_reaction_pills(msg_idx, &msg, is_row_hovered, pal, cx)
            } else {
                None
            };

            let mut bubble_col = div().flex().flex_col().min_w(px(0.0)).max_w_full();
            if *mine {
                bubble_col = bubble_col.items_end();
            } else {
                bubble_col = bubble_col.items_start();
            }

            if *show_sender && !*mine {
                bubble_col = bubble_col.child(render_sender_header(
                    &reg,
                    SenderHeaderProps {
                        idx: *idx,
                        msg: &msg,
                        is_group,
                        thread_av: &thread_av,
                        thread_name: &thread_name,
                        member_index: &member_index,
                        group_creator_id: &group_creator_id,
                        sign_admin_msg,
                        hide_names: flags.hide_names,
                        lang,
                        pal,
                    },
                    cx,
                ));
            }

            let masked_bubble = if is_media_only || is_has_media || is_sticker_row {
                mask_content_area(
                    bubble_box.into_any_element(),
                    flags.hide_chat,
                    "prv-chat-pane",
                    0.0,
                    Some(masked_media_placeholder(pal, 14.0, 20.0)),
                )
            } else {
                mask_content_area(
                    bubble_box.into_any_element(),
                    flags.hide_chat,
                    "prv-chat-pane",
                    0.06,
                    None,
                )
            };

            let mut bubble_anchor = div()
                .relative()
                .max_w(px(bubble_max_w))
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .child(masked_bubble);
            let mut has_visible_reactions = false;
            if let Some((pills, has_pills)) = rx_pills {
                has_visible_reactions = has_pills;
                bubble_anchor = bubble_anchor.child(
                    div()
                        .w_full()
                        .mt(px(4.0))
                        .px(px(2.0))
                        .flex()
                        .items_center()
                        .when(*mine, |d| d.justify_end())
                        .when(!*mine, |d| d.justify_start())
                        .child(pills),
                );
            }

            let tb_slot: Option<AnyElement> = if can_show_toolbar {
                if let Some(tb) = hover_toolbar {
                    Some(tb)
                } else {
                    Some(
                        div()
                            .w(px(hover_toolbar_w))
                            .flex_shrink_0()
                            .into_any_element(),
                    )
                }
            } else {
                None
            };
            let mut main_pair = div()
                .flex()
                .items_center()
                .gap(px(if is_narrow_chat { 4.0 } else { 6.0 }))
                .max_w_full()
                .min_w(px(0.0));
            if *mine {
                if let Some(slot) = tb_slot {
                    main_pair = main_pair.child(slot);
                }
                main_pair = main_pair.child(bubble_anchor);
            } else {
                main_pair = main_pair.child(bubble_anchor);
                if let Some(slot) = tb_slot {
                    main_pair = main_pair.child(slot);
                }
            }
            bubble_col = bubble_col.child(main_pair);

            let avatar_slot: Option<AnyElement> = if !*mine {
                if *show_avatar {
                    let (src, name, _) = sender_avatar_for_msg(
                        &reg,
                        &msg,
                        is_group,
                        &thread_av,
                        &thread_name,
                        &member_index,
                        cx,
                    );
                    let person = resolve_sender_person_for_card(
                        &reg,
                        SenderCardResolveProps {
                            msg: &msg,
                            is_group,
                            resolved_name: &name,
                            resolved_avatar: &src,
                            thread_avatar: &thread_av,
                            group_creator_id: &group_creator_id,
                            member_index: &member_index,
                        },
                        cx,
                    );
                    let av_el =
                        render_avatar_in_group(&src, &name, 30.0, false, "prv-chat-pane", pal, cx);
                    if let Some(p) = person {
                        Some(
                            div()
                                .id(ElementId::Name(SharedString::from(format!("msg-av-{idx}"))))
                                .pt(px(2.0))
                                .cursor_pointer()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    actions::social::open_person_card(p.clone(), cx);
                                })
                                .child(av_el)
                                .into_any_element(),
                        )
                    } else {
                        Some(div().pt(px(2.0)).child(av_el).into_any_element())
                    }
                } else {
                    Some(div().w(px(30.0)).flex_shrink_0().into_any_element())
                }
            } else {
                None
            };

            let mt = if *first_of_group { px(9.0) } else { px(1.5) };
            let mb = if has_visible_reactions {
                px(4.5)
            } else if is_photo_album {
                px(2.5)
            } else {
                px(1.5)
            };

            let mut outer = div()
                .id(ElementId::Name(SharedString::from(format!(
                    "row-wrap-{idx}"
                ))))
                .w_full()
                .overflow_hidden()
                .px(px(if is_narrow_chat { 10.0 } else { 16.0 }))
                .pt(mt)
                .pb(mb)
                .flex()
                .items_start()
                .gap(px(8.0))
                .on_hover(move |hovered, _, cx| {
                    set_msg_hover(msg_idx, *hovered, cx);
                })
                .on_mouse_move(move |ev, _, cx| {
                    if AppRegistry::get(cx).overlay.read(cx).hovered_msg_idx != Some(msg_idx) {
                        set_msg_hover(msg_idx, true, cx);
                    }
                    if ev.pressed_button == Some(MouseButton::Left) {
                        actions::message::extend_drag_select(msg_idx, cx);
                    }
                })
                .on_mouse_up(MouseButton::Left, move |_, _, cx| {
                    actions::message::end_drag_select(cx);
                });

            if select_mode {
                let chk_bg = if is_selected {
                    pal.accent
                } else {
                    gpui::transparent_black()
                };
                let chk_border = if is_selected {
                    pal.accent
                } else {
                    pal.border_strong
                };
                outer = outer
                    .bg(if is_selected {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .rounded(px(Radius::MD))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                        cx.stop_propagation();
                        let shift = ev.modifiers.shift;
                        let ctrl_or_cmd = ev.modifiers.control || ev.modifiers.platform;
                        if shift {
                            actions::message::handle_select_click(msg_idx, true, ctrl_or_cmd, cx);
                        } else {
                            actions::message::begin_drag_select(msg_idx, cx);
                        }
                    })
                    .child(
                        div()
                            .mt(px(8.0))
                            .size(px(18.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .bg(chk_bg)
                            .border_1()
                            .border_color(chk_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .when(is_selected, |el| {
                                el.child(icon(IconKind::Check, 12.0, pal.accent_ink))
                            }),
                    );
            } else {
                outer = outer.on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                    let ctrl_or_cmd = ev.modifiers.control || ev.modifiers.platform;
                    if ctrl_or_cmd {
                        cx.stop_propagation();
                        actions::message::handle_select_click(
                            msg_idx,
                            ev.modifiers.shift,
                            true,
                            cx,
                        );
                    }
                });
            }

            let mut content_row = div()
                .relative()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_start()
                .gap(px(8.0));
            if *mine {
                content_row = content_row.justify_end().child(bubble_col);
            } else {
                if let Some(av) = avatar_slot {
                    content_row = content_row.child(av);
                }
                content_row = content_row.child(bubble_col);
            }

            outer.child(content_row).into_any_element()
        }
    }
}
