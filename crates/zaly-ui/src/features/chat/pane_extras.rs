//! Empty chat pane placeholder, multi-select action bar, and header dropdown menu.

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, ListOffset, MouseButton, Pixels, Window, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveMenu, ActiveModal, AppRegistry, ChatStore, actions};

use crate::design::brand::zaly_brand_mark;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::title_bar::{
    StageChromeSlots, attach_header_drag, render_stage_leading_chrome, render_stage_trailing_chrome,
};
use crate::design::theme::Palette;
use crate::design::tokens::Layout;

pub(super) fn active_upload(chat: &ChatStore) -> Option<(i64, i64)> {
    chat.uploads.values().next().copied()
}

pub(super) fn render_empty_pane(
    compact_layout: bool,
    lang: Lang,
    pal: Palette,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let logo_el = zaly_brand_mark(56.0, pal, cx);

    let kbd_hint = if cfg!(target_os = "macos") {
        "⌘K"
    } else {
        "Ctrl+K"
    };

    let slots = StageChromeSlots::for_workspace(window, cx);
    let leading_chrome = render_stage_leading_chrome(slots, pal, lang, window, cx);
    let trailing_chrome = render_stage_trailing_chrome(slots.trailing_in_stage, pal, window, cx);
    let top_chrome = div()
        .id("chat-empty-header")
        .w_full()
        .h(px(Layout::HEADER_H))
        .pl(px(14.0))
        .pr(px(
            if slots.trailing_in_stage && !cfg!(target_os = "macos") {
                6.0
            } else {
                14.0
            },
        ))
        .flex_shrink_0()
        .flex()
        .items_center()
        .when_some(leading_chrome, |d, lc| d.child(lc))
        .child(attach_header_drag(
            div()
                .id("chat-empty-header-drag")
                .flex_1()
                .h_full()
                .min_w(px(24.0)),
        ))
        .when_some(trailing_chrome, |d, tc| d.child(tc));

    div()
        .id("chat-empty-pane")
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .rounded(px(14.0))
        .border_1()
        .border_color(pal.border)
        .overflow_hidden()
        .bg(pal.chat_bg)
        .flex()
        .flex_col()
        .child(top_chrome)
        .child(
            div()
                .flex_1()
                .w_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .p(px(28.0))
                .child(logo_el)
                .child(
                    div()
                        .mt(px(4.0))
                        .text_size(pal.fs(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child("Zaly"),
                )
                .child(div().text_size(pal.fs(13.0)).text_color(pal.muted).child(t(
                    lang,
                    "Chọn hội thoại để bắt đầu",
                    "Select a conversation to start",
                )))
                .child(
                    div()
                        .id("chat-empty-quick-search")
                        .mt(px(6.0))
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded_full()
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface2).text_color(pal.text))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let reg = AppRegistry::cloned(cx);
                            crate::features::shell::shortcuts::open_quick_search(&reg, cx);
                        })
                        .child(icon(IconKind::Search, 12.5, pal.muted))
                        .child(kbd_hint)
                        .child(t(lang, "Tìm nhanh", "Quick search")),
                )
                .when(compact_layout, |el| {
                    el.child(
                        div()
                            .id("chat-empty-open-list")
                            .mt(px(6.0))
                            .px(px(14.0))
                            .py(px(8.0))
                            .rounded_full()
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border())
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent_hover()))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                    o.compact_sidebar_open = true;
                                    o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Chat, 14.0, pal.accent_fg))
                            .child(t(lang, "Mở danh sách", "Open list")),
                    )
                }),
        )
        .into_any_element()
}

