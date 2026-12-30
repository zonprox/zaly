//! Message detail modal (Seen / Delivered / Not seen receipt breakdown).

use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, div, px};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry};

use crate::design::format::{full_datetime, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::modal_frame::{modal_backdrop, modal_header};
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::Radius;

struct ReceiptGroupProps<'a> {
    prefix: &'static str,
    kind: IconKind,
    title: String,
    empty_msg: &'static str,
    list: &'a [domain::MsgStatusEntry],
    pal: Palette,
}

pub(crate) fn msg_preview_summary(m: &domain::Message) -> String {
    if zalo_content::text::is_e2ee_message(&m.kind, &m.text, &m.raw) {
        return zalo_content::text::E2EE_PLACEHOLDER_VI.to_string();
    }
    let clean = m.text.trim();
    if !clean.is_empty() {
        return clean.chars().take(160).collect();
    }
    match m.kind.as_str() {
        "chat.undo" => "Tin nhắn đã được thu hồi".to_string(),
        "chat.photo" => "[Ảnh]".to_string(),
        "chat.gif" => "[GIF]".to_string(),
        "chat.video" | "chat.video.msg" => "[Video]".to_string(),
        "chat.sticker" => "[Sticker]".to_string(),
        "share.file" | "chat.file" => m
            .attachment
            .as_ref()
            .map(|a| a.title.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(120).collect())
            .unwrap_or_else(|| "[Tệp]".to_string()),
        "chat.voice" | "chat.voice.msg" => "[Tin nhắn thoại]".to_string(),
        "chat.location" | "chat.location.new" => "[Vị trí]".to_string(),
        _ => m
            .attachment
            .as_ref()
            .map(|a| a.title.trim())
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(120).collect())
            .unwrap_or_else(|| "[Tin nhắn]".to_string()),
    }
}

fn classify_msg_receipts(
    m: &domain::Message,
    entries: &[domain::MsgStatusEntry],
    my_uid: &str,
    peer_name: &str,
    peer_avatar: &str,
    is_group: bool,
    group_members: &[domain::GroupMember],
) -> domain::MsgReceiptReport {
    let msg_num = m.id.trim().parse::<i64>().unwrap_or(0);
    let member_map: HashMap<&str, &domain::GroupMember> = group_members
        .iter()
        .filter(|gm| !gm.uid.is_empty())
        .map(|gm| (gm.uid.as_str(), gm))
        .collect();
    let sender_uid = m.sender_uid.trim();
    let sender_name = m.sender.trim();
    let is_excluded = |uid: &str, name: &str| -> bool {
        if uid.is_empty() || uid == "0" {
            return true;
        }
        if !my_uid.is_empty() && uid == my_uid {
            return true;
        }
        if !m.mine {
            if !sender_uid.is_empty() && uid == sender_uid {
                return true;
            }
            if sender_uid.is_empty()
                && !sender_name.is_empty()
                && !name.is_empty()
                && name == sender_name
            {
                return true;
            }
        }
        false
    };

    let mut seen = Vec::new();
    let mut delivered = Vec::new();
    let mut accounted: HashSet<String> = HashSet::new();
    for e in entries {
        let mut item = e.clone();
        if let Some(gm) = member_map.get(item.uid.as_str()) {
            if item.name.trim().is_empty() && !gm.name.trim().is_empty() {
                item.name = gm.name.clone();
            }
            if item.avatar.trim().is_empty() && !gm.avatar.trim().is_empty() {
                item.avatar = gm.avatar.clone();
            }
        }
        if is_excluded(&item.uid, item.name.trim()) {
            continue;
        }
        if item.name.trim().is_empty() && !is_group && !peer_name.trim().is_empty() {
            item.name = peer_name.to_string();
        }
        if item.avatar.trim().is_empty() && !is_group && !peer_avatar.trim().is_empty() {
            item.avatar = peer_avatar.to_string();
        }
        if item.name.trim().is_empty() {
            item.name = "Member".to_string();
        }
        if msg_num > 0 && item.seen_msg_id > 0 && msg_num <= item.seen_msg_id {
            accounted.insert(item.uid.clone());
            seen.push(item);
        } else if msg_num > 0 && item.deliver_msg_id > 0 && msg_num <= item.deliver_msg_id {
            accounted.insert(item.uid.clone());
            delivered.push(item);
        }
    }

    let mut unseen = Vec::new();
    if is_group {
        for gm in group_members {
            if accounted.contains(&gm.uid) || is_excluded(&gm.uid, gm.name.trim()) {
                continue;
            }
            unseen.push(domain::MsgStatusEntry {
                uid: gm.uid.clone(),
                name: if gm.name.trim().is_empty() {
                    "Member".to_string()
                } else {
                    gm.name.clone()
                },
                avatar: gm.avatar.clone(),
                seen_msg_id: 0,
                deliver_msg_id: 0,
                updated_ts: 0,
            });
        }
    }

    let overall = if m.failed {
        domain::ReceiptOverall::Failed
    } else if m.pending {
        domain::ReceiptOverall::Pending
    } else if !seen.is_empty() || m.seen {
        domain::ReceiptOverall::Seen
    } else if !delivered.is_empty() || m.delivered || !m.mine {
        domain::ReceiptOverall::Delivered
    } else {
        domain::ReceiptOverall::Sent
    };
    domain::MsgReceiptReport {
        overall,
        seen,
        delivered,
        unseen,
    }
}

