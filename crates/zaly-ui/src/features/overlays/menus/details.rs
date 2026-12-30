//! Reaction detail modal with per-reaction filter tabs and async profile resolution.

use std::collections::HashMap;
use std::time::Instant;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Global, SharedString, div, px};
use zalo_content::reaction::{
    norm_icon, reaction_groups, reaction_people_with_lang, reaction_total,
};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::format::{
    looks_unresolved_uid_name, person_needs_profile_fetch, resolve_person_identity,
};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::modal_frame::{modal_backdrop, modal_header};
use crate::design::theme::palette_of;
use crate::design::tokens::Radius;
use crate::features::chat::reaction::render_reaction_glyph;

type ReactionCount = (String, usize);
type ReactionPersonRow = (String, String, String, Vec<ReactionCount>);

const MAX_REACT_PROFILE_BATCH: usize = 64;
const MAX_ATTEMPTED_UIDS_TRACKED: usize = 1024;
const REACT_PROFILE_RETRY_SECS: u64 = 15;

#[derive(Default)]
struct ReactProfileAttemptedGlobal {
    session_gen: u64,
    thread_id: String,
    msg_key: String,
    batch_seq: u64,
    attempted_uids: HashMap<String, Instant>,
}

impl Global for ReactProfileAttemptedGlobal {}

fn plan_reaction_profile_batch(
    g: &mut ReactProfileAttemptedGlobal,
    session_gen: u64,
    thread_id: &str,
    msg_key: &str,
    missing_uids: Vec<String>,
) -> Vec<String> {
    if g.session_gen != session_gen || g.thread_id != thread_id || g.msg_key != msg_key {
        g.session_gen = session_gen;
        g.thread_id = thread_id.to_string();
        g.msg_key = msg_key.to_string();
        g.attempted_uids.clear();
    }
    let now = Instant::now();
    let mut sorted: Vec<String> = missing_uids
        .into_iter()
        .filter(|u| {
            g.attempted_uids
                .get(u)
                .map(|ts| now.duration_since(*ts).as_secs() >= REACT_PROFILE_RETRY_SECS)
                .unwrap_or(true)
        })
        .collect();
    sorted.sort();
    sorted.dedup();

    let mut out = Vec::with_capacity(sorted.len().min(MAX_REACT_PROFILE_BATCH));
    for u in sorted {
        let already_tracked = g.attempted_uids.contains_key(&u);
        if !already_tracked && g.attempted_uids.len() >= MAX_ATTEMPTED_UIDS_TRACKED {
            continue;
        }
        g.attempted_uids.insert(u.clone(), now);
        out.push(u);
        if out.len() >= MAX_REACT_PROFILE_BATCH {
            break;
        }
    }
    out
}

