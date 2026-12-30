//! Poll detail modal (`PollDetailModal`: vote, add option, close poll, activity log).

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, SharedString, Window, div, px, relative};
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{
    fmt_rel_time, local_offset_for, person_needs_profile_fetch, resolve_person_identity,
};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::badge::pill_badge;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::poll_detail_voters::resolve_voter_identity;
use super::{GlobalModalsView, close_active_modal, render_radio_box};

impl GlobalModalsView {
    pub(super) fn submit_poll_add_option(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.poll_add_opt_input.read(cx).value().trim().to_string();
        if text.is_empty() || self.pd_poll_id <= 0 {
            return;
        }
        let voted: Vec<i64> = self.pd_selected.iter().copied().collect();
        actions::productivity::poll_add_option_now(self.pd_poll_id, text, voted, cx);
        self.poll_add_opt_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.pd_adding = false;
        cx.notify();
    }

    fn ensure_poll_events(
        &mut self,
        active_tid: &str,
        poll_id: i64,
        poll_rev: u64,
        cx: &mut Context<Self>,
    ) {
        actions::productivity::load_poll_events(active_tid.to_string(), poll_id, poll_rev, cx);
    }

    pub(super) fn render_poll_detail_modal(
        &mut self,
        state: domain::PollModalState,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::cloned(cx);
        let offset = local_offset_for(Some(cx));
        let (cur, active_tid, my_uid, poll_rev) = {
            let ch = reg.chat.read(cx);
            let pid = state.poll.poll_id;
            let cur = if pid > 0 {
                ch.poll_cache
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| state.poll.clone())
            } else {
                state.poll.clone()
            };
            (
                cur,
                reg.conversation.read(cx).active.clone().unwrap_or_default(),
                reg.session.read(cx).my_uid.clone(),
                ch.poll_rev,
            )
        };

        if self.pd_poll_id != cur.poll_id {
            self.pd_poll_id = cur.poll_id;
            self.pd_selected = cur
                .options
                .iter()
                .filter(|o| o.voted)
                .map(|o| o.id)
                .collect();
            self.pd_vote_changed = false;
            self.pd_adding = false;
            self.pd_voter_view = None;
        }
        self.ensure_poll_events(&active_tid, cur.poll_id, poll_rev, cx);

        let total = cur
            .total_votes
            .max(cur.options.iter().map(|o| o.votes).sum::<i64>());
        let mut all_voter_ids: Vec<String> = Vec::new();
        let mut voter_seen = HashSet::new();
        for o in &cur.options {
            for v in &o.voters {
                if voter_seen.insert(v.clone()) {
                    all_voter_ids.push(v.clone());
                }
            }
        }
        let voter_count = all_voter_ids.len() as i64;

        let (poll_events_cache, poll_resolved_profiles) = {
            let ov = reg.overlay.read(cx);
            (
                ov.poll_events_cache.clone(),
                ov.poll_resolved_profiles.clone(),
            )
        };

        {
            let mut missing_uids: Vec<String> = Vec::new();
            for uid in &all_voter_ids {
                let (n, av) = resolve_person_identity(&reg, uid, "", &poll_resolved_profiles, cx);
                if person_needs_profile_fetch(uid, &n, &av) {
                    missing_uids.push(uid.clone());
                }
            }
            for ev in &poll_events_cache {
                let (n, av) =
                    resolve_person_identity(&reg, &ev.uid, &ev.d_name, &poll_resolved_profiles, cx);
                if person_needs_profile_fetch(&ev.uid, &n, &av) {
                    missing_uids.push(ev.uid.clone());
                }
            }
            if !missing_uids.is_empty() {
                actions::productivity::load_poll_profiles(cur.poll_id, missing_uids, cx);
            }
        }

        let viewer = self.pd_voter_view;
        let title = if viewer.is_some() {
            t(lang, "Danh sách bình chọn", "Voters list")
        } else {
            t(lang, "Bình chọn", "Poll")
        };

        let mut body = div()
            .id("pd-body-scroll")
            .max_h(px(460.0))
            .overflow_y_scroll()
            .p(px(16.0))
            .flex()
            .flex_col()
            .gap(px(10.0));

        if let Some(vid) = viewer {
            for child in
                self.render_poll_voters_body(vid, &cur, &all_voter_ids, &my_uid, lang, pal, cx)
            {
                body = body.child(child);
            }
        } else {
            body = body.child(
                div()
                    .text_size(pal.fs(15.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text)
                    .child(cur.question.clone()),
            );
            if !state.creator.is_empty() {
                body = body.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                    format!("{} {}", t(lang, "Tạo bởi", "Created by"), state.creator),
                ));
            }

