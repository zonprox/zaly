//! Extracted message row sub-components: sender header, hover action toolbar, and status ticks.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, MouseButton, MouseDownEvent, SharedString, Window, div,
    px,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::privacy::mask_text_dots;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::meta::{
    SenderCardResolveProps, resolve_sender_person_for_card, sender_avatar_for_msg, set_msg_hover,
};

type MouseDownHandler = Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App) + 'static>;

pub(super) struct SenderHeaderProps<'a> {
    pub idx: usize,
    pub msg: &'a domain::Message,
    pub is_group: bool,
    pub thread_av: &'a str,
    pub thread_name: &'a str,
    pub member_index: &'a Arc<domain::GroupMemberIndex>,
    pub group_creator_id: &'a str,
    pub sign_admin_msg: bool,
    pub hide_names: bool,
    pub lang: Lang,
    pub pal: Palette,
}

pub(super) fn render_sender_header(
    reg: &AppRegistry,
    props: SenderHeaderProps<'_>,
    cx: &App,
) -> AnyElement {
    let SenderHeaderProps {
        idx,
        msg,
        is_group,
        thread_av,
        thread_name,
        member_index,
        group_creator_id,
        sign_admin_msg,
        hide_names,
        lang,
        pal,
    } = props;

    let (resolved_av, resolved_name, _) =
        sender_avatar_for_msg(reg, msg, is_group, thread_av, thread_name, member_index, cx);
    let sname = if resolved_name.trim().is_empty() {
        t(lang, "Thành viên", "Member").to_string()
    } else {
        resolved_name.clone()
    };
    let resolved_mem = member_index.resolve(&msg.sender_uid, &resolved_name);
    let suid = msg.sender_uid.trim();
    let is_creator = !group_creator_id.is_empty()
        && ((!suid.is_empty() && suid == group_creator_id)
            || resolved_mem.is_some_and(|m| m.uid == group_creator_id));
    let is_admin = is_creator || resolved_mem.is_some_and(|m| m.admin);
    let show_admin_badge = is_group && is_admin;
    let person_opt = resolve_sender_person_for_card(
        reg,
        SenderCardResolveProps {
            msg,
            is_group,
            resolved_name: &sname,
            resolved_avatar: &resolved_av,
            thread_avatar: thread_av,
            group_creator_id,
            member_index,
        },
        cx,
    );

    let mut sender_row = div()
        .id(ElementId::Name(SharedString::from(format!(
            "msg-sender-{idx}"
        ))))
        .pl(px(4.0))
        .pb(px(3.0))
        .flex()
        .items_center()
        .gap(px(5.0));

    let sender_color = if is_group && sign_admin_msg && is_admin {
        if is_creator { pal.amber } else { pal.accent_fg }
    } else {
        pal.muted
    };
    let mut name_lbl = div()
        .text_size(pal.fs(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(sender_color)
        .child(sname);
    if person_opt.is_some() {
        let hov_col = pal.accent_fg;
        name_lbl = name_lbl.hover(move |s| s.text_color(hov_col));
    }
    let masked_name = mask_text_dots(
        name_lbl.into_any_element(),
        "••••••",
        hide_names,
        "prv-chat-pane",
        11.5,
        sender_color,
    );
    sender_row = sender_row.child(masked_name);

    if show_admin_badge {
        let (badge_txt, badge_bg, badge_fg) = if is_creator {
            (
                t(lang, "Trưởng nhóm", "Owner"),
                pal.amber_alpha(0.16),
                pal.amber,
            )
        } else {
            (t(lang, "Phó nhóm", "Admin"), pal.accent_soft, pal.accent_fg)
        };
        sender_row = sender_row.child(
            div()
                .px(px(5.0))
                .py(px(0.5))
                .rounded_full()
                .bg(badge_bg)
                .text_size(pal.fs(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(badge_fg)
                .child(badge_txt),
        );
    }

    if let Some(p) = person_opt {
        sender_row = sender_row
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                actions::social::open_person_card(p.clone(), cx);
            });
    }

    sender_row.into_any_element()
}

pub(super) fn render_hover_toolbar(
    idx: usize,
    album_run: Vec<usize>,
    compact: bool,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    let album_count = if album_run.len() > 1 {
        album_run.len()
    } else {
        0
    };
    let btn_sz = if compact { 22.0 } else { 24.0 };
    let ico_sz = if compact { 12.5 } else { 13.5 };

    let tool_btn =
        |id: String, tooltip: &'static str, kind: IconKind, on_click: MouseDownHandler| {
            let hover_bg = pal.surface3;
            div()
                .id(ElementId::Name(SharedString::from(id)))
                .size(px(btn_sz))
                .rounded(px(Radius::MENU_ITEM))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
                .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
                    cx.stop_propagation();
                    on_click(ev, window, cx);
                })
                .child(icon(kind, ico_sz, pal.muted))
        };

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "tb-wrap-{idx}"
        ))))
        .overflow_hidden()
        .flex()
        .items_center()
        .flex_shrink_0()
        .gap(px(if compact { 1.0 } else { 2.0 }))
        .px(px(if compact { 3.0 } else { 4.0 }))
        .py(px(2.0))
        .rounded(px(Radius::SM))
        .bg(pal.surface2)
        .border_1()
        .border_color(pal.border)
        .shadow_sm()
        .on_hover(move |hovered, _, cx| {
            set_msg_hover(idx, *hovered, cx);
        })
        .child(tool_btn(
            format!("tb-reply-{idx}"),
            t(lang, "Trả lời", "Reply"),
            IconKind::Reply,
            Box::new(move |_, _, cx| {
                actions::message_archive::reply_to_msg(idx, cx);
            }),
        ))
        .child(tool_btn(
            format!("tb-fwd-{idx}"),
            t(lang, "Chuyển tiếp", "Forward"),
            IconKind::Forward,
            Box::new(move |_, _, cx| {
                if album_run.len() > 1 {
                    actions::message::open_forward_for_indices(&album_run, cx);
                } else {
                    actions::message::open_forward_for_msg(idx, cx);
                }
            }),
        ))
        .child(tool_btn(
            format!("tb-rx-{idx}"),
            t(lang, "Thả cảm xúc", "Add reaction"),
            IconKind::Smile,
            Box::new(move |ev, _, cx| {
                let x = f32::from(ev.position.x) as f64;
                let y = f32::from(ev.position.y) as f64;
                crate::features::overlays::menus::open_quick_react_menu(idx, (x, y), cx);
            }),
        ))
        .when(album_count > 1, |el| {
            el.child(tool_btn(
                format!("tb-dl-{idx}"),
                t(lang, "Lưu tất cả", "Save all"),
                IconKind::Download,
                Box::new(move |_, _, cx| {
                    super::save_album_or_msg_media(idx, cx);
                }),
            ))
        })
        .child(tool_btn(
            format!("tb-more-{idx}"),
            t(lang, "Thêm tuỳ chọn", "More actions"),
            IconKind::MoreHoriz,
            Box::new(move |ev, _, cx| {
                let x = f32::from(ev.position.x) as f64;
                let y = f32::from(ev.position.y) as f64;
                crate::features::overlays::menus::open_message_menu(idx, x, y, cx);
            }),
        ))
        .into_any_element()
}