fn render_receipt_group(props: ReceiptGroupProps<'_>, cx: &mut App) -> AnyElement {
    let ReceiptGroupProps {
        prefix,
        kind,
        title,
        empty_msg,
        list,
        pal,
    } = props;
    let reg = AppRegistry::cloned(cx);
    let mut sec = div().flex().flex_col().gap(px(8.0)).child(
        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(icon(kind, 14.0, pal.muted))
            .child(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text2)
                    .child(title),
            ),
    );

    if list.is_empty() {
        sec = sec.child(
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(empty_msg),
        );
    } else {
        let mut grid = div().flex().flex_wrap().gap(px(6.0));
        for (i, u) in list.iter().enumerate() {
            let ov_u = reg.overlay.clone();
            let person = domain::GroupMember {
                uid: u.uid.clone(),
                global: String::new(),
                name: u.name.clone(),
                avatar: u.avatar.clone(),
                admin: false,
            };
            grid = grid.child(
                div()
                    .id(SharedString::from(format!("md-{prefix}-{i}")))
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        ov_u.update(cx, |o, cx| {
                            o.open_modal(ActiveModal::PersonCard(person.clone()));
                            cx.notify();
                        });
                    })
                    .child(render_avatar(&u.avatar, &u.name, 24.0, false, pal, cx))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.text)
                            .max_w(px(140.0))
                            .truncate()
                            .child(u.name.clone()),
                    ),
            );
        }
        sec = sec.child(grid);
    }
    sec.into_any_element()
}

