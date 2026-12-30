//! Friend & Group Management modal by interaction history (`ContactManagerModalView`).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, ListAlignment, ListState, MouseButton,
    Subscription, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppEvent, AppRegistry, actions};

use super::locked_hidden_thread_ids;

use crate::design::format::{local_offset_for, now_ms};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::modal_frame::modal_backdrop;
use crate::design::theme::palette_of;
use crate::design::tokens::Radius;

use super::manager_controls::ControlsProps;
use super::manager_queue::{BatchAction, ManagedRow, QueueProgress};

const DAY_MS: i64 = 86_400_000;
const MONTH_3_MS: i64 = 90 * DAY_MS;
const MONTH_6_MS: i64 = 180 * DAY_MS;
const YEAR_1_MS: i64 = 365 * DAY_MS;

/// Modal view for batch friend/group pruning by local message statistics.
pub struct ContactManagerModalView {
    pub(super) search_input: Entity<InputState>,
    was_mode: Option<usize>,
    pub(super) loading_stats: bool,
    pub(super) stats: HashMap<String, domain::ThreadInteractionStat>,
    pub(super) filter_preset: usize,
    pub(super) label_filter: Option<i64>,
    pub(super) sort_mode: usize,
    pub(super) selected: HashSet<String>,
    pub(super) also_delete_chat: bool,
    pub(super) silent_leave: bool,
    pub(super) pending_confirm: Option<BatchAction>,
    pub(super) progress: Option<QueueProgress>,
    pub(super) cancel_flag: Option<Arc<AtomicBool>>,
    pub(super) list_state: ListState,
    pub(super) last_list_len: usize,
    stats_req_seq: u64,
    last_session_gen: u64,
    _subs: Vec<Subscription>,
}

