//! Hidden thread cards & recalled/trashed message cards for the Trash / Recalled pane.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, ElementId, Entity, FontWeight, MouseButton, SharedString, div, px,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{
    ActiveModal, AppRegistry, LightboxItem, LightboxState, MainTab, MsgPreviewModalState, actions,
    runtime,
};

use crate::design::format::fmt_rel_time;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::{
    GroupAvatarProps, render_avatar_in_group, render_group_avatar,
};
use crate::design::primitives::badge::pill_badge;
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_avatar_el, mask_flex_text_dots, mask_text_dots,
};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

pub(super) struct TrashCardProps<'a> {
    pub idx: usize,
    pub cur_sub: usize,
    pub item: &'a domain::HiddenMsgItem,
    pub all_threads: &'a [domain::Thread],
    pub saved_files: &'a HashMap<String, String>,
    pub pal: Palette,
    pub lang: Lang,
    pub offset: time::UtcOffset,
    pub confirm_purge_key: Option<&'a str>,
    pub sidebar_entity: Entity<super::view::SidebarView>,
}

pub(super) fn render_hidden_threads_section(
    mut list: gpui::Stateful<gpui::Div>,
    hidden_threads: &[domain::Thread],
    unlocked_hidden: &HashSet<String>,
    trashed_count: usize,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    list = list.child(
        div()
            .px(px(4.0))
            .pt(px(2.0))
            .pb(px(2.0))
            .text_size(pal.fs(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.muted)
            .child(format!(
                "{} ({})",
                t(lang, "Hội thoại đã ẩn", "Hidden conversations"),
                hidden_threads.len()
            )),
    );
    let flags = AntiPeekFlags::from_app(cx);
    for (hidx, th) in hidden_threads.iter().enumerate() {
        let is_locked = th.pin_protected && !unlocked_hidden.contains(&th.id);
        let tid_open = th.id.clone();
        let grp = format!("prv-hid-th-{hidx}-{}", th.id);
        let av = if th.group {
            mask_avatar_el(
                render_group_avatar(
                    GroupAvatarProps {
                        src: &th.avatar,
                        name: &th.name,
                        member_avatars: &th.member_avatars,
                        member_count: th.member,
                        size_px: 34.0,
                        ring_color: pal.surface,
                        pal,
                    },
                    cx,
                ),
                true,
                34.0,
                flags.hide_avatars,
                Some(&grp),
                pal,
            )
        } else {
            render_avatar_in_group(&th.avatar, &th.name, 34.0, false, &grp, pal, cx)
        };
        let sub_line = if is_locked {
            t(
                lang,
                "Bảo vệ bằng mã PIN · Bấm để nhập PIN tìm mở",
                "PIN protected · Click to enter PIN in search",
            )
            .to_string()
        } else if th.last.trim().is_empty() {
            t(
                lang,
                "Bấm để mở hội thoại gốc",
                "Click to open original chat",
            )
            .to_string()
        } else {
            th.last.chars().take(72).collect()
        };

        list = list.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "hidden-thread-card-{hidx}-{}",
                    th.id
                ))))
                .group(SharedString::from(grp.clone()))
                .w_full()
                .p(px(9.0))
                .rounded(px(Radius::MD))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(9.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface2))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let reg = AppRegistry::cloned(cx);
                    if is_locked {
                        reg.overlay.update(cx, |o, cx| {
                            o.rail_tab = MainTab::Messages;
                            cx.notify();
                        });
                        reg.conversation.update(cx, |c, cx| {
                            c.search_open = true;
                            cx.notify();
                        });
                        reg.show_toast(
                            t(
                                lang,
                                "Nhập mã PIN 4 số vào ô Tìm kiếm để mở hội thoại ẩn",
                                "Enter your 4-digit PIN in Search to open this hidden chat",
                            ),
                            false,
                            cx,
                        );
                    } else {
                        reg.overlay.update(cx, |o, cx| {
                            o.rail_tab = MainTab::Messages;
                            o.compact_sidebar_open = false;
                            cx.notify();
                        });
                        actions::chat::select_thread(tid_open.clone(), cx);
                    }
                })
                .child(av)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(mask_flex_text_dots(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(pal.fs(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(th.name.clone())
                                        .into_any_element(),
                                    "••••••",
                                    flags.hide_names,
                                    &grp,
                                    13.0,
                                    pal.text,
                                ))
                                .child(pill_badge(
                                    if is_locked {
                                        t(lang, "Khoá PIN", "PIN")
                                    } else {
                                        t(lang, "Hội thoại ẩn", "Hidden")
                                    },
                                    pal.surface3,
                                    pal.muted,
                                )),
                        )
                        .child(mask_text_dots(
                            div()
                                .w_full()
                                .min_w_0()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .truncate()
                                .child(sub_line)
                                .into_any_element(),
                            "••••••",
                            !is_locked && (flags.hide_preview || flags.hide_chat),
                            &grp,
                            11.5,
                            pal.muted,
                        )),
                ),
        );
    }
    if trashed_count > 0 {
        list = list.child(
            div()
                .px(px(4.0))
                .pt(px(6.0))
                .pb(px(2.0))
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.muted)
                .child(format!(
                    "{} ({})",
                    t(lang, "Tin nhắn trong thùng rác", "Trashed messages"),
                    trashed_count
                )),
        );
    }
    list
}