pub(super) fn render_multi_select_bar(lang: Lang, pal: Palette, cx: &App) -> AnyElement {
    let (count, can_recall) = {
        let c = AppRegistry::get(cx).chat.read(cx);
        (c.selected_count(), c.any_selected_mine())
    };

    let sel_btn = |id: &'static str,
                   kind: IconKind,
                   label: &'static str,
                   danger: bool,
                   enabled: bool,
                   on_click: Box<dyn Fn(&mut App)>| {
        let fg = if !enabled {
            pal.faint
        } else if danger {
            pal.danger_fg
        } else {
            pal.text
        };
        let bg = if danger && enabled {
            pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 })
        } else {
            pal.surface2
        };
        div()
            .id(id)
            .px(px(10.0))
            .py(px(6.5))
            .rounded(px(8.0))
            .bg(bg)
            .border_1()
            .border_color(if danger && enabled {
                pal.danger_alpha(0.35)
            } else {
                pal.border
            })
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(pal.fs(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .when(!enabled, |el| el.opacity(0.45))
            .when(enabled, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        on_click(cx);
                    })
            })
            .child(icon(kind, 13.5, fg))
            .child(label)
    };

    div()
        .id("chat-select-bar")
        .w_full()
        .px(px(14.0))
        .py(px(10.0))
        .bg(pal.bg2)
        .border_t_1()
        .border_color(pal.border_strong)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.5))
                        .rounded_full()
                        .bg(pal.accent)
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.accent_ink)
                        .child(count.to_string()),
                )
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(t(lang, "Đã chọn", "Selected")),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(6.0))
                .child(sel_btn(
                    "sel-copy",
                    IconKind::Copy,
                    t(lang, "Sao chép", "Copy"),
                    false,
                    count > 0,
                    Box::new(actions::message::copy_selected_msgs),
                ))
                .child(sel_btn(
                    "sel-fwd",
                    IconKind::Forward,
                    t(lang, "Chia sẻ", "Share"),
                    false,
                    count > 0,
                    Box::new(actions::message::forward_selected_msgs),
                ))
                .child(sel_btn(
                    "sel-recall",
                    IconKind::Refresh,
                    t(lang, "Thu hồi", "Recall"),
                    true,
                    can_recall,
                    Box::new(actions::message::recall_selected_msgs),
                ))
                .child(sel_btn(
                    "sel-delete",
                    IconKind::Trash,
                    t(lang, "Xoá", "Delete"),
                    true,
                    count > 0,
                    Box::new(move |cx| actions::message::delete_selected_msgs(true, cx)),
                ))
                .child(
                    div()
                        .id("sel-cancel")
                        .px(px(11.0))
                        .py(px(6.5))
                        .rounded(px(8.0))
                        .bg(pal.surface3)
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text2)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface2))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::message::exit_select_mode(cx);
                        })
                        .child(t(lang, "Huỷ", "Cancel")),
                ),
        )
        .into_any_element()
}

