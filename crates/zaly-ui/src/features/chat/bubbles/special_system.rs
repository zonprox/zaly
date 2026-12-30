//! Centered reminder card rows and system event pills.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, MouseButton, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, ReminderDetailState, actions};

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::privacy::mask_text_dots;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::meta::system_highlights;

type SystemHighlight = (String, u8, String);
type SystemSegment = (String, Option<SystemHighlight>);

pub(super) fn render_reminder_row(
    idx: usize,
    msg: &domain::Message,
    rem: ReminderDetailState,
    pal: Palette,
    lang: Lang,
) -> AnyElement {
    let rem_click = rem.clone();
    div()
        .w_full()
        .py(px(6.0))
        .px(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rem-card-{idx}-{}",
                    msg.ts
                ))))
                .w(px(340.0))
                .max_w_full()
                .p(px(11.0))
                .rounded(px(Radius::PANEL))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border_strong)
                .shadow_sm()
                .cursor_pointer()
                .hover(move |s| s.border_color(pal.accent2))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::ReminderDetail(rem_click.clone()));
                        cx.notify();
                    });
                })
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(36.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(icon(IconKind::Clock, 18.0, pal.accent_fg)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent_fg)
                                .child(rem.repeat_label),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(rem.title),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .child(rem.due_text),
                        ),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .child(t(lang, "Xem", "View")),
                ),
        )
        .into_any_element()
}

fn jump_to_referenced_msg(needle: &str, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let lang = reg.lang(cx);
    let target = {
        let c = reg.chat.read(cx);
        let n = needle.trim().to_lowercase();
        if n.is_empty() {
            None
        } else {
            c.messages
                .iter()
                .rev()
                .find(|mm| mm.text.trim().to_lowercase() == n)
                .or_else(|| {
                    c.messages
                        .iter()
                        .rev()
                        .find(|mm| mm.text.trim().to_lowercase().contains(&n))
                })
                .cloned()
        }
    };

    if let Some(m) = target {
        actions::chat_search::jump_to_msg(m.ts, m.id, m.cli_id, cx);
    } else {
        reg.show_toast(
            t(
                lang,
                "Tin nhắn được nhắc tới không còn trong hội thoại",
                "Referenced message is no longer in this conversation",
            ),
            false,
            cx,
        );
    }
}

