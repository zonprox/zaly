//! Real-time Related Replies side panel for [`MediaViewerWindowView`].
//! Collects direct and transitive reply chains pointing to the currently viewed media message.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, MouseButton, SharedString, div, px};
use zalo_content::text::quote::quote_of;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, LightboxItem};

use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

pub(super) const REPLIES_PANEL_WIDTH_PX: f32 = 300.0;

/// Resolve a user's alias-preferred display name from `SocialStore`, falling back to `fallback`.
pub(super) fn resolve_display_sender(
    uid: &str,
    fallback: &str,
    mine: bool,
    lang: Lang,
    cx: &App,
) -> String {
    if mine {
        return t(lang, "Bạn", "You").to_string();
    }
    let reg = AppRegistry::get(cx);
    let clean_uid = uid.trim();
    if !clean_uid.is_empty()
        && let Some(alias) = reg.social.read(cx).alias_of(clean_uid)
    {
        return alias.to_string();
    }
    if !fallback.trim().is_empty() {
        return fallback.trim().to_string();
    }
    t(lang, "Người gửi", "Sender").to_string()
}

/// Find the backing [`domain::Message`] in `messages` matching `item`'s `msg_id` or `cli_id`.
pub(super) fn find_media_message(
    item: &LightboxItem,
    messages: &[domain::Message],
) -> Option<domain::Message> {
    let mid = item.msg_id.trim();
    let cid = item.cli_id.trim();
    if mid.is_empty() && cid.is_empty() {
        return None;
    }
    messages
        .iter()
        .find(|m| (!mid.is_empty() && m.id == mid) || (!cid.is_empty() && m.cli_id == cid))
        .cloned()
}

/// Collect direct and transitive reply messages pointing to `item` in chronological order.
pub(super) fn collect_related_replies(
    item: &LightboxItem,
    messages: &[domain::Message],
    lang: Lang,
) -> Vec<domain::Message> {
    let mut known_ids: HashSet<String> = HashSet::new();
    let mid = item.msg_id.trim();
    let cid = item.cli_id.trim();
    if !mid.is_empty() {
        known_ids.insert(mid.to_string());
    }
    if !cid.is_empty() {
        known_ids.insert(cid.to_string());
    }
    if known_ids.is_empty() {
        return Vec::new();
    }

    let mut matched: HashSet<usize> = HashSet::new();
    // Bounded fixed-point expansion handles out-of-order and multi-hop reply chains cleanly.
    for _ in 0..8 {
        let mut added_any = false;
        for (idx, m) in messages.iter().enumerate() {
            if matched.contains(&idx) {
                continue;
            }
            let Some(q) = quote_of(m, lang) else {
                continue;
            };
            let q_mid = q.msg_id.trim();
            let q_cid = q.cli_id.trim();
            let hits_chain = (!q_mid.is_empty() && known_ids.contains(q_mid))
                || (!q_cid.is_empty() && known_ids.contains(q_cid));
            if hits_chain {
                matched.insert(idx);
                if !m.id.trim().is_empty() {
                    known_ids.insert(m.id.trim().to_string());
                }
                if !m.cli_id.trim().is_empty() {
                    known_ids.insert(m.cli_id.trim().to_string());
                }
                added_any = true;
            }
        }
        if !added_any {
            break;
        }
    }

    let mut indices: Vec<usize> = matched.into_iter().collect();
    indices.sort_unstable();
    indices.into_iter().map(|i| messages[i].clone()).collect()
}

pub(super) struct RepliesPanelProps<'a> {
    pub replies: &'a [domain::Message],
    pub selected_reply_id: Option<&'a str>,
    pub lang: Lang,
    pub pal: Palette,
}