pub(super) fn render_trash_item_card(props: TrashCardProps<'_>, cx: &App) -> AnyElement {
    let idx = props.idx;
    let cur_sub = props.cur_sub;
    let item = props.item;
    let pal = props.pal;
    let lang = props.lang;
    let confirm_purge_key = props.confirm_purge_key;
    let sidebar_entity = props.sidebar_entity;
    let flags = AntiPeekFlags::from_app(cx);
    let grp = format!("prv-trash-item-{cur_sub}-{idx}");

    let tname = props
        .all_threads
        .iter()
        .find(|x| x.id == item.thread_id)
        .map(|x| x.name.trim())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(|| {
            let tn = item.thread_name.trim();
            (!tn.is_empty()).then(|| tn.to_string())
        })
        .unwrap_or_else(|| item.thread_id.clone());

    let snippet: String = if !item.file_title.is_empty() {
        format!("[Tệp] {}", item.file_title)
    } else if !item.text.trim().is_empty() {
        item.text.chars().take(110).collect()
    } else if !item.media_url.is_empty() {
        if item.media_is_video {
            t(lang, "[Video đã thu hồi]", "[Recalled video]").to_string()
        } else {
            t(lang, "[Ảnh đã thu hồi]", "[Recalled photo]").to_string()
        }
    } else {
        match item.orig_type.as_str() {
            "chat.photo" => t(lang, "[Ảnh đã thu hồi]", "[Recalled photo]").to_string(),
            "chat.video.msg" => t(lang, "[Video đã thu hồi]", "[Recalled video]").to_string(),
            "chat.voice" => t(lang, "[Tin thoại đã thu hồi]", "[Recalled voice]").to_string(),
            "chat.sticker" => t(lang, "[Sticker đã thu hồi]", "[Recalled sticker]").to_string(),
            "share.file" | "chat.file" => {
                t(lang, "[Tệp đã thu hồi]", "[Recalled file]").to_string()
            }
            _ => t(lang, "[Nội dung]", "[Content]").to_string(),
        }
    };
    let who_fb = if item.sender.is_empty() {
        tname.clone()
    } else {
        item.sender.clone()
    };
    let body_fb = if item.text.trim().is_empty() {
        snippet.clone()
    } else {
        item.text.clone()
    };

    let item_jump = item.clone();
    let item_restore = item.clone();

    let mut col_main = div()
        .id(ElementId::Name(SharedString::from(format!(
            "trash-item-main-{cur_sub}-{idx}-{}",
            item.ts
        ))))
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let reg = AppRegistry::cloned(cx);
            let locked = {
                let conv = reg.conversation.read(cx);
                conv.threads.iter().any(|th| {
                    th.id == item_jump.thread_id
                        && th.hidden
                        && !conv.unlocked_hidden.contains(&th.id)
                })
            };
            if locked {
                return;
            }
            let mid = item_jump.msg_id.clone();
            let cid = item_jump.cli_id.clone();
            let ts = item_jump.ts;
            let fb = MsgPreviewModalState {
                title: if cur_sub == 0 {
                    t(
                        lang,
                        "Tin nhắn đã thu hồi (capture)",
                        "Recalled message (captured)",
                    )
                    .to_string()
                } else if item_jump.trashed {
                    t(lang, "Tin trong Thùng rác", "Trashed message").to_string()
                } else {
                    t(lang, "Tin nhắn đã ẩn", "Hidden message").to_string()
                },
                sender: who_fb.clone(),
                body: body_fb.clone(),
                url: item_jump.media_url.clone(),
                ts,
                hint: if cur_sub == 0 {
                    t(
                        lang,
                        "Nội dung gốc được lưu cục bộ trước khi tin nhắn bị thu hồi",
                        "Original content captured locally before the message was recalled",
                    )
                    .to_string()
                } else {
                    t(
                        lang,
                        "Bấm Khôi phục để đưa tin nhắn hiển thị trở lại và cuộn tới đúng vị trí trong hội thoại",
                        "Click Restore to bring this message back and jump to it in chat",
                    )
                    .to_string()
                },
                restore_item: if cur_sub == 1 {
                    Some(item_jump.clone())
                } else {
                    None
                },
            };
            if cur_sub == 1 && item_jump.trashed {
                reg.overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::MsgPreview(Box::new(fb)));
                    cx.notify();
                });
            } else {
                reg.overlay.update(cx, |o, cx| {
                    o.rail_tab = MainTab::Messages;
                    o.compact_sidebar_open = false;
                    cx.notify();
                });
                if item_jump.hidden {
                    reg.chat.update(cx, |c, cx| {
                        c.reveal_hidden_msgs = true;
                        cx.notify();
                    });
                }
                actions::chat::select_thread_with_highlight(item_jump.thread_id.clone(), ts, cx);
                cx.spawn(async move |cx: &mut AsyncApp| {
                    cx.background_executor()
                        .timer(Duration::from_millis(160))
                        .await;
                    cx.update(|cx| {
                        actions::chat_search::jump_to_msg(ts, mid, cid, cx);
                    });
                })
                .detach();
            }
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(mask_flex_text_dots(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(tname)
                        .into_any_element(),
                    "••••••",
                    flags.hide_names,
                    &grp,
                    13.0,
                    pal.text,
                ))
                .child(if cur_sub == 0 {
                    pill_badge(
                        t(lang, "Thu hồi", "Recalled"),
                        pal.amber_alpha( 0.16),
                        pal.amber,
                    )
                } else if item.trashed {
                    pill_badge(
                        t(lang, "Thùng rác", "Trash"),
                        pal.danger_alpha( 0.16),
                        pal.danger_fg,
                    )
                } else {
                    pill_badge(t(lang, "Đã ẩn", "Hidden"), pal.surface3, pal.muted)
                }),
        )
        .child(mask_text_dots(
            div()
                .w_full()
                .min_w_0()
                .text_size(pal.fs(12.0))
                .text_color(pal.text2)
                .truncate()
                .child(snippet)
                .into_any_element(),
            "••••••",
            flags.hide_preview || flags.hide_chat,
            &grp,
            12.5,
            pal.text2,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(pal.fs(11.0))
                .text_color(pal.faint)
                .when(!item.sender.trim().is_empty() && !item.mine, |el| {
                    el.child(mask_text_dots(
                        div()
                            .child(item.sender.clone())
                            .into_any_element(),
                        "••••••",
                        flags.hide_names,
                        &grp,
                        11.0,
                        pal.faint,
                    ))
                    .child("·")
                })
                .when(item.mine, |el| el.child(t(lang, "Bạn", "You")).child("·"))
                .child(fmt_rel_time(item.ts, lang, props.offset)),
        );

    if !item.media_url.is_empty() {
        let m_url = item.media_url.clone();
        let m_thumb = item.media_thumb.clone();
        let m_vid = item.media_is_video;
        let m_tid = item.thread_id.clone();
        let m_mid = item.msg_id.clone();
        let m_cid = item.cli_id.clone();
        col_main = col_main.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "trash-media-{cur_sub}-{idx}"
                ))))
                .mt(px(2.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(5.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let reg = AppRegistry::cloned(cx);
                    let locked = {
                        let conv = reg.conversation.read(cx);
                        conv.threads.iter().any(|th| {
                            th.id == m_tid && th.hidden && !conv.unlocked_hidden.contains(&th.id)
                        })
                    };
                    if locked {
                        return;
                    }
                    let mut lb_item = LightboxItem::media(m_url.clone(), m_thumb.clone(), m_vid);
                    lb_item.thread_id = m_tid.clone();
                    lb_item.msg_id = m_mid.clone();
                    lb_item.cli_id = m_cid.clone();
                    reg.overlay.update(cx, |o, cx| {
                        o.close_popovers();
                        o.lightbox = Some(LightboxState {
                            items: vec![lb_item],
                            index: 0,
                        });
                        cx.notify();
                    });
                })
                .child(icon(
                    if m_vid {
                        IconKind::Play
                    } else {
                        IconKind::Image
                    },
                    12.0,
                    pal.accent_fg,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.accent_fg)
                        .truncate()
                        .child(if m_vid {
                            t(lang, "Mở video đã thu hồi", "Open recalled video")
                        } else {
                            t(lang, "Mở ảnh đã thu hồi", "Open recalled photo")
                        }),
                ),
        );
    }

    if !item.file_url.is_empty() {
        let f_url = item.file_url.clone();
        let f_title = item.file_title.clone();
        let f_tid = item.thread_id.clone();
        let saved_local = props.saved_files.get(&f_url).cloned().unwrap_or_default();
        let has_local = !saved_local.is_empty();
        col_main = col_main.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "trash-file-{cur_sub}-{idx}"
                ))))
                .mt(px(2.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(5.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let locked = {
                        let conv = AppRegistry::get(cx).conversation.read(cx);
                        conv.threads.iter().any(|th| {
                            th.id == f_tid && th.hidden && !conv.unlocked_hidden.contains(&th.id)
                        })
                    };
                    if locked {
                        return;
                    }
                    if !saved_local.is_empty() && Path::new(&saved_local).exists() {
                        runtime::reveal_in_folder(&saved_local);
                    } else {
                        actions::media::download_file_save_as(f_url.clone(), f_title.clone(), cx);
                    }
                })
                .child(icon(
                    if has_local {
                        IconKind::File
                    } else {
                        IconKind::Download
                    },
                    12.0,
                    pal.accent_fg,
                ))
                .child(mask_flex_text_dots(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.accent_fg)
                        .truncate()
                        .child(item.file_title.clone())
                        .into_any_element(),
                    "••••••",
                    flags.hide_preview || flags.hide_chat,
                    &grp,
                    11.5,
                    pal.accent_fg,
                )),
        );
    }

    let mut card = div()
        .group(SharedString::from(grp))
        .w_full()
        .p(px(10.0))
        .rounded(px(Radius::MD))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_start()
        .gap(px(8.0))
        .hover(move |s| s.bg(pal.surface2))
        .child(col_main);

    if cur_sub == 1 {
        let restore_btn = div()
            .id(ElementId::Name(SharedString::from(format!(
                "trash-restore-{cur_sub}-{idx}-{}",
                item.ts
            ))))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(Radius::SM))
            .bg(pal.accent_soft)
            .flex()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .text_size(pal.fs(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.accent_fg)
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                let reg = AppRegistry::cloned(cx);
                let locked = {
                    let conv = reg.conversation.read(cx);
                    conv.threads.iter().any(|th| {
                        th.id == item_restore.thread_id
                            && th.hidden
                            && !conv.unlocked_hidden.contains(&th.id)
                    })
                };
                if locked {
                    return;
                }
                actions::message_archive::restore_hidden_msg_now(item_restore.clone(), cx);
            })
            .child(icon(IconKind::RotateCw, 12.0, pal.accent_fg))
            .child(t(lang, "Khôi phục", "Restore"));

        let mut actions_col = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(4.0))
            .flex_shrink_0()
            .child(restore_btn);

        if item.trashed {
            let purge_key = format!("{}:{}:{}", item.thread_id, item.msg_id, item.cli_id);
            let is_confirming = confirm_purge_key == Some(purge_key.as_str());
            if is_confirming {
                let item_purge = item.clone();
                let sb_confirm = sidebar_entity.clone();
                let sb_cancel = sidebar_entity;
                actions_col = actions_col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "trash-purge-confirm-{cur_sub}-{idx}-{}",
                                    item.ts
                                ))))
                                .px(px(7.0))
                                .py(px(4.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.danger)
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.white())
                                .cursor_pointer()
                                .hover(move |s| s.opacity(0.9))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    let reg = AppRegistry::cloned(cx);
                                    let locked = {
                                        let conv = reg.conversation.read(cx);
                                        conv.threads.iter().any(|th| {
                                            th.id == item_purge.thread_id
                                                && th.hidden
                                                && !conv.unlocked_hidden.contains(&th.id)
                                        })
                                    };
                                    if locked {
                                        return;
                                    }
                                    sb_confirm.update(cx, |s, cx| {
                                        s.trash_confirm_purge_key = None;
                                        cx.notify();
                                    });
                                    actions::message_archive::purge_trashed_message_now(
                                        item_purge.thread_id.clone(),
                                        item_purge.msg_id.clone(),
                                        item_purge.cli_id.clone(),
                                        cx,
                                    );
                                })
                                .child(t(lang, "Xác nhận", "Confirm")),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "trash-purge-cancel-{cur_sub}-{idx}-{}",
                                    item.ts
                                ))))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.surface2)
                                .text_size(pal.fs(11.0))
                                .text_color(pal.muted)
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    sb_cancel.update(cx, |s, cx| {
                                        s.trash_confirm_purge_key = None;
                                        cx.notify();
                                    });
                                })
                                .child(t(lang, "Huỷ", "Cancel")),
                        ),
                );
            } else {
                let sb_arm = sidebar_entity;
                let purge_tid = item.thread_id.clone();
                let key_arm = purge_key;
                actions_col = actions_col.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "trash-purge-{cur_sub}-{idx}-{}",
                            item.ts
                        ))))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.09 }))
                        .border_1()
                        .border_color(pal.danger_alpha(0.28))
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.danger_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.danger_alpha(0.22)))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let reg = AppRegistry::cloned(cx);
                            let locked = {
                                let conv = reg.conversation.read(cx);
                                conv.threads.iter().any(|th| {
                                    th.id == purge_tid
                                        && th.hidden
                                        && !conv.unlocked_hidden.contains(&th.id)
                                })
                            };
                            if locked {
                                return;
                            }
                            let next_key = key_arm.clone();
                            sb_arm.update(cx, |s, cx| {
                                s.trash_confirm_purge_key = Some(next_key);
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::Trash, 11.5, pal.danger_fg))
                        .child(t(lang, "Xoá hẳn", "Delete forever")),
                );
            }
        }

        card = card.child(actions_col);
    }

    card.into_any_element()
}