pub fn render_reaction_detail(cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::cloned(cx);
    let (
        session_gen,
        lang,
        pal,
        idx,
        active_id,
        msg_key,
        groups,
        people,
        total,
        missing_uids,
        filter_code,
    ) = {
        let ov = reg.overlay.read(cx);
        let idx = match ov.active_modal {
            Some(ActiveModal::ReactDetail(idx)) => idx,
            _ => return None,
        };
        let m = reg.chat.read(cx).messages.get(idx)?.clone();
        let conv = reg.conversation.read(cx);
        let active_id = conv.active.clone();
        let (peer_name, is_group) = conv
            .active_thread()
            .map(|th| (th.name.clone(), th.group))
            .unwrap_or_default();
        let sess = reg.session.read(cx);
        let my_uid = sess.effective_uid().to_string();
        let session_gen = sess.session_gen;
        let msg_key = if !m.id.is_empty() {
            m.id.clone()
        } else if !m.cli_id.is_empty() {
            m.cli_id.clone()
        } else {
            m.ts.to_string()
        };
        let lang = reg.lang(cx);
        let groups = reaction_groups(&m);
        let raw_people = reaction_people_with_lang(&m, &my_uid, &peer_name, is_group, lang);
        let total = reaction_total(&m);
        let extra_map = &ov.react_profiles;
        let filter_code = ov
            .react_filter
            .as_ref()
            .filter(|(i, _)| *i == idx)
            .map(|(_, code)| code.clone())
            .unwrap_or_default();
        let mut missing_uids = Vec::new();
        let people: Vec<ReactionPersonRow> = raw_people
            .into_iter()
            .map(|p| {
                let (mut name, avatar) =
                    resolve_person_identity(&reg, &p.uid, &p.name, extra_map, cx);
                if !my_uid.is_empty() && p.uid == my_uid {
                    let you_lbl = t(lang, "Bạn", "You");
                    if name.is_empty() || looks_unresolved_uid_name(&name, &p.uid) {
                        name = you_lbl.to_string();
                    } else if name != you_lbl && !name.contains(&format!("({you_lbl})")) {
                        name = format!("{name} ({you_lbl})");
                    }
                } else {
                    if person_needs_profile_fetch(&p.uid, &name, &avatar) {
                        missing_uids.push(p.uid.clone());
                    }
                    if name.trim().is_empty() || looks_unresolved_uid_name(&name, &p.uid) {
                        name = t(lang, "Thành viên", "Member").to_string();
                    }
                }
                (p.uid, name, avatar, p.counts)
            })
            .collect();
        (
            session_gen,
            lang,
            palette_of(reg.settings.read(cx)),
            idx,
            active_id,
            msg_key,
            groups,
            people,
            total,
            missing_uids,
            filter_code,
        )
    };

    if !missing_uids.is_empty() {
        let tid = active_id.as_deref().unwrap_or("");
        let (batch, batch_seq): (Vec<String>, u64) = {
            let g = cx.default_global::<ReactProfileAttemptedGlobal>();
            let batch = plan_reaction_profile_batch(g, session_gen, tid, &msg_key, missing_uids);
            if !batch.is_empty() {
                g.batch_seq = g.batch_seq.wrapping_add(1);
            }
            (batch, g.batch_seq)
        };
        if !batch.is_empty() {
            let fetch_key = format!("{tid}:{session_gen}:{msg_key}:{batch_seq}");
            actions::reaction::load_reaction_profiles(fetch_key, batch, cx);
        }
    }

    let filtered_people: Vec<ReactionPersonRow> = if filter_code.is_empty() {
        people
    } else {
        people
            .into_iter()
            .filter_map(|(u, n, av, counts)| {
                let matched: Vec<ReactionCount> = counts
                    .into_iter()
                    .filter(|(c, _)| norm_icon(c) == norm_icon(&filter_code))
                    .collect();
                if matched.is_empty() {
                    None
                } else {
                    Some((u, n, av, matched))
                }
            })
            .collect()
    };

    let mut body = div().flex().flex_col().gap(px(12.0)).p(px(14.0));

    if groups.is_empty() {
        body = body.child(
            div()
                .py(px(28.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .child(icon(IconKind::Smile, 26.0, pal.muted))
                .child(div().text_size(pal.fs(13.0)).text_color(pal.muted).child(t(
                    lang,
                    "Chưa có cảm xúc",
                    "No reactions yet",
                ))),
        );
    } else {
        let ov_all = reg.overlay.clone();
        let all_on = filter_code.is_empty();
        let mut tabs = div().flex().flex_wrap().items_center().gap(px(6.0)).child(
            div()
                .id("rd-tab-all")
                .px(px(10.0))
                .py(px(5.0))
                .rounded_full()
                .bg(if all_on {
                    pal.accent_soft
                } else {
                    pal.surface2
                })
                .border_1()
                .border_color(if all_on { pal.accent } else { pal.border })
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if all_on { pal.accent_fg } else { pal.text2 })
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    ov_all.update(cx, |o, cx| {
                        o.react_filter = Some((idx, String::new()));
                        cx.notify();
                    });
                })
                .child(format!("{} ({total})", t(lang, "Tất cả", "All"))),
        );

        for (gi, g) in groups.iter().enumerate() {
            let on = !filter_code.is_empty() && norm_icon(&filter_code) == norm_icon(&g.icon);
            let g_code = g.icon.clone();
            let ov_g = reg.overlay.clone();
            tabs = tabs.child(
                div()
                    .id(SharedString::from(format!("rd-tab-{gi}")))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(if on { pal.accent_soft } else { pal.surface2 })
                    .border_1()
                    .border_color(if on { pal.accent } else { pal.border })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        ov_g.update(cx, |o, cx| {
                            o.react_filter = Some((idx, g_code.clone()));
                            cx.notify();
                        });
                    })
                    .child(render_reaction_glyph(&g.icon, 18.0, cx))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if on { pal.accent_fg } else { pal.text2 })
                            .child(g.count.to_string()),
                    ),
            );
        }

        let mut list = div()
            .id("rd-people-scroll")
            .max_h(px(320.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.0));

        for (pi, (p_uid, p_name, p_avatar, p_counts)) in filtered_people.iter().enumerate() {
            let mut icons_row = div().flex().items_center().gap(px(6.0));
            for (code, cnt) in p_counts {
                let mut pill = div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(render_reaction_glyph(code, 18.0, cx));
                if *cnt > 1 {
                    pill = pill.child(
                        div()
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.muted)
                            .child(format!("×{cnt}")),
                    );
                }
                icons_row = icons_row.child(pill);
            }

            let ov_p = reg.overlay.clone();
            let uid_c = p_uid.clone();
            let name_c = p_name.clone();
            let av_c = p_avatar.clone();
            list = list.child(
                div()
                    .id(SharedString::from(format!("rd-person-{pi}")))
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(Radius::SM))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if !uid_c.is_empty() && uid_c != "0" {
                            ov_p.update(cx, |o, cx| {
                                o.close_modal();
                                cx.notify();
                            });
                            actions::social::open_person_card(
                                domain::GroupMember {
                                    uid: uid_c.clone(),
                                    name: name_c.clone(),
                                    avatar: av_c.clone(),
                                    ..Default::default()
                                },
                                cx,
                            );
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .min_w(px(0.0))
                            .flex_1()
                            .child(render_avatar(p_avatar, p_name, 30.0, false, pal, cx))
                            .child(
                                div()
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(p_name.clone()),
                            ),
                    )
                    .child(icons_row),
            );
        }

        body = body.child(tabs).child(list);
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
            t(lang, "Cảm xúc", "Reactions"),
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
        "react-detail-backdrop",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaction_profile_batch_stops_at_cap_and_resets_only_on_message_or_session_change() {
        let mut g = ReactProfileAttemptedGlobal::default();
        let many_uids: Vec<String> = (0..(MAX_ATTEMPTED_UIDS_TRACKED + 200))
            .map(|i| format!("u-{i:04}"))
            .collect();

        let mut total_dispatched = 0usize;
        for _ in 0..32 {
            let batch = plan_reaction_profile_batch(&mut g, 1, "t1", "m1", many_uids.clone());
            if batch.is_empty() {
                break;
            }
            total_dispatched += batch.len();
        }
        assert_eq!(total_dispatched, MAX_ATTEMPTED_UIDS_TRACKED);
        assert!(
            plan_reaction_profile_batch(&mut g, 1, "t1", "m1", many_uids.clone()).is_empty(),
            "same message must stop dispatching once cap is reached"
        );

        let next_msg = plan_reaction_profile_batch(&mut g, 1, "t1", "m2", many_uids.clone());
        assert_eq!(next_msg.len(), MAX_REACT_PROFILE_BATCH);

        let next_sess = plan_reaction_profile_batch(&mut g, 2, "t1", "m2", many_uids);
        assert_eq!(next_sess.len(), MAX_REACT_PROFILE_BATCH);
    }
}