/// Render the collapsible right-hand 300px Related Replies panel.
pub(super) fn render_replies_panel(
    props: RepliesPanelProps<'_>,
    on_close: impl Fn(&mut gpui::Window, &mut App) + 'static,
    on_select_reply: impl Fn(domain::Message, &mut gpui::Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let pal = props.pal;
    let lang = props.lang;
    let offset = local_offset_for(Some(cx));
    let on_select = std::rc::Rc::new(on_select_reply);

    let header = div()
        .w_full()
        .h(px(46.0))
        .px(px(14.0))
        .border_b_1()
        .border_color(pal.stage_border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .flex_shrink_0()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(icon(IconKind::Chat, 14.0, pal.accent_fg))
                .child(
                    div()
                        .text_size(pal.fs(TypeScale::HEADLINE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.stage_text)
                        .child(format!(
                            "{} ({})",
                            t(lang, "Phản hồi liên quan", "Related Replies"),
                            props.replies.len()
                        )),
                ),
        )
        .child(
            div()
                .id("mv-replies-close")
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.stage_surface_hover))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_close(window, cx);
                })
                .child(icon(IconKind::Close, 13.0, pal.stage_muted)),
        );

    let mut list = div()
        .id("mv-replies-scroll")
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scroll()
        .p(px(10.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if props.replies.is_empty() {
        list = list.child(
            div()
                .w_full()
                .py(px(28.0))
                .px(px(12.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .child(icon(IconKind::Chat, 24.0, pal.stage_muted))
                .child(
                    div()
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .text_color(pal.stage_muted)
                        .text_center()
                        .child(t(
                            lang,
                            "Chưa có phản hồi nào cho media này.",
                            "No replies to this media yet.",
                        )),
                ),
        );
    } else {
        for (ix, m) in props.replies.iter().enumerate() {
            let sender = resolve_display_sender(&m.sender_uid, &m.sender, m.mine, lang, cx);
            let time = fmt_rel_time(m.ts, lang, offset);
            let preview_txt = if !m.text.trim().is_empty() {
                m.text.trim().to_string()
            } else if m.sticker.is_some() {
                "[Sticker]".to_string()
            } else if let Some(att) = m.attachment.as_ref() {
                if !att.title.trim().is_empty() {
                    att.title.trim().to_string()
                } else {
                    format!("[{}]", att.kind)
                }
            } else {
                t(lang, "[Tin nhắn]", "[Message]").to_string()
            };
            let key = if !m.id.is_empty() {
                m.id.as_str()
            } else {
                m.cli_id.as_str()
            };
            let is_selected = props.selected_reply_id.is_some_and(|s| s == key);
            let msg_click = m.clone();
            let cb = std::rc::Rc::clone(&on_select);

            list = list.child(
                div()
                    .id(SharedString::from(format!("mv-reply-item-{ix}")))
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(Radius::MD))
                    .bg(if is_selected {
                        pal.stage_accent_alpha(0.20)
                    } else {
                        pal.stage_surface
                    })
                    .border_1()
                    .border_color(if is_selected {
                        pal.accent
                    } else {
                        pal.stage_border
                    })
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        cb(msg_click.clone(), window, cx);
                    })
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if m.mine {
                                        pal.accent_fg
                                    } else {
                                        pal.stage_text
                                    })
                                    .truncate()
                                    .child(sender),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.stage_muted)
                                    .whitespace_nowrap()
                                    .child(time),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .text_color(pal.stage_text)
                            .child(preview_txt),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.stage_muted)
                            .child(t(lang, "Nhấn để trả lời", "Click to reply")),
                    ),
            );
        }
    }

    div()
        .id("mv-replies-panel")
        .w(px(REPLIES_PANEL_WIDTH_PX))
        .h_full()
        .flex_shrink_0()
        .bg(pal.stage_glass)
        .border_l_1()
        .border_color(pal.stage_border)
        .flex()
        .flex_col()
        .child(header)
        .child(list)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::collect_related_replies;
    use zalo_domain::i18n::Lang;
    use zalo_domain::model as domain;
    use zaly_state::LightboxItem;

    #[test]
    fn collects_direct_and_transitive_replies_in_chronological_order() {
        let item = LightboxItem {
            msg_id: "m_photo".into(),
            cli_id: "c_photo".into(),
            ..Default::default()
        };
        let unrelated = domain::Message {
            id: "m_other".into(),
            text: "Unrelated".into(),
            ..Default::default()
        };
        let direct = domain::Message {
            id: "m_r1".into(),
            cli_id: "c_r1".into(),
            text: "Nice shot!".into(),
            quote: Some(domain::QuoteMeta {
                msg_id: "m_photo".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let transitive = domain::Message {
            id: "m_r2".into(),
            cli_id: "c_r2".into(),
            text: "Thanks!".into(),
            quote: Some(domain::QuoteMeta {
                cli_id: "c_r1".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let list = collect_related_replies(&item, &[unrelated, direct, transitive], Lang::En);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "m_r1");
        assert_eq!(list[1].id, "m_r2");
    }
}
