//! Quoted message block rendered inside reply bubbles.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, MouseButton, SharedString, div, px};
use zalo_content::text::links::extract_first_url;
use zalo_content::text::quote::QuoteInfo;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, MsgPreviewModalState, actions};

use crate::design::format::{hash_text_seed, looks_unresolved_uid_name};
use crate::design::media_bridge::render_inline_preview_text;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::meta::prefer_alias_for_uid;

pub(super) fn render_quote_block(
    q: QuoteInfo,
    msg: &domain::Message,
    max_quote_w: f32,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let reg = AppRegistry::cloned(cx);
    let owner_display = resolve_quote_owner_name(&reg, &q, msg, lang, cx);
    let owner_for_click = owner_display.clone();
    let preview: String = if q.msg.trim().is_empty() {
        t(lang, "[Tin nhắn]", "[Message]").to_string()
    } else {
        q.msg.chars().take(120).collect()
    };
    let seed = hash_text_seed(&format!("{}-{}-{}", q.msg_id, q.cli_id, q.ts));
    let q_msg_id = q.msg_id;
    let q_cli_id = q.cli_id;
    let q_msg = q.msg;
    let q_ts = q.ts;

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "quote-{seed:x}"
        ))))
        .w_full()
        .max_w(px(max_quote_w))
        .min_w(px(0.0))
        .overflow_hidden()
        .mb(px(6.0))
        .pl(px(8.0))
        .pr(px(8.0))
        .py(px(5.0))
        .rounded(px(Radius::SM))
        .bg(if pal.is_dark {
            pal.black_alpha(0.24)
        } else {
            pal.neutral_tint(0.0, 0.05)
        })
        .border_l_2()
        .border_color(pal.accent)
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if pal.is_dark {
                pal.black_alpha(0.36)
            } else {
                pal.neutral_tint(0.0, 0.09)
            })
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if q_ts > 0 || !q_msg_id.is_empty() || !q_cli_id.is_empty() {
                actions::chat_search::jump_to_msg(q_ts, q_msg_id.clone(), q_cli_id.clone(), cx);
            } else {
                let fb = MsgPreviewModalState {
                    title: t(lang, "Tin nhắn được trả lời", "Replied message").to_string(),
                    sender: owner_for_click.clone(),
                    body: q_msg.clone(),
                    url: extract_first_url(&q_msg).unwrap_or_default(),
                    ts: q_ts,
                    hint: t(
                        lang,
                        "Tin gốc nằm ngoài lịch sử đang mở",
                        "Original message is outside loaded history",
                    )
                    .to_string(),
                    restore_item: None,
                };
                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::MsgPreview(Box::new(fb)));
                    cx.notify();
                });
            }
        })
        .flex()
        .flex_col()
        .gap(px(1.5))
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.accent_fg)
                .truncate()
                .child(owner_display),
        )
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .overflow_hidden()
                .flex()
                .items_center()
                .child(render_inline_preview_text(
                    &preview,
                    12.0,
                    pal.muted,
                    FontWeight::NORMAL,
                    pal,
                    cx,
                )),
        )
        .into_any_element()
}

/// Pure helper for quote owner name resolution prioritizing `aliases` over raw `q.owner`.
pub fn resolve_quote_owner_prefer_alias(
    owner: &str,
    owner_id: &str,
    my_uid: &str,
    my_name: &str,
    aliases: &HashMap<String, String>,
) -> Option<String> {
    let oid = owner_id.trim();
    let my_t = my_uid.trim();
    if !oid.is_empty() && oid == my_t {
        let me = my_name.trim();
        if !me.is_empty() {
            return Some(me.to_string());
        }
        return None;
    }
    if let Some(alias) = prefer_alias_for_uid(oid, aliases) {
        return Some(alias);
    }
    let owner_t = owner.trim();
    let unresolved =
        owner_t.is_empty() || (!oid.is_empty() && looks_unresolved_uid_name(owner_t, oid));
    if !unresolved {
        return Some(owner_t.to_string());
    }
    None
}

pub fn resolve_quote_owner_name(
    reg: &AppRegistry,
    q: &QuoteInfo,
    m: &domain::Message,
    lang: Lang,
    cx: &App,
) -> String {
    let owner = q.owner.trim();
    let oid = q.owner_id.trim();
    let sess = reg.session.read(cx);
    let my_uid = sess.my_uid.trim();
    if let Some(resolved) = resolve_quote_owner_prefer_alias(
        owner,
        oid,
        my_uid,
        &sess.me.name,
        &reg.social.read(cx).aliases,
    ) {
        return resolved;
    }
    if !oid.is_empty() && oid == my_uid {
        return t(lang, "Bạn", "You").to_string();
    }
    if !oid.is_empty() {
        if let Some(gm) = reg.info.read(cx).group_member_index.resolve(oid, "") {
            let n = gm.name.trim();
            if !n.is_empty() && !looks_unresolved_uid_name(n, oid) {
                return n.to_string();
            }
        }
        if let Some(mini) = reg.cached_user_mini(oid) {
            let n = mini.name.trim();
            if !n.is_empty() && !looks_unresolved_uid_name(n, oid) {
                return n.to_string();
            }
        }
        if let Some(f) = reg.social.read(cx).friends.iter().find(|f| f.uid == oid) {
            let n = f.name.trim();
            if !n.is_empty() && !looks_unresolved_uid_name(n, oid) {
                return n.to_string();
            }
        }
        if let Some(th) = reg
            .conversation
            .read(cx)
            .threads
            .iter()
            .find(|t| t.id == oid)
        {
            let n = th.name.trim();
            if !n.is_empty() && !looks_unresolved_uid_name(n, oid) {
                return n.to_string();
            }
        }
        if let Some(found) = reg.chat.read(cx).messages.iter().find(|msg| {
            msg.sender_uid.trim() == oid
                && !msg.sender.trim().is_empty()
                && !looks_unresolved_uid_name(&msg.sender, oid)
        }) {
            return found.sender.trim().to_string();
        }
    }
    if !owner.is_empty() {
        return owner.to_string();
    }
    let _ = m;
    t(lang, "Tin nhắn gốc", "Quoted message").to_string()
}