            let mut meta_badges = div().flex().flex_wrap().items_center().gap(px(6.0));
            if cur.allow_multi {
                meta_badges = meta_badges.child(pill_badge(
                    t(lang, "Chọn nhiều phương án", "Multiple choice"),
                    pal.accent_soft,
                    pal.accent_fg,
                ));
            }
            if cur.is_anonymous {
                meta_badges = meta_badges.child(pill_badge(
                    t(lang, "Ẩn danh", "Anonymous"),
                    pal.surface3,
                    pal.text2,
                ));
            }
            if cur.closed {
                meta_badges = meta_badges.child(pill_badge(
                    t(lang, "Đã khoá", "Closed"),
                    pal.danger_alpha(0.16),
                    pal.danger_fg,
                ));
            }
            body = body.child(meta_badges);

            let view_all_v = cx.entity().clone();
            let stats_txt = if lang.is_en() {
                format!("{voter_count} voters, {total} votes")
            } else {
                format!("{voter_count} người bình chọn, {total} lượt bình chọn")
            };
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .id("pd-stats-btn")
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent_fg)
                            .when(!cur.is_anonymous, |el| {
                                el.cursor_pointer().on_click(move |_, _, cx| {
                                    view_all_v.update(cx, |this, cx| {
                                        this.pd_voter_view = Some(0);
                                        cx.notify();
                                    });
                                })
                            })
                            .child(stats_txt)
                            .when(!cur.is_anonymous, |el| {
                                el.child(icon(IconKind::ChevronRight, 12.0, pal.accent_fg))
                            }),
                    )
                    .when(self.pd_vote_changed, |el| {
                        el.child(pill_badge(
                            t(lang, "Bạn đã đổi lựa chọn", "Vote changed"),
                            pal.accent_soft,
                            pal.accent_fg,
                        ))
                    }),
            );

            for (oi, opt) in cur.options.iter().enumerate() {
                let oid = opt.id;
                let pct = if total > 0 {
                    ((opt.votes as f32) / (total as f32)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let pct_i = (pct * 100.0).round() as i32;
                let is_sel = self.pd_selected.contains(&oid);
                let closed = cur.closed;
                let allow_multi = cur.allow_multi;
                let view_sel = cx.entity().clone();
                let view_voters = cx.entity().clone();

                let mut av_stack = div().flex().items_center().pl(px(6.0));
                if opt.votes > 0 && !cur.is_anonymous {
                    for (ai, vuid) in opt.voters.iter().take(3).enumerate() {
                        let (vn, va) =
                            resolve_voter_identity(&reg, vuid, "", &poll_resolved_profiles, cx);
                        av_stack = av_stack.child(
                            div()
                                .when(ai > 0, |el| el.ml(px(-6.0)))
                                .rounded_full()
                                .border_1()
                                .border_color(if is_sel {
                                    pal.accent_border_strong()
                                } else {
                                    pal.surface2
                                })
                                .child(render_avatar(&va, &vn, 19.0, false, pal, cx)),
                        );
                    }
                }

                body = body.child(
                    div()
                        .id(SharedString::from(format!("pd-opt-{oi}")))
                        .relative()
                        .w_full()
                        .min_h(px(40.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(if is_sel { pal.accent } else { pal.border })
                        .overflow_hidden()
                        .when(!closed, |el| {
                            el.cursor_pointer().on_click(move |_, _, cx| {
                                view_sel.update(cx, |this, cx| {
                                    if allow_multi {
                                        if !this.pd_selected.remove(&oid) {
                                            this.pd_selected.insert(oid);
                                        }
                                    } else if this.pd_selected.contains(&oid) {
                                        this.pd_selected.remove(&oid);
                                    } else {
                                        this.pd_selected.clear();
                                        this.pd_selected.insert(oid);
                                    }
                                    cx.notify();
                                });
                            })
                        })
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .bottom_0()
                                .w(relative(pct))
                                .bg(if is_sel {
                                    pal.accent_alpha(if pal.is_dark { 0.24 } else { 0.16 })
                                } else {
                                    pal.accent_alpha(if pal.is_dark { 0.10 } else { 0.08 })
                                }),
                        )
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .px(px(10.0))
                                .py(px(8.0))
                                .flex()
                                .items_center()
                                .gap(px(9.0))
                                .child(render_radio_box(is_sel, allow_multi, pal))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_size(pal.fs(13.0))
                                        .font_weight(if is_sel {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .text_color(pal.text)
                                        .child(opt.content.clone()),
                                )
                                .when(opt.votes > 0 && !cur.is_anonymous, |el| {
                                    el.child(
                                        div()
                                            .id(SharedString::from(format!("pd-opt-v-{oi}")))
                                            .cursor_pointer()
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                view_voters.update(cx, |this, cx| {
                                                    this.pd_voter_view = Some(oid);
                                                    cx.notify();
                                                });
                                            })
                                            .child(av_stack),
                                    )
                                })
                                .child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text2)
                                        .child(format!("{} ({pct_i}%)", opt.votes)),
                                ),
                        ),
                );
            }

            if cur.allow_add && !cur.closed && cur.poll_id > 0 {
                if self.pd_adding {
                    let view_sub = cx.entity().clone();
                    let view_can = cx.entity().clone();
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(Input::new(&self.poll_add_opt_input)),
                            )
                            .child(action_btn(
                                "pd-add-ok",
                                t(lang, "Thêm", "Add"),
                                true,
                                false,
                                pal,
                                move |window, cx| {
                                    view_sub.update(cx, |this, cx| {
                                        this.submit_poll_add_option(window, cx);
                                    });
                                },
                            ))
                            .child(action_btn(
                                "pd-add-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| {
                                    view_can.update(cx, |this, cx| {
                                        this.pd_adding = false;
                                        cx.notify();
                                    });
                                },
                            )),
                    );
                } else {
                    let view_open_add = cx.entity().clone();
                    body = body.child(action_btn(
                        "pd-open-add-btn",
                        t(lang, "+ Thêm lựa chọn", "+ Add option"),
                        false,
                        false,
                        pal,
                        move |_, cx| {
                            view_open_add.update(cx, |this, cx| {
                                this.pd_adding = true;
                                cx.notify();
                            });
                        },
                    ));
                }
            }

            if cur.poll_id > 0 && !active_tid.is_empty() && !poll_events_cache.is_empty() {
                let mut ev_box = div()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.muted)
                            .child(t(lang, "Hoạt động gần đây", "Recent activity")),
                    );
                for ev in &poll_events_cache {
                    let (ev_name, ev_av) = resolve_voter_identity(
                        &reg,
                        &ev.uid,
                        &ev.d_name,
                        &poll_resolved_profiles,
                        cx,
                    );
                    let lbl = match ev.kind {
                        domain::PollEventKind::Create => {
                            t(lang, "đã tạo bình chọn", "created the poll")
                        }
                        domain::PollEventKind::Vote => t(lang, "đã bình chọn", "voted"),
                        domain::PollEventKind::Change => t(lang, "đã đổi lựa chọn", "changed vote"),
                        domain::PollEventKind::AddOption => {
                            t(lang, "đã thêm phương án", "added an option")
                        }
                    };
                    ev_box = ev_box.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(render_avatar(&ev_av, &ev_name, 20.0, false, pal, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.text2)
                                    .truncate()
                                    .child(format!("{ev_name} {lbl}")),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.muted)
                                    .child(fmt_rel_time(ev.ts, lang, offset)),
                            ),
                    );
                }
                body = body.child(ev_box);
            }
        }

        let mut foot = div()
            .px(px(16.0))
            .py(px(12.0))
            .border_t_1()
            .border_color(pal.border)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(8.0));

        if viewer.is_none() {
            let poll_copy = cur.clone();
            let mut left_acts = div().flex().items_center().gap(px(6.0)).child(action_btn(
                "pd-copy-btn",
                t(lang, "Tạo tương tự", "Duplicate"),
                false,
                false,
                pal,
                move |_, cx| {
                    close_active_modal(cx);
                    actions::productivity::poll_copy_new(poll_copy.clone(), cx);
                },
            ));
            if !cur.closed && cur.poll_id > 0 {
                let pid_l = cur.poll_id;
                left_acts = left_acts.child(action_btn(
                    "pd-lock-btn",
                    t(lang, "Khoá", "Close Poll"),
                    false,
                    true,
                    pal,
                    move |_, cx| {
                        actions::productivity::poll_lock_now(pid_l, cx);
                    },
                ));
            }

            let mut right_acts = div().flex().items_center().gap(px(6.0));
            if !cur.closed && cur.poll_id > 0 {
                let view_vote = cx.entity().clone();
                let pid_v = cur.poll_id;
                let prev_ids: HashSet<i64> = cur
                    .options
                    .iter()
                    .filter(|o| o.voted)
                    .map(|o| o.id)
                    .collect();
                let next_ids: Vec<i64> = {
                    let mut v: Vec<i64> = self.pd_selected.iter().copied().collect();
                    v.sort_unstable();
                    v
                };
                let changed = !prev_ids.is_empty() && prev_ids != self.pd_selected;
                right_acts = right_acts.child(action_btn(
                    "pd-vote-btn",
                    t(lang, "Bình chọn", "Vote"),
                    true,
                    false,
                    pal,
                    move |_, cx| {
                        view_vote.update(cx, |this, cx| {
                            if changed {
                                this.pd_vote_changed = true;
                            }
                            actions::productivity::poll_vote_now(pid_v, next_ids.clone(), cx);
                            cx.notify();
                        });
                    },
                ));
            }
            right_acts = right_acts.child(action_btn(
                "pd-close-btn",
                t(lang, "Đóng", "Close"),
                false,
                false,
                pal,
                move |_, cx| close_active_modal(cx),
            ));
            foot = foot.child(left_acts).child(right_acts);
        } else {
            foot = foot.child(div()).child(action_btn(
                "pd-vclose-btn",
                t(lang, "Đóng", "Close"),
                false,
                false,
                pal,
                move |_, cx| close_active_modal(cx),
            ));
        }

        let card = div()
            .w(px(460.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(title, pal, move |_, cx| {
                close_active_modal(cx)
            }))
            .child(body)
            .child(foot);

        modal_backdrop(
            "poll-detail-backdrop",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        )
    }
}