pub fn render_message_detail(cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let offset = local_offset_for(Some(cx));
    let (lang, pal, det, m, is_group, is_cloud, sender_name, sender_avatar, report) = {
        let ov = reg.overlay.read(cx);
        let det = match &ov.active_modal {
            Some(ActiveModal::MsgDetail(d)) => d.clone(),
            _ => return None,
        };
        let m = reg.chat.read(cx).messages.get(det.idx)?.clone();
        let conv = reg.conversation.read(cx);
        let thread = conv.active_thread().cloned();
        let peer_name = thread.as_ref().map(|t| t.name.clone()).unwrap_or_default();
        let peer_avatar = thread
            .as_ref()
            .map(|t| t.avatar.clone())
            .unwrap_or_default();
        let is_group = thread.as_ref().is_some_and(|t| t.group);
        let is_cloud = thread.as_ref().is_some_and(|t| t.cloud);
        let info = reg.info.read(cx);
        let group_members =
            if is_group && conv.active.as_deref() == Some(info.group_info.id.as_str()) {
                info.group_info.members.clone()
            } else {
                Vec::new()
            };
        let sess = reg.session.read(cx);
        let lang = reg.lang(cx);
        let report = classify_msg_receipts(
            &m,
            &det.entries,
            &sess.my_uid,
            &peer_name,
            &peer_avatar,
            is_group,
            &group_members,
        );
        let sender_name = if m.mine {
            let you = t(lang, "Bạn", "You");
            if sess.me.name.is_empty() {
                you.to_string()
            } else {
                format!("{} ({you})", sess.me.name)
            }
        } else if !m.sender.is_empty() {
            m.sender.clone()
        } else if !peer_name.is_empty() {
            peer_name
        } else {
            t(lang, "Đối phương", "Recipient").to_string()
        };
        let sender_avatar = if m.mine {
            sess.me.avatar.clone()
        } else if is_group {
            group_members
                .iter()
                .find(|gm| {
                    (!m.sender_uid.is_empty() && gm.uid == m.sender_uid)
                        || (!m.sender.is_empty() && gm.name == m.sender)
                })
                .map(|gm| gm.avatar.clone())
                .unwrap_or_default()
        } else {
            peer_avatar
        };
        (
            lang,
            palette_of(reg.settings.read(cx)),
            det,
            m,
            is_group,
            is_cloud,
            sender_name,
            sender_avatar,
            report,
        )
    };

    let preview = msg_preview_summary(&m);
    let sent_at = full_datetime(m.ts, offset);
    let (badge_bg, badge_fg, overall_label) = match report.overall {
        domain::ReceiptOverall::Seen => {
            (pal.green_alpha(0.16), pal.green, t(lang, "Đã xem", "Seen"))
        }
        domain::ReceiptOverall::Delivered => (
            pal.accent_soft,
            pal.accent_fg,
            t(lang, "Đã nhận", "Delivered"),
        ),
        domain::ReceiptOverall::Failed => (
            pal.danger_alpha(0.16),
            pal.danger_fg,
            t(lang, "Gửi thất bại", "Failed to send"),
        ),
        domain::ReceiptOverall::Pending => (
            pal.amber_alpha(0.16),
            pal.amber,
            t(lang, "Đang gửi…", "Sending…"),
        ),
        domain::ReceiptOverall::Sent => (pal.surface3, pal.text2, t(lang, "Đã gửi", "Sent")),
    };

    let mut body = div()
        .id("md-body-scroll")
        .max_h(px(460.0))
        .overflow_y_scroll()
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .p(px(12.0))
                .rounded(px(Radius::LG))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .child(render_avatar(
                            &sender_avatar,
                            &sender_name,
                            32.0,
                            false,
                            pal,
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(pal.fs(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(sender_name),
                                )
                                .child(
                                    div()
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.muted)
                                        .child(sent_at),
                                ),
                        )
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded_full()
                                .bg(badge_bg)
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(badge_fg)
                                .child(overall_label.to_string()),
                        ),
                )
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .text_color(pal.text2)
                        .child(preview),
                ),
        );

    if det.loading {
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(icon(IconKind::Sync, 14.0, pal.accent_fg))
                .child(t(lang, "Đang cập nhật trạng thái…", "Updating status…")),
        );
    } else if det.error.is_some() {
        body = body.child(
            div()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(Radius::SM))
                .bg(pal.amber_alpha(0.14))
                .text_size(pal.fs(12.0))
                .text_color(pal.amber)
                .child(t(
                    lang,
                    "Chưa thể cập nhật trạng thái lúc này",
                    "Unable to update status right now",
                )),
        );
    }

    if (m.mine || is_group) && !is_cloud {
        body = body
            .child(render_receipt_group(
                ReceiptGroupProps {
                    prefix: "seen",
                    kind: IconKind::CheckDouble,
                    title: format!("{} ({})", t(lang, "Đã xem", "Seen"), report.seen.len()),
                    empty_msg: t(
                        lang,
                        "Chưa có ai xem tin nhắn này",
                        "No one has seen this message yet",
                    ),
                    list: &report.seen,
                    pal,
                },
                cx,
            ))
            .child(render_receipt_group(
                ReceiptGroupProps {
                    prefix: "deliv",
                    kind: IconKind::Check,
                    title: format!(
                        "{} ({})",
                        t(lang, "Đã nhận", "Delivered"),
                        report.delivered.len()
                    ),
                    empty_msg: t(
                        lang,
                        "Không có người nhận đang chờ xem",
                        "No recipients waiting to view",
                    ),
                    list: &report.delivered,
                    pal,
                },
                cx,
            ));

        if is_group && !report.unseen.is_empty() {
            body = body.child(render_receipt_group(
                ReceiptGroupProps {
                    prefix: "unseen",
                    kind: IconKind::Clock,
                    title: format!(
                        "{} ({})",
                        t(lang, "Chưa xem", "Not seen"),
                        report.unseen.len()
                    ),
                    empty_msg: "",
                    list: &report.unseen,
                    pal,
                },
                cx,
            ));
        }
    } else if is_cloud {
        body = body.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
            lang,
            "My Documents — tin nhắn đồng bộ riêng trên các thiết bị của bạn.",
            "My Documents — messages synced privately across your devices.",
        )));
    }

    let ov_hd = reg.overlay.clone();
    let ov_bg = reg.overlay.clone();
    let card = div()
        .w(px(460.0))
        .max_w(px(460.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(modal_header(
            t(lang, "Thông tin tin nhắn", "Message details"),
            pal,
            move |_, cx| {
                ov_hd.update(cx, |o, cx| {
                    o.close_modal();
                    cx.notify();
                });
            },
        ))
        .child(body);

    Some(modal_backdrop(
        "msg-detail-backdrop",
        pal,
        move |_, cx| {
            ov_bg.update(cx, |o, cx| {
                o.close_modal();
                cx.notify();
            });
        },
        card,
    ))
}