pub(super) fn render_chat_menu(
    thread: Option<&domain::Thread>,
    lang: Lang,
    pal: Palette,
    cx: &App,
) -> AnyElement {
    let mut menu = div()
        .absolute()
        .top(px(56.0))
        .right(px(12.0))
        .w(px(230.0))
        .p(px(5.0))
        .rounded(px(12.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    let menu_row =
        |id: &'static str, kind: IconKind, label: &'static str, on_click: Box<dyn Fn(&mut App)>| {
            div()
                .id(id)
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .gap(px(9.0))
                .text_size(pal.fs(13.0))
                .text_color(pal.text)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    on_click(cx);
                })
                .child(icon(kind, 15.0, pal.text2))
                .child(label)
        };

    if let Some(th) = thread {
        let pinned = th.pinned;
        let muted = th.muted;
        let hidden = th.hidden;
        let is_group = th.group;
        let tid = th.id.clone();
        let tname = th.name.clone();

        menu = menu.child(menu_row(
            "cmenu-pin",
            if pinned {
                IconKind::PinOff
            } else {
                IconKind::Pin
            },
            if pinned {
                t(lang, "Bỏ ghim hội thoại", "Unpin conversation")
            } else {
                t(lang, "Ghim hội thoại", "Pin conversation")
            },
            Box::new(move |cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    cx.notify();
                });
                actions::conv::conv_now("pin", !pinned, cx);
            }),
        ));

        menu = menu.child(menu_row(
            "cmenu-mute",
            if muted {
                IconKind::Unmute
            } else {
                IconKind::Mute
            },
            if muted {
                t(lang, "Bật thông báo", "Unmute notifications")
            } else {
                t(lang, "Tắt thông báo", "Mute notifications")
            },
            Box::new(move |cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    cx.notify();
                });
                actions::conv::conv_now("mute", !muted, cx);
            }),
        ));

        let tid_hide = tid.clone();
        menu = menu.child(menu_row(
            "cmenu-hide",
            if hidden {
                IconKind::Eye
            } else {
                IconKind::EyeOff
            },
            if hidden {
                t(lang, "Bỏ ẩn hội thoại", "Unhide conversation")
            } else {
                t(lang, "Ẩn hội thoại", "Hide conversation")
            },
            Box::new(move |cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    if !hidden {
                        o.open_modal(ActiveModal::HideConversation {
                            tid: tid_hide.clone(),
                            name: tname.clone(),
                        });
                    }
                    cx.notify();
                });
                if hidden {
                    actions::conv::unhide_conv_now(tid_hide.clone(), cx);
                }
            }),
        ));

        if is_group {
            menu = menu.child(menu_row(
                "cmenu-poll",
                IconKind::Poll,
                t(lang, "Tạo bình chọn", "Create poll"),
                Box::new(move |cx| {
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.close_popovers();
                        o.open_modal(ActiveModal::PollCreate { prefill: None });
                        cx.notify();
                    });
                }),
            ));
        }

        menu = menu.child(div().my(px(2.0)).h(px(1.0)).w_full().bg(pal.border));

        menu = menu.child(menu_row(
            "cmenu-search",
            IconKind::Search,
            t(lang, "Tìm trong hội thoại…", "Find in Chat…"),
            Box::new(move |cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    cx.notify();
                });
                AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                    c.chat_search_open = true;
                    cx.notify();
                });
            }),
        ));

        let (hidden_count, reveal_hidden) = {
            let c = AppRegistry::get(cx).chat.read(cx);
            (
                c.messages.iter().filter(|m| m.hidden).count(),
                c.reveal_hidden_msgs,
            )
        };
        if hidden_count > 0 {
            menu = menu.child(menu_row(
                "cmenu-reveal-hidden",
                if reveal_hidden {
                    IconKind::Eye
                } else {
                    IconKind::EyeOff
                },
                if reveal_hidden {
                    t(lang, "Che lại tin nhắn đã ẩn", "Hide Hidden Messages")
                } else {
                    t(lang, "Hiện tin nhắn đã ẩn", "Reveal Hidden Messages")
                },
                Box::new(move |cx| {
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.close_popovers();
                        cx.notify();
                    });
                    AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                        c.reveal_hidden_msgs = !c.reveal_hidden_msgs;
                        cx.notify();
                    });
                }),
            ));
        }

        menu = menu.child(menu_row(
            "cmenu-info",
            IconKind::Info,
            t(lang, "Thông tin hội thoại", "Conversation Info"),
            Box::new(move |cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    cx.notify();
                });
                actions::chat_search::toggle_info(cx);
            }),
        ));

        menu = menu.child(menu_row(
            "cmenu-refresh",
            IconKind::Refresh,
            t(lang, "Làm mới tin nhắn", "Refresh Messages"),
            Box::new(move |cx| {
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    cx.notify();
                });
                actions::chat::reload_chat_keep_scroll(tid.clone(), cx);
            }),
        ));
    }

    div()
        .id("chat-menu-scrim")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                if o.active_menu == Some(ActiveMenu::ChatHeader) {
                    o.active_menu = None;
                    cx.notify();
                }
            });
        })
        .child(menu)
        .into_any_element()
}

pub(super) fn render_load_older_entry(
    load_older_busy: bool,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    let older_label = if load_older_busy {
        t(lang, "Đang tải tin cũ hơn…", "Loading older messages…")
    } else {
        t(lang, "Tải tin nhắn cũ hơn", "Load older messages")
    };
    div()
        .w_full()
        .py(px(8.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id("chat-load-older")
                .px(px(14.0))
                .py(px(5.5))
                .rounded_full()
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if load_older_busy {
                    pal.muted
                } else {
                    pal.accent_fg
                })
                .when(!load_older_busy, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::chat::load_older(cx);
                        })
                })
                .child(older_label),
        )
        .into_any_element()
}

