//! 1-1 and group call log bubble with callback action.

use gpui::prelude::*;
use gpui::{AnyElement, ElementId, FontWeight, MouseButton, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::actions;

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::meta::mmss;

pub(super) fn render_call_bubble(
    msg: &domain::Message,
    att: &domain::Attachment,
    is_group: bool,
    pal: Palette,
    lang: Lang,
) -> AnyElement {
    let dl = att.detail.to_lowercase();
    let miss = dl.contains("misscall");
    let is_video = dl.contains("|video");
    let title = if is_group {
        if miss {
            if is_video {
                t(lang, "Cuộc gọi video nhóm nhỡ", "Missed group video call")
            } else {
                t(lang, "Cuộc gọi nhóm nhỡ", "Missed group call")
            }
        } else if is_video {
            t(lang, "Cuộc gọi video nhóm", "Group video call")
        } else {
            t(lang, "Cuộc gọi nhóm", "Group call")
        }
    } else if miss {
        if msg.mine {
            t(lang, "Cuộc gọi nhỡ", "Missed call")
        } else {
            t(lang, "Bạn bị nhỡ", "Missed call")
        }
    } else if is_video {
        if msg.mine {
            t(lang, "Cuộc gọi video đi", "Outgoing video call")
        } else {
            t(lang, "Cuộc gọi video đến", "Incoming video call")
        }
    } else if msg.mine {
        t(lang, "Cuộc gọi thoại đi", "Outgoing voice call")
    } else {
        t(lang, "Cuộc gọi thoại đến", "Incoming voice call")
    };

    let dur = if att.size > 0 {
        mmss(att.size)
    } else {
        String::new()
    };
    let caller = if is_group && !msg.sender.trim().is_empty() {
        msg.sender.trim().to_string()
    } else {
        String::new()
    };
    let ico_kind = if is_group && !is_video {
        IconKind::Users
    } else if is_video {
        IconKind::Video
    } else {
        IconKind::Phone
    };
    let tone = if miss { pal.danger_fg } else { pal.accent_fg };
    let seed = hash_text_seed(&format!("{}-{}", msg.id, msg.ts));

    let sub_label = if is_group {
        if is_video {
            t(lang, "Cuộc gọi video nhóm", "Group video call")
        } else {
            t(lang, "Cuộc gọi nhóm", "Group call")
        }
    } else if is_video {
        t(lang, "Cuộc gọi video", "Video Call")
    } else {
        t(lang, "Cuộc gọi thoại", "Voice Call")
    };

    div()
        .w(px(230.0))
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_size(pal.fs(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if miss { pal.danger_fg } else { pal.text })
                .child(title),
        )
        .when(!caller.is_empty(), |el| {
            el.child(
                div()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(caller),
            )
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(pal.fs(12.0))
                .text_color(pal.text2)
                .child(icon(ico_kind, 14.0, tone))
                .child(sub_label)
                .when(!dur.is_empty(), |el| {
                    el.child(div().text_color(pal.muted).child(format!("· {dur}")))
                }),
        )
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "call-ag-{seed:x}"
                ))))
                .mt(px(2.0))
                .py(px(6.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border_strong)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent_fg)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent_soft))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::call::start_call(is_video, cx);
                })
                .child(icon(
                    if is_video {
                        IconKind::Video
                    } else {
                        IconKind::Phone
                    },
                    13.5,
                    pal.accent_fg,
                ))
                .child(if is_group {
                    t(lang, "Gọi nhóm", "Group call")
                } else {
                    t(lang, "Gọi lại", "Call back")
                }),
        )
        .into_any_element()
}