/// Pure gating helper: failed message Retry is available only when the thread permits sending
/// and the message has retryable payload or non-empty text.
pub fn can_show_retry_button(m: &domain::Message, thread_send_allowed: bool) -> bool {
    thread_send_allowed && (m.failed_payload.is_some() || !m.text.trim().is_empty())
}

pub(super) fn render_tick(
    idx: usize,
    m: &domain::Message,
    thread_send_allowed: bool,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    if m.failed {
        let mkey = actions::chat_helpers::msg_key(m);
        let can_retry = can_show_retry_button(m, thread_send_allowed);
        return div()
            .id(ElementId::Name(SharedString::from(format!(
                "msg-retry-{idx}"
            ))))
            .px(px(7.0))
            .py(px(1.5))
            .rounded_full()
            .bg(pal.danger_alpha(0.18))
            .border_1()
            .border_color(pal.danger_alpha(0.45))
            .flex()
            .items_center()
            .gap(px(3.5))
            .text_size(pal.fs(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.danger_fg)
            .when(can_retry, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(pal.danger_alpha(0.28)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if let Some(tid) = AppRegistry::get(cx).conversation.read(cx).active.clone()
                        {
                            actions::chat_send::retry_failed_message(tid, mkey.clone(), cx);
                        }
                    })
            })
            .child(icon(IconKind::Refresh, 10.0, pal.danger_fg))
            .child(if can_retry {
                t(lang, "Thử lại", "Retry")
            } else {
                t(lang, "Lỗi gửi", "Failed")
            })
            .into_any_element();
    }
    if m.pending {
        return icon(IconKind::Clock, 11.5, pal.faint);
    }
    if m.seen {
        return icon(IconKind::CheckDouble, 12.5, pal.accent_fg);
    }
    if m.delivered {
        return icon(IconKind::Check, 12.0, pal.text2);
    }
    icon(IconKind::Check, 12.0, pal.faint)
}

#[cfg(test)]
mod tests {
    use super::can_show_retry_button;
    use zalo_domain::model as domain;

    #[test]
    fn retry_button_suppressed_when_thread_send_locked() {
        let failed = domain::Message {
            failed: true,
            text: "hello".into(),
            ..Default::default()
        };
        assert!(can_show_retry_button(&failed, true));
        assert!(!can_show_retry_button(&failed, false));

        let empty_failed = domain::Message {
            failed: true,
            text: "   ".into(),
            ..Default::default()
        };
        assert!(!can_show_retry_button(&empty_failed, true));
    }
}