impl ContactManagerModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let initial_session_gen = reg.session_gen(cx);
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tìm nhanh theo tên, nhãn…",
                "Quick search by name or label…",
            ))
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.overlay, |this, ov, cx| {
            let mode = match ov.read(cx).active_modal {
                Some(ActiveModal::ContactManager { tab }) => Some(tab),
                _ => None,
            };
            if mode != this.was_mode {
                this.was_mode = mode;
                if let Some(m) = mode {
                    this.selected.clear();
                    this.pending_confirm = None;
                    this.filter_preset = 0;
                    this.label_filter = None;
                    this.sort_mode = if m == 1 { 1 } else { 0 };
                    this.also_delete_chat = false;
                    this.silent_leave = true;
                    if this.progress.as_ref().is_some_and(|p| p.finished) {
                        this.progress = None;
                    }
                    this.reload_stats(cx);
                }
            }
            cx.notify();
        }));
        subs.push(cx.observe(&reg.social, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::ContactManager { .. })
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.conversation, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::ContactManager { .. })
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.settings, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::ContactManager { .. })
            ) {
                cx.notify();
            }
        }));
        subs.push(
            cx.observe_in(&reg.session, window, |this, sess, window, cx| {
                let s = sess.read(cx);
                if !s.logged_in || s.session_gen != this.last_session_gen {
                    let cur_gen = s.session_gen;
                    this.reset_for_session(cur_gen, window, cx);
                    cx.notify();
                }
            }),
        );
        subs.push(cx.subscribe_in(
            &reg.session,
            window,
            |this, sess, ev: &AppEvent, window, cx| {
                if let AppEvent::LoggedInChanged(logged_in) = ev {
                    let cur_gen = sess.read(cx).session_gen;
                    if !*logged_in || cur_gen != this.last_session_gen {
                        this.reset_for_session(cur_gen, window, cx);
                        cx.notify();
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |_this, _inp, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    cx.notify();
                }
            },
        ));

        Self {
            search_input,
            was_mode: None,
            loading_stats: false,
            stats: HashMap::new(),
            filter_preset: 0,
            label_filter: None,
            sort_mode: 0,
            selected: HashSet::new(),
            also_delete_chat: false,
            silent_leave: true,
            pending_confirm: None,
            progress: None,
            cancel_flag: None,
            list_state: ListState::new(0, ListAlignment::Top, px(640.0)),
            last_list_len: 0,
            stats_req_seq: 0,
            last_session_gen: initial_session_gen,
            _subs: subs,
        }
    }

    fn reset_for_session(
        &mut self,
        next_session_gen: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_session_gen = next_session_gen;
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::SeqCst);
        }
        self.was_mode = None;
        self.loading_stats = false;
        self.stats_req_seq = self.stats_req_seq.wrapping_add(1);
        self.stats.clear();
        self.filter_preset = 0;
        self.label_filter = None;
        self.sort_mode = 0;
        self.selected.clear();
        self.also_delete_chat = false;
        self.silent_leave = true;
        self.pending_confirm = None;
        self.progress = None;
        self.list_state.reset(0);
        self.last_list_len = 0;
        self.search_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
    }

    pub(super) fn reload_stats(&mut self, cx: &mut Context<Self>) {
        if self.loading_stats {
            return;
        }
        let reg = AppRegistry::cloned(cx);
        if !reg.logged_in(cx) {
            return;
        }
        self.stats.clear();
        self.loading_stats = true;
        self.stats_req_seq = self.stats_req_seq.wrapping_add(1);
        let req_seq = self.stats_req_seq;
        let guard = reg.session_guard(cx);
        cx.notify();
        let this = cx.weak_entity();
        actions::conv::load_thread_interaction_stats(
            move |map_opt, cx| {
                let valid_session = guard.is_valid(reg.session.read(cx));
                let _ = this.update(cx, |this, cx| {
                    if !valid_session || this.stats_req_seq != req_seq {
                        return;
                    }
                    this.loading_stats = false;
                    if let Some(map) = map_opt {
                        this.stats = map;
                    }
                    cx.notify();
                });
            },
            cx,
        );
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        if self.progress.as_ref().is_some_and(|p| !p.finished) {
            return;
        }
        self.pending_confirm = None;
        self.progress = None;
        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
            o.close_modal();
            cx.notify();
        });
    }

    fn build_rows(&self, mode: usize, cx: &App) -> (Vec<ManagedRow>, Vec<domain::ConvLabel>) {
        let reg = AppRegistry::get(cx);
        let conv = reg.conversation.read(cx);
        let soc = reg.social.read(cx);
        let labels = conv.conv_labels.clone();
        let label_meta_by_id: HashMap<i64, (String, String)> = labels
            .iter()
            .map(|lb| (lb.id, (lb.text.clone(), lb.color.clone())))
            .collect();
        let mut label_by_tid: HashMap<&str, Vec<(i64, String, String)>> = HashMap::new();
        for lb in &labels {
            for cid in &lb.conversations {
                let raw = cid.as_str();
                let entry = label_by_tid.entry(raw).or_default();
                if !entry.iter().any(|(id, _, _)| *id == lb.id) {
                    entry.push((lb.id, lb.text.clone(), lb.color.clone()));
                }
                if let Some(stripped) = raw.strip_prefix('g').filter(|s| !s.is_empty()) {
                    let norm_entry = label_by_tid.entry(stripped).or_default();
                    if !norm_entry.iter().any(|(id, _, _)| *id == lb.id) {
                        norm_entry.push((lb.id, lb.text.clone(), lb.color.clone()));
                    }
                }
            }
        }
        let resolve_labels_for =
            |tid: &str, th_opt: Option<&domain::Thread>| -> Vec<(i64, String, String)> {
                let mut merged: Vec<(i64, String, String)> = Vec::new();
                if let Some(th) = th_opt {
                    for &lid in &th.label_ids {
                        if !merged.iter().any(|(id, _, _)| *id == lid)
                            && let Some((txt, col)) = label_meta_by_id.get(&lid)
                        {
                            merged.push((lid, txt.clone(), col.clone()));
                        }
                    }
                }
                for key in [tid, format!("g{tid}").as_str()] {
                    if let Some(extra) = label_by_tid.get(key) {
                        for item in extra {
                            if !merged.iter().any(|(id, _, _)| *id == item.0) {
                                merged.push(item.clone());
                            }
                        }
                    }
                }
                merged
            };
        let thread_map: HashMap<&str, &domain::Thread> =
            conv.threads.iter().map(|th| (th.id.as_str(), th)).collect();
        let locked_hidden = locked_hidden_thread_ids(cx);

        let mut rows = Vec::new();
        if mode == 0 {
            for f in &soc.friends {
                if locked_hidden.contains(&f.uid) {
                    continue;
                }
                let st = self.stats.get(&f.uid);
                let th = thread_map.get(f.uid.as_str()).copied();
                let last_ts = st
                    .map(|x| x.last_ts)
                    .unwrap_or(0)
                    .max(th.map(|x| x.last_ts).unwrap_or(0));
                let lbs = resolve_labels_for(f.uid.as_str(), th);
                rows.push(ManagedRow {
                    id: f.uid.clone(),
                    name: f.name.clone(),
                    avatar: f.avatar.clone(),
                    is_group: false,
                    online: f.online,
                    member_count: 0,
                    member_avatars: Vec::new(),
                    total_msgs: st.map(|x| x.total_msgs).unwrap_or(0),
                    my_msgs: st.map(|x| x.my_msgs).unwrap_or(0),
                    other_msgs: st.map(|x| x.other_msgs).unwrap_or(0),
                    last_ts,
                    label_ids: lbs.iter().map(|(id, _, _)| *id).collect(),
                    label_names: lbs.into_iter().map(|(_, t, c)| (t, c)).collect(),
                });
            }
        } else {
            for th in conv
                .threads
                .iter()
                .filter(|t| t.group && !locked_hidden.contains(&t.id))
            {
                let st = self.stats.get(&th.id);
                let last_ts = st.map(|x| x.last_ts).unwrap_or(0).max(th.last_ts);
                let lbs = resolve_labels_for(th.id.as_str(), Some(th));
                rows.push(ManagedRow {
                    id: th.id.clone(),
                    name: th.name.clone(),
                    avatar: th.avatar.clone(),
                    is_group: true,
                    online: false,
                    member_count: th.member,
                    member_avatars: th.member_avatars.clone(),
                    total_msgs: st.map(|x| x.total_msgs).unwrap_or(0),
                    my_msgs: st.map(|x| x.my_msgs).unwrap_or(0),
                    other_msgs: st.map(|x| x.other_msgs).unwrap_or(0),
                    last_ts,
                    label_ids: lbs.iter().map(|(id, _, _)| *id).collect(),
                    label_names: lbs.into_iter().map(|(_, t, c)| (t, c)).collect(),
                });
            }
        }
        (rows, labels)
    }

    fn filter_and_sort(
        &self,
        mode: usize,
        all_rows: &[ManagedRow],
        query: &str,
        now: i64,
    ) -> Vec<ManagedRow> {
        let q = query.trim().to_lowercase();
        let mut out: Vec<ManagedRow> = all_rows
            .iter()
            .filter(|r| {
                if let Some(lid) = self.label_filter
                    && !r.label_ids.contains(&lid)
                {
                    return false;
                }
                let preset_ok = if mode == 0 {
                    match self.filter_preset {
                        1 => r.total_msgs == 0,
                        2 => r.total_msgs < 10,
                        3 => r.last_ts == 0 || now.saturating_sub(r.last_ts) >= MONTH_6_MS,
                        4 => r.last_ts == 0 || now.saturating_sub(r.last_ts) >= YEAR_1_MS,
                        _ => true,
                    }
                } else {
                    match self.filter_preset {
                        1 => r.last_ts == 0 || now.saturating_sub(r.last_ts) >= MONTH_3_MS,
                        2 => r.last_ts == 0 || now.saturating_sub(r.last_ts) >= MONTH_6_MS,
                        3 => r.last_ts == 0 || now.saturating_sub(r.last_ts) >= YEAR_1_MS,
                        4 => r.my_msgs == 0,
                        _ => true,
                    }
                };
                if !preset_ok {
                    return false;
                }
                q.is_empty()
                    || r.name.to_lowercase().contains(&q)
                    || r.label_names
                        .iter()
                        .any(|(lbl, _)| lbl.to_lowercase().contains(&q))
            })
            .cloned()
            .collect();

        match self.sort_mode {
            0 => out.sort_by(|a, b| {
                a.total_msgs
                    .cmp(&b.total_msgs)
                    .then_with(|| a.last_ts.cmp(&b.last_ts))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            1 => out.sort_by(|a, b| {
                a.last_ts
                    .cmp(&b.last_ts)
                    .then_with(|| a.total_msgs.cmp(&b.total_msgs))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            }),
            2 => out.sort_by(|a, b| {
                b.total_msgs
                    .cmp(&a.total_msgs)
                    .then_with(|| b.last_ts.cmp(&a.last_ts))
            }),
            _ => out.sort_by_key(|a| a.name.to_lowercase()),
        }
        out
    }
}

impl Render for ContactManagerModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let mode_opt = match reg.overlay.read(cx).active_modal {
            Some(ActiveModal::ContactManager { tab }) => Some(tab),
            _ => None,
        };
        let Some(mode) = mode_opt else {
            return div().into_any_element();
        };
        let settings = reg.settings.read(cx);
        let lang = settings.lang();
        let pal = palette_of(settings);

        let offset = local_offset_for(Some(cx));
        let now = now_ms();
        let (all_rows, conv_labels) = self.build_rows(mode, cx);
        let query = self.search_input.read(cx).value().to_string();
        let filtered = self.filter_and_sort(mode, &all_rows, &query, now);
        let busy = self.progress.as_ref().is_some_and(|p| !p.finished);

        let total_all = all_rows.len();
        let zero_cnt = all_rows
            .iter()
            .filter(|r| {
                if mode == 0 {
                    r.total_msgs == 0
                } else {
                    r.my_msgs == 0
                }
            })
            .count();
        let stale_6m_cnt = all_rows
            .iter()
            .filter(|r| r.last_ts == 0 || now.saturating_sub(r.last_ts) >= MONTH_6_MS)
            .count();

        let visible_ids: Vec<String> = filtered.iter().map(|r| r.id.clone()).collect();
        let all_visible_selected =
            !visible_ids.is_empty() && visible_ids.iter().all(|id| self.selected.contains(id));

        let vp = window.viewport_size();
        let modal_w = (f32::from(vp.width) - 48.0).clamp(520.0, 740.0);
        let modal_h = (f32::from(vp.height) - 56.0).clamp(440.0, 680.0);

        let header = div()
            .w_full()
            .px(px(18.0))
            .py(px(13.0))
            .rounded_t(px(Radius::SHEET - 1.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .size(px(34.0))
                            .rounded(px(Radius::MD))
                            .bg(pal.accent_soft)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconKind::Users, 17.0, pal.accent_fg)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(pal.fs(15.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(if mode == 0 {
                                        t(
                                            lang,
                                            "Quản lý bạn bè & tương tác",
                                            "Manage friends & activity",
                                        )
                                    } else {
                                        t(
                                            lang,
                                            "Quản lý nhóm & hoạt động",
                                            "Manage groups & activity",
                                        )
                                    }),
                            )
                            .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                                if mode == 0 {
                                    format!(
                                        "{total_all} {} · {zero_cnt} {} · {stale_6m_cnt} {}",
                                        t(lang, "bạn bè", "friends"),
                                        t(lang, "chưa nhắn", "0 msgs"),
                                        t(lang, "> 6 tháng im ắng", "> 6m inactive")
                                    )
                                } else {
                                    format!(
                                        "{total_all} {} · {stale_6m_cnt} {} · {zero_cnt} {}",
                                        t(lang, "nhóm", "groups"),
                                        t(lang, "> 6 tháng im ắng", "> 6m inactive"),
                                        t(lang, "bạn chưa nhắn", "0 msgs by you")
                                    )
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("cm-refresh-stats")
                            .size(px(30.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .tooltip(move |w, cx| {
                                Tooltip::new(t(lang, "Quét lại thống kê tương tác", "Rescan Stats"))
                                    .build(w, cx)
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.reload_stats(cx);
                            }))
                            .child(icon(IconKind::Refresh, 14.5, pal.text2)),
                    )
                    .child(
                        div()
                            .id("cm-close-btn")
                            .size(px(30.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(!busy, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.close(cx);
                                    }))
                            })
                            .when(busy, |el| el.opacity(0.4))
                            .child(icon(IconKind::Close, 15.0, pal.muted)),
                    ),
            );

        let controls = self.render_controls(
            ControlsProps {
                mode,
                conv_labels: &conv_labels,
                visible_ids,
                filtered_len: filtered.len(),
                all_visible_selected,
                busy,
                lang,
                pal,
            },
            cx,
        );
        let body = self.render_rows_body(filtered, busy, lang, offset, pal, cx);
        let footer = self.render_footer(mode, &all_rows, modal_w, lang, pal, cx);
        let view_close = cx.entity().clone();
        let card = div()
            .id("cm-card")
            .w(px(modal_w))
            .h(px(modal_h))
            .rounded(px(Radius::SHEET))
            .bg(pal.bg2)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(controls)
            .child(body)
            .child(footer);

        modal_backdrop(
            "cm-backdrop",
            pal,
            move |_, cx| {
                view_close.update(cx, |this, cx| this.close(cx));
            },
            card,
        )
    }
}

/// Render [`ContactManagerModalView`] inside the root overlay layer.
pub fn render_contact_manager_modal(view: &Entity<ContactManagerModalView>) -> AnyElement {
    view.clone().into_any_element()
}