pub(super) fn render_system_note(
    msg: &domain::Message,
    chat_w: f32,
    hide_names: bool,
    pal: Palette,
    lang: Lang,
) -> AnyElement {
    let text = if msg.text.trim().is_empty() {
        t(lang, "[Tin nhắn hệ thống]", "[System message]").to_string()
    } else {
        msg.text.clone()
    };
    let hls = system_highlights(&msg.raw);
    let mut segments: Vec<SystemSegment> = Vec::new();
    let mut rest = text;
    for (name, ty, uid) in &hls {
        if name.is_empty() {
            continue;
        }
        if let Some(pos) = rest.find(name.as_str()) {
            if pos > 0 {
                segments.push((rest[..pos].to_string(), None));
            }
            segments.push((name.clone(), Some((name.clone(), *ty, uid.clone()))));
            rest = rest[pos + name.len()..].to_string();
        }
    }
    if !rest.is_empty() {
        segments.push((rest, None));
    }

    let low_text = msg.text.to_lowercase();
    let is_unpin = low_text.contains("bỏ ghim") || low_text.contains("unpinned");
    let is_pin = !is_unpin && (low_text.contains("đã ghim") || low_text.contains("pinned"));
    let is_rem_deleted = msg.kind == "chat.webcontent"
        && (msg.raw.contains("templateId=11397")
            || msg.raw.contains("action.group.create.reminder")
            || low_text.contains("xóa nhắc hẹn"));
    let is_rem_notice =
        is_rem_deleted || low_text.contains("nhắc hẹn") || low_text.contains("reminder");
    let is_task_notice = low_text.contains("nhắc việc")
        || low_text.contains("giao việc")
        || low_text.contains("công việc");

    if hls.is_empty() && (is_pin || is_unpin) {
        let raw_t = msg.text.trim();
        for sep in [
            " đã bỏ ghim tin nhắn ",
            " đã ghim tin nhắn ",
            " unpinned a message ",
            " pinned a message ",
        ] {
            if let Some(p) = raw_t.find(sep) {
                let actor = raw_t[..p].trim();
                let snippet = raw_t[p + sep.len()..].trim();
                if !actor.is_empty() {
                    segments.clear();
                    segments.push((
                        actor.to_string(),
                        Some((actor.to_string(), 2, String::new())),
                    ));
                    segments.push((sep.to_string(), None));
                    if !snippet.is_empty() {
                        segments.push((
                            snippet.to_string(),
                            Some((snippet.to_string(), 1, String::new())),
                        ));
                    }
                    break;
                }
            }
        }
    }

    let ref_name = if !is_rem_deleted {
        hls.iter()
            .find(|h| h.1 == 1)
            .map(|h| h.0.clone())
            .or_else(|| {
                if is_pin {
                    segments
                        .iter()
                        .find_map(|(_, h)| h.as_ref().filter(|x| x.1 == 1).map(|x| x.0.clone()))
                } else {
                    None
                }
            })
    } else {
        None
    };

    let seed = hash_text_seed(&format!("{}-{}", msg.id, msg.ts));
    let mut pill = div()
        .max_w(px((chat_w - 32.0).clamp(240.0, 540.0)))
        .px(px(13.0))
        .py(px(5.0))
        .rounded_full()
        .bg(pal.system_pill_bg())
        .border_1()
        .border_color(pal.neutral_tint(0.06, 0.07))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .text_size(pal.fs(12.0))
        .text_color(pal.muted);

    if is_unpin {
        pill = pill.child(icon(IconKind::PinOff, 13.0, pal.pin_orange()));
    } else if is_pin {
        pill = pill.child(icon(IconKind::Pin, 13.0, pal.pin_orange()));
    } else if is_rem_notice {
        pill = pill.child(icon(IconKind::Clock, 13.0, pal.accent_fg));
    } else if is_task_notice {
        pill = pill.child(icon(IconKind::Check, 13.0, pal.green));
    }

    for (si, (seg, hl)) in segments.into_iter().enumerate() {
        if let Some((name, ty, uid)) = hl {
            let is_person = ty == 0 && !uid.is_empty() && uid != "0";
            if is_person {
                let member = domain::GroupMember {
                    uid,
                    name: name.clone(),
                    ..Default::default()
                };
                let person_el = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "sys-hl-{seed:x}-{si}"
                    ))))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.accent_fg)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::social::open_person_card(member.clone(), cx);
                    })
                    .child(name)
                    .into_any_element();
                pill = pill.child(mask_text_dots(
                    person_el,
                    "••••••",
                    hide_names,
                    "prv-chat-pane",
                    12.0,
                    pal.accent_fg,
                ));
            } else if ty == 0 || ty == 2 {
                let actor_el = div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text2)
                    .child(name)
                    .into_any_element();
                pill = pill.child(mask_text_dots(
                    actor_el,
                    "••••••",
                    hide_names,
                    "prv-chat-pane",
                    12.0,
                    pal.text2,
                ));
            } else {
                pill = pill.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text2)
                        .child(name),
                );
            }
        } else {
            pill = pill.child(seg);
        }
    }

    if is_rem_deleted {
        pill = pill.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "sys-new-{seed:x}"
                ))))
                .pl(px(4.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.accent_fg)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    AppRegistry::cloned(cx).info.update(cx, |i, cx| {
                        i.show_info = true;
                        i.info_tab = 2;
                        cx.notify();
                    });
                    actions::chat_search::load_info_now(cx);
                })
                .child(t(lang, "Tạo mới", "Create new")),
        );
    } else if let Some(rn) = ref_name {
        pill = pill.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "sys-ref-{seed:x}"
                ))))
                .pl(px(4.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.accent_fg)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    jump_to_referenced_msg(&rn, cx);
                })
                .child(t(lang, "Xem", "View")),
        );
    }

    div()
        .w_full()
        .py(px(5.0))
        .px(px(16.0))
        .flex()
        .items_center()
        .justify_center()
        .child(pill)
        .into_any_element()
}
