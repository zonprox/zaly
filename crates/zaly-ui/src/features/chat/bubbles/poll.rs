//! Group poll card bubble with inline voting, voter avatars, and detail modal trigger.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, MouseButton, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{person_needs_profile_fetch, resolve_person_identity};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::meta::poll_creator_of;

pub(super) fn render_poll_bubble(
    initial: domain::PollInfo,
    msg: &domain::Message,
    bubble_max_w: f32,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let reg = AppRegistry::cloned(cx);
    let pid = initial.poll_id;
    if pid > 0 {
        let should_fetch = reg.chat.update(cx, |c, _| c.poll_fetched_once.insert(pid));
        if should_fetch {
            actions::productivity::poll_refresh_cache(pid, cx);
        }
    }

    let cur = reg
        .chat
        .read(cx)
        .poll_cache
        .get(&pid)
        .cloned()
        .unwrap_or(initial);
    let total = cur
        .total_votes
        .max(cur.options.iter().map(|o| o.votes).sum::<i64>());
    let creator = poll_creator_of(&msg.raw);
    let empty_extra: HashMap<String, domain::UserMini> = HashMap::new();

    // Auto batch-resolve poll voters missing name/avatar (runs once per UID).
    {
        let mut missing_voters = Vec::new();
        for opt in &cur.options {
            for vuid in opt.voters.iter().take(4) {
                let (vn, vav) = resolve_person_identity(&reg, vuid, "", &empty_extra, cx);
                if person_needs_profile_fetch(vuid, &vn, &vav)
                    && reg
                        .chat
                        .update(cx, |c, _| c.poll_voter_fetched.insert(vuid.clone()))
                {
                    missing_voters.push(vuid.clone());
                }
            }
        }
        if !missing_voters.is_empty() {
            actions::social::resolve_voter_profiles(missing_voters, cx);
        }
    }

    let modal_state = domain::PollModalState {
        poll: cur.clone(),
        msg: msg.clone(),
        creator,
    };
    let modal_for_card = modal_state.clone();
    let modal_for_btn = modal_state;

    let mut head = div().flex().items_center().flex_wrap().gap(px(6.0)).child(
        div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .text_size(pal.fs(11.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if cur.closed { pal.muted } else { pal.accent_fg })
            .child(icon(
                IconKind::Poll,
                12.5,
                if cur.closed { pal.muted } else { pal.accent_fg },
            ))
            .child(if cur.closed {
                t(lang, "Bình chọn đã khoá", "Poll closed")
            } else {
                t(lang, "Bình chọn nhóm", "Group poll")
            }),
    );
    if cur.allow_multi {
        head = head.child(
            div()
                .px(px(6.0))
                .py(px(1.5))
                .rounded_full()
                .bg(pal.surface2)
                .text_size(pal.fs(10.0))
                .text_color(pal.muted)
                .child(t(lang, "Chọn nhiều", "Multiple choice")),
        );
    }
    if cur.is_anonymous {
        head = head.child(
            div()
                .px(px(6.0))
                .py(px(1.5))
                .rounded_full()
                .bg(pal.surface2)
                .text_size(pal.fs(10.0))
                .text_color(pal.muted)
                .child(t(lang, "Ẩn danh", "Anonymous")),
        );
    }

    let mut opts_col = div().flex().flex_col().gap(px(5.0));
    for opt in &cur.options {
        let oid = opt.id;
        let voted = opt.voted;
        let pct = if total > 0 {
            ((opt.votes * 100) / total).clamp(0, 100) as f32
        } else {
            0.0
        };
        let cur_snapshot = cur.clone();
        let can_vote = !cur.closed && cur.poll_id > 0;

        let mut voters_row = div().flex().items_center().flex_shrink_0().pl(px(2.0));
        if !cur.is_anonymous && !opt.voters.is_empty() {
            for (ai, vuid) in opt.voters.iter().take(3).enumerate() {
                let (vname, vav) = resolve_person_identity(&reg, vuid, "", &empty_extra, cx);
                voters_row = voters_row.child(
                    div()
                        .when(ai > 0, |el| el.ml(px(-5.0)))
                        .rounded_full()
                        .border_1()
                        .border_color(if voted {
                            pal.accent_border_strong()
                        } else {
                            pal.surface2
                        })
                        .child(render_avatar(&vav, &vname, 17.0, false, pal, cx)),
                );
            }
        }

        let bar_w = (290.0 * (pct / 100.0)).clamp(0.0, 290.0);

        opts_col = opts_col.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "poll-{pid}-opt-{oid}"
                ))))
                .relative()
                .w_full()
                .overflow_hidden()
                .px(px(9.0))
                .py(px(7.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(if voted { pal.accent2 } else { pal.border })
                .when(can_vote, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.border_color(pal.accent2))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let mut ids: Vec<i64> = cur_snapshot
                                .options
                                .iter()
                                .filter(|o| o.voted)
                                .map(|o| o.id)
                                .collect();
                            if cur_snapshot.allow_multi {
                                if let Some(pos) = ids.iter().position(|x| *x == oid) {
                                    ids.remove(pos);
                                } else {
                                    ids.push(oid);
                                }
                            } else {
                                ids.clear();
                                if !voted {
                                    ids.push(oid);
                                }
                            }
                            actions::productivity::poll_vote_now(pid, ids, cx);
                        })
                })
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(bar_w))
                        .bg(if voted {
                            pal.accent_soft
                        } else {
                            pal.neutral_tint(0.05, 0.05)
                        }),
                )
                .child(
                    div()
                        .relative()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .size(px(16.0))
                                .rounded_full()
                                .bg(if voted {
                                    pal.accent
                                } else {
                                    gpui::transparent_black()
                                })
                                .border_1()
                                .border_color(if voted { pal.accent } else { pal.border_strong })
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .when(voted, |el| {
                                    el.child(icon(IconKind::Check, 10.0, pal.accent_ink))
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(pal.fs(12.0))
                                .font_weight(if voted {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(pal.text)
                                .child(opt.content.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .flex_shrink_0()
                                .child(voters_row)
                                .child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if voted { pal.accent_fg } else { pal.muted })
                                        .child(opt.votes.to_string()),
                                ),
                        ),
                ),
        );
    }

    let vote_summary = if lang.is_en() {
        if total == 1 {
            "1 vote".to_string()
        } else {
            format!("{total} votes")
        }
    } else {
        format!("{total} lượt bình chọn")
    };

    let has_voted = cur.options.iter().any(|o| o.voted);

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "poll-card-{pid}-{}",
            msg.ts
        ))))
        .w(px(330.0f32.min(bubble_max_w)))
        .max_w_full()
        .p(px(12.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border_strong)
        .shadow_sm()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            actions::productivity::open_poll_detail(modal_for_card.clone(), cx);
        })
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(head)
        .child(
            div()
                .text_size(pal.fs(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .child(cur.question.clone()),
        )
        .child(opts_col)
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pt(px(4.0))
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .child(vote_summary),
                )
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "poll-det-{pid}-{}",
                            msg.ts
                        ))))
                        .px(px(10.0))
                        .py(px(4.5))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::productivity::open_poll_detail(modal_for_btn.clone(), cx);
                        })
                        .child(if has_voted && !cur.closed {
                            t(lang, "Đổi lựa chọn", "Change vote")
                        } else {
                            t(lang, "Xem chi tiết", "View details")
                        }),
                ),
        )
        .into_any_element()
}