pub(super) fn render_empty_entry(loading_chat: bool, lang: Lang, pal: Palette) -> AnyElement {
    let empty_msg = if loading_chat {
        t(lang, "Đang tải tin nhắn…", "Loading messages…")
    } else {
        t(lang, "Chưa có tin nhắn nào", "No messages yet")
    };
    div()
        .w_full()
        .py(px(48.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(pal.fs(13.0))
        .text_color(pal.muted)
        .child(empty_msg)
        .into_any_element()
}

pub(super) fn render_upload_entry(done: i64, tot: i64, lang: Lang, pal: Palette) -> AnyElement {
    let pct = if tot > 0 {
        ((done * 100) / tot).clamp(0, 100)
    } else {
        0
    };
    let fill_w = (220.0 * (pct as f32 / 100.0)).clamp(4.0, 220.0);
    div()
        .w_full()
        .px(px(16.0))
        .py(px(6.0))
        .flex()
        .justify_end()
        .child(
            div()
                .w(px(244.0))
                .p(px(9.0))
                .rounded(px(12.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border_strong)
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text2)
                        .child(t(lang, "Đang tải tệp lên…", "Uploading file…"))
                        .child(format!("{pct}%")),
                )
                .child(
                    div()
                        .w(px(220.0))
                        .h(px(5.0))
                        .rounded_full()
                        .bg(pal.surface3)
                        .overflow_hidden()
                        .child(div().h_full().w(px(fill_w)).rounded_full().bg(pal.accent)),
                ),
        )
        .into_any_element()
}

/// Slim dismissible informational banner shown when the active thread contains
/// undecryptable end-to-end encrypted messages.
pub(super) fn render_e2ee_banner(
    e2ee_count: usize,
    lang: Lang,
    pal: Palette,
    on_dismiss: impl Fn(&mut gpui::Window, &mut App) + 'static,
) -> AnyElement {
    let summary = if lang.is_en() {
        format!(
            "{e2ee_count} end-to-end encrypted message{} from another device cannot be decrypted on this client.",
            if e2ee_count == 1 { "" } else { "s" }
        )
    } else {
        format!(
            "Có {e2ee_count} tin nhắn mã hoá đầu cuối từ thiết bị khác chưa thể giải mã trên ứng dụng này."
        )
    };
    div()
        .w_full()
        .flex_shrink_0()
        .px(px(14.0))
        .py(px(6.0))
        .bg(pal.surface)
        .border_b_1()
        .border_color(pal.line_soft)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(icon(IconKind::Lock, 13.0, pal.amber_fg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text2)
                        .truncate()
                        .child(summary),
                ),
        )
        .child(
            div()
                .id("chat-e2ee-banner-dismiss")
                .role(gpui::Role::Button)
                .aria_label(t(
                    lang,
                    "Ẩn thông báo mã hoá đầu cuối",
                    "Dismiss E2EE Notice",
                ))
                .focusable()
                .tab_stop(true)
                .size(px(28.0))
                .rounded(px(6.0))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.hover_subtle))
                .active(move |s| s.bg(pal.active_subtle))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_dismiss(window, cx);
                })
                .child(icon(IconKind::Close, 12.0, pal.muted)),
        )
        .into_any_element()
}

#[derive(Clone)]
pub(super) enum ChatListEntry {
    TopPad,
    LoadOlder,
    Empty,
    Row(super::rows::Row),
    Upload { done: i64, tot: i64 },
    BottomPad,
}

/// Stable boundary key matching `first_msg_id` across older-history prepends.
pub fn msg_boundary_key(m: &domain::Message) -> String {
    format!("{}:{}:{}", m.id, m.cli_id, m.ts)
}

/// Capture the topmost visible message anchor from a [`ListOffset`] without borrowing [`ListState`].
pub(super) fn resolve_scroll_anchor_from_entries(
    top: ListOffset,
    entries: &[ChatListEntry],
    messages: &[domain::Message],
) -> Option<(String, i64, Pixels)> {
    let start = top.item_ix.min(entries.len());
    for (offset_idx, entry) in entries[start..].iter().enumerate() {
        if let ChatListEntry::Row(super::rows::Row::Msg { idx, .. }) = entry
            && let Some(m) = messages.get(*idx)
        {
            let off_px = if offset_idx == 0 {
                top.offset_in_item
            } else {
                px(0.0)
            };
            let key = if !m.id.is_empty() {
                m.id.clone()
            } else {
                m.cli_id.clone()
            };
            return Some((key, m.ts, off_px));
        }
    }
    None
}

/// Resolve the rendered entry index of the previous first message after older messages
/// and date/time dividers are prepended.
pub(super) fn resolve_prepended_anchor_index(
    messages: &[domain::Message],
    entries: &[ChatListEntry],
    prev_first_key: &str,
) -> Option<usize> {
    if prev_first_key.is_empty() {
        return None;
    }
    let target_idx = messages
        .iter()
        .position(|m| msg_boundary_key(m) == prev_first_key)?;
    entries.iter().position(|entry| match entry {
        ChatListEntry::Row(super::rows::Row::Msg { idx, run, .. }) => {
            *idx == target_idx || run.contains(&target_idx)
        }
        ChatListEntry::Row(super::rows::Row::E2eeGroup { indices, .. }) => {
            indices.contains(&target_idx)
        }
        _ => false,
    })
}
