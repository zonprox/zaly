//! Main `SidebarView` GPUI entity managing conversations, search dispatch, and sync strip.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, MouseButton, ScrollHandle, ScrollStrategy,
    Subscription, UniformListScrollHandle, Window, div, px, relative, uniform_list,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::scroll::Scrollbar;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppEvent, AppRegistry, MainTab, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::skeleton::render_skeleton_rows;
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::entries::{
    SIDEBAR_COMPACT_WIDTH_PX, SIDEBAR_WIDTH_PX, SidebarEntry, SidebarFilterOpts,
    build_sidebar_entries, is_active_conversation, is_four_digit_pin, is_other_thread,
    resolve_label_colors,
};
use super::search::SearchRenderProps;
use super::thread_row::{
    ThreadRowProps, render_strangers_group_row, render_thread_row, render_threads_empty_state,
};
use super::threads_header::ThreadsHeaderProps;

/// GPUI entity managing the entire Sidebar column.
pub struct SidebarView {
    pub(super) search_input: Entity<InputState>,
    pub(super) recalled_search_input: Entity<InputState>,
    pub(super) thread_scroll: UniformListScrollHandle,
    pub(super) trash_scroll: ScrollHandle,
    pub(super) trash_sub_tab: usize,
    pub(super) trash_confirm_empty: bool,
    pub(super) trash_confirm_purge_key: Option<String>,
    pub(super) recalled_filter_kind: usize,
    pub(super) notif_filter: usize,
    pub(super) filter_open: bool,
    pub(super) more_menu_open: bool,
    pub(super) phone_lookup_q: String,
    pub(super) phone_lookup_busy: bool,
    pub(super) phone_lookup_res: Option<domain::UserProfileDetail>,
    pub(super) phone_lookup_err: Option<String>,
    pub(super) phone_lookup_seq: u64,
    last_search_sync: String,
    last_search_open: bool,
    last_filter_key: (bool, bool, bool, bool, bool, Option<i64>),
    last_lang: Lang,
    last_rail_tab: MainTab,
    pin_blur_gen: u64,
    _subscriptions: Vec<Subscription>,
}

impl SidebarView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let initial_search = reg.conversation.read(cx).search.clone();
        let initial_search_open = reg.conversation.read(cx).search_open;

        let search_ph = t(lang, "Tìm kiếm", "Search");
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder(search_ph));
        if !initial_search.is_empty() {
            search_input.update(cx, |st, cx| {
                st.set_value(initial_search.clone(), window, cx);
            });
        }
        let rec_ph = t(
            lang,
            "Tìm hội thoại, nội dung thu hồi…",
            "Search chat or recalled text…",
        );
        let recalled_search_input = cx.new(|cx| InputState::new(window, cx).placeholder(rec_ph));

        let initial_rail_tab = reg.overlay.read(cx).rail_tab;
        let mut subscriptions = Vec::new();
        for obs in [
            cx.observe(&reg.session, |_, sess, cx| {
                let clear_pin = {
                    let s = sess.read(cx);
                    s.app_locked || !s.logged_in
                };
                if clear_pin {
                    AppRegistry::cloned(cx).conversation.update(cx, |c, _| {
                        if is_four_digit_pin(c.search.trim()) {
                            c.search.clear();
                        }
                        if !c.pin_check_query.is_empty() || !c.pin_matched_tids.is_empty() {
                            c.pin_check_query.clear();
                            c.pin_matched_tids.clear();
                            c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                        }
                    });
                }
                cx.notify();
            }),
            cx.observe(&reg.conversation, |_, _, cx| cx.notify()),
            cx.observe(&reg.social, |_, _, cx| cx.notify()),
            cx.observe(&reg.chat, |_, _, cx| {
                if AppRegistry::get(cx).overlay.read(cx).rail_tab == MainTab::Trash {
                    cx.notify();
                }
            }),
            cx.observe(&reg.overlay, |_, ov, cx| {
                if ov.read(cx).rail_tab != MainTab::Messages {
                    AppRegistry::cloned(cx).conversation.update(cx, |c, _| {
                        if is_four_digit_pin(c.search.trim()) {
                            c.search.clear();
                        }
                        if !c.pin_check_query.is_empty() || !c.pin_matched_tids.is_empty() {
                            c.pin_check_query.clear();
                            c.pin_matched_tids.clear();
                            c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                        }
                    });
                }
                cx.notify();
            }),
            cx.observe(&reg.settings, |_, _, cx| cx.notify()),
        ] {
            subscriptions.push(obs);
        }
        subscriptions.push(
            cx.subscribe(&reg.conversation, |this, _store, ev: &AppEvent, cx| {
                if matches!(ev, AppEvent::ScrollSidebarTop) {
                    this.thread_scroll.scroll_to_item(0, ScrollStrategy::Top);
                    cx.notify();
                }
            }),
        );
        subscriptions.push(cx.subscribe_in(&search_input, window, Self::on_search_input_event));
        subscriptions.push(cx.subscribe_in(
            &recalled_search_input,
            window,
            |_this, _state, ev: &InputEvent, _window, cx| {
                if matches!(ev, InputEvent::Change | InputEvent::PressEnter { .. }) {
                    cx.notify();
                }
            },
        ));

        Self {
            search_input,
            recalled_search_input,
            thread_scroll: UniformListScrollHandle::new(),
            trash_scroll: ScrollHandle::new(),
            trash_sub_tab: 0,
            trash_confirm_empty: false,
            trash_confirm_purge_key: None,
            recalled_filter_kind: 0,
            notif_filter: 0,
            filter_open: false,
            more_menu_open: false,
            phone_lookup_q: String::new(),
            phone_lookup_busy: false,
            phone_lookup_res: None,
            phone_lookup_err: None,
            phone_lookup_seq: 0,
            last_search_sync: initial_search,
            last_search_open: initial_search_open,
            last_filter_key: (false, false, false, false, false, None),
            last_lang: lang,
            last_rail_tab: initial_rail_tab,
            pin_blur_gen: 0,
            _subscriptions: subscriptions,
        }
    }

    fn clear_pin_search_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if is_four_digit_pin(self.search_input.read(cx).value().trim()) {
            self.last_search_sync.clear();
            self.search_input.update(cx, |st, cx| {
                st.set_value("", window, cx);
            });
        }
        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
            let mut changed = false;
            if is_four_digit_pin(c.search.trim()) {
                c.search.clear();
                changed = true;
            }
            if !c.pin_check_query.is_empty() || !c.pin_matched_tids.is_empty() {
                c.pin_check_query.clear();
                c.pin_matched_tids.clear();
                c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                changed = true;
            }
            if changed {
                cx.notify();
            }
        });
    }

    fn on_search_input_event(
        &mut self,
        state: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reg = AppRegistry::cloned(cx);
        match event {
            InputEvent::Focus => {
                self.pin_blur_gen = self.pin_blur_gen.wrapping_add(1);
                reg.conversation.update(cx, |c, cx| {
                    c.search_open = true;
                    cx.notify();
                });
                if self.filter_open || self.more_menu_open {
                    self.filter_open = false;
                    self.more_menu_open = false;
                    cx.notify();
                }
                if reg.social.read(cx).friends.is_empty() {
                    actions::social::load_contacts_now(cx);
                }
            }
            InputEvent::Change => {
                self.pin_blur_gen = self.pin_blur_gen.wrapping_add(1);
                let val = state.read(cx).value().to_string();
                self.last_search_sync = val.clone();
                let trimmed_empty = val.trim().is_empty();
                reg.conversation.update(cx, |c, cx| {
                    c.search = val.clone();
                    if trimmed_empty {
                        c.pin_check_query.clear();
                        c.pin_matched_tids.clear();
                        c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                    } else {
                        c.search_open = true;
                        c.search_msg_filter = None;
                    }
                    c.global_msg_search_limit = 20;
                    cx.notify();
                });
                actions::chat_search::schedule_pin_search_verify(val.clone(), cx);
                if trimmed_empty {
                    actions::chat_search::cancel_global_search(cx);
                    self.phone_lookup_q.clear();
                    self.phone_lookup_busy = false;
                    self.phone_lookup_res = None;
                    self.phone_lookup_err = None;
                    self.phone_lookup_seq = self.phone_lookup_seq.wrapping_add(1);
                } else {
                    self.trigger_global_msg_search(val.clone(), cx);
                    self.schedule_phone_lookup_if_valid(&val, cx);
                }
            }
            InputEvent::PressEnter { .. } => {
                let q = state.read(cx).value().trim().to_string();
                if is_four_digit_pin(&q) {
                    self.submit_pin_search(&q, window, cx);
                }
            }
            InputEvent::Blur => {
                if is_four_digit_pin(state.read(cx).value().trim()) {
                    self.pin_blur_gen = self.pin_blur_gen.wrapping_add(1);
                    let blur_gen = self.pin_blur_gen;
                    cx.spawn_in(window, async move |weak, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(350))
                            .await;
                        let _ = weak.update_in(cx, |this, window, cx| {
                            if this.pin_blur_gen == blur_gen
                                && !this.search_input.focus_handle(cx).is_focused(window)
                            {
                                this.clear_pin_search_state(window, cx);
                            }
                        });
                    })
                    .detach();
                }
            }
        }
    }

    fn submit_pin_search(&mut self, q: &str, window: &mut Window, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        let pre_matched = {
            let conv = reg.conversation.read(cx);
            if conv.pin_check_query.trim() == q {
                Some(
                    conv.threads
                        .iter()
                        .find(|th| {
                            th.hidden
                                && th.pin_protected
                                && !conv.unlocked_hidden.contains(&th.id)
                                && conv.pin_matched_tids.contains(&th.id)
                        })
                        .map(|th| th.id.clone()),
                )
            } else {
                None
            }
        };
        match pre_matched {
            Some(Some(tid)) => {
                reg.conversation.update(cx, |c, cx| {
                    c.unlocked_hidden.insert(tid.clone());
                    cx.notify();
                });
                self.close_search(window, cx);
                actions::chat::select_thread(tid, cx);
            }
            Some(None) => {}
            None => {
                let candidates: Vec<String> = {
                    let conv = reg.conversation.read(cx);
                    conv.threads
                        .iter()
                        .filter(|th| {
                            th.hidden && th.pin_protected && !conv.unlocked_hidden.contains(&th.id)
                        })
                        .map(|th| th.id.clone())
                        .collect()
                };
                if !candidates.is_empty() {
                    actions::chat_search::verify_and_open_hidden_thread(
                        q.to_string(),
                        candidates,
                        cx,
                    );
                }
            }
        }
    }

    pub(super) fn trigger_global_msg_search(&mut self, raw_query: String, cx: &mut Context<Self>) {
        actions::chat_search::search_messages_global(raw_query, cx);
    }

    pub(super) fn trigger_global_msg_filter(
        &mut self,
        mode: Option<&'static str>,
        cx: &mut Context<Self>,
    ) {
        actions::chat_search::filter_messages_global(mode, cx);
    }

    pub(super) fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.last_search_sync.clear();
        self.search_input.update(cx, |st, cx| {
            st.set_value("", window, cx);
        });
        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
            c.search_open = false;
            c.search.clear();
            c.pin_check_query.clear();
            c.pin_matched_tids.clear();
            c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
            c.search_scope = 0;
            c.search_msg_filter = None;
            c.global_msg_search_hits.clear();
            c.global_msg_search_limit = 20;
            c.global_search_seq = c.global_search_seq.wrapping_add(1);
            c.global_search_loading = false;
            cx.notify();
        });
    }

    pub(super) fn clear_search_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.last_search_sync.clear();
        self.search_input.update(cx, |st, cx| {
            st.set_value("", window, cx);
        });
        AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
            c.search.clear();
            c.pin_check_query.clear();
            c.pin_matched_tids.clear();
            c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
            c.global_msg_search_hits.clear();
            c.global_msg_search_limit = 20;
            c.global_search_seq = c.global_search_seq.wrapping_add(1);
            c.global_search_loading = false;
            cx.notify();
        });
    }

    fn render_threads_pane(
        &mut self,
        win_active: bool,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::get(cx);
        let tab_other = reg.overlay.read(cx).side_tab.index() == 1;
        let (
            q_raw,
            search_open,
            search_scope,
            only_unread,
            only_groups,
            only_pinned,
            active_label,
            stranger_mode,
            loading,
            has_hidden_unread,
            active_id,
            labels,
            all_threads,
        ) = {
            let conv = reg.conversation.read(cx);
            (
                conv.search.clone(),
                conv.search_open,
                conv.search_scope,
                conv.only_unread,
                conv.only_groups,
                conv.only_pinned,
                conv.label_filter,
                conv.stranger_filter,
                conv.loading_threads,
                conv.has_hidden_unread(),
                conv.active.clone(),
                conv.conv_labels.clone(),
                conv.threads.clone(),
            )
        };

        let q = q_raw.trim().to_lowercase();
        let in_search_mode = search_open || !q.is_empty();

        let cur_filter_key = (
            tab_other,
            stranger_mode,
            only_unread,
            only_groups,
            only_pinned,
            active_label,
        );
        if self.last_filter_key != cur_filter_key {
            self.last_filter_key = cur_filter_key;
            self.thread_scroll.scroll_to_item(0, ScrollStrategy::Top);
        }

        let label_color_map: HashMap<i64, String> =
            labels.iter().map(|lb| (lb.id, lb.color.clone())).collect();

        let visible_pool: Vec<&domain::Thread> = all_threads
            .iter()
            .filter(|th| !th.hidden && is_active_conversation(th, active_id.as_deref()))
            .collect();

        let unread_prior: i64 = visible_pool
            .iter()
            .filter(|th| !th.muted && !is_other_thread(th))
            .map(|th| th.unread.max(0))
            .sum();
        let unread_other: i64 = visible_pool
            .iter()
            .filter(|th| !th.muted && is_other_thread(th))
            .map(|th| th.unread.max(0))
            .sum();

        let head = self.render_threads_header(
            ThreadsHeaderProps {
                q_raw: &q_raw,
                q: &q,
                in_search_mode,
                search_scope,
                has_hidden_unread,
                tab_other,
                stranger_mode,
                only_unread,
                only_groups,
                only_pinned,
                active_label,
                unread_prior,
                unread_other,
                labels: &labels,
                pal,
                lang,
            },
            cx,
        );

        let body: AnyElement = if in_search_mode {
            self.render_search_results(
                SearchRenderProps {
                    q,
                    scope: search_scope,
                    all: &all_threads,
                    label_color_map: &label_color_map,
                    win_active,
                    pal,
                    lang,
                },
                cx,
            )
        } else {
            let pin_strangers_group = AppRegistry::get(cx)
                .settings
                .read(cx)
                .shell_settings
                .pin_strangers_group;
            let entries = build_sidebar_entries(
                &visible_pool,
                SidebarFilterOpts {
                    tab_other,
                    stranger_mode,
                    only_unread,
                    only_groups,
                    only_pinned,
                    active_label,
                    pin_strangers_group,
                },
            );

            let mut list_col = div().flex_1().min_h_0().w_full().flex().flex_col();

            if stranger_mode {
                let stranger_count = entries.len();
                list_col = list_col.child(
                    div()
                        .id("stranger-back-header")
                        .w_full()
                        .px(px(12.0))
                        .py(px(8.0))
                        .bg(pal.surface)
                        .border_b_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface2))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                                c.stranger_filter = false;
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::ChevronLeft, 16.0, pal.accent_fg))
                        .child(
                            div()
                                .flex_1()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(format!(
                                    "{} ({stranger_count})",
                                    t(lang, "Tin nhắn từ người lạ", "Stranger messages")
                                )),
                        ),
                );
            }

            if entries.is_empty() {
                let empty_el = if loading && visible_pool.is_empty() {
                    render_skeleton_rows(7, pal)
                } else {
                    render_threads_empty_state(
                        stranger_mode,
                        tab_other,
                        visible_pool.is_empty(),
                        pal,
                        lang,
                        cx,
                    )
                };
                list_col = list_col.child(empty_el);
            } else {
                let item_count = entries.len();
                let entries_rc = Rc::new(entries);
                let labels_rc = Rc::new(label_color_map);
                let active_for_list = active_id;

                let vlist = uniform_list(
                    "sidebar-threads-uniform-list",
                    item_count,
                    move |range, window, cx| {
                        let list_win_active = window.is_window_active();
                        let mut out = Vec::with_capacity(range.len());
                        for idx in range {
                            let Some(entry) = entries_rc.get(idx) else {
                                continue;
                            };
                            match entry {
                                SidebarEntry::Thread(th) => {
                                    let is_active =
                                        active_for_list.as_deref() == Some(th.id.as_str());
                                    let t_labels = resolve_label_colors(&th.label_ids, &labels_rc);
                                    out.push(render_thread_row(
                                        ThreadRowProps {
                                            thread: th,
                                            active: is_active,
                                            win_active: list_win_active,
                                            label_colors: &t_labels,
                                            id_prefix: "th",
                                            from_search: false,
                                            pal,
                                            lang,
                                        },
                                        cx,
                                    ));
                                }
                                SidebarEntry::StrangersGroup {
                                    count,
                                    unread,
                                    last_ts,
                                    pinned,
                                } => {
                                    out.push(render_strangers_group_row(
                                        *count, *unread, *last_ts, *pinned, pal, lang, cx,
                                    ));
                                }
                            }
                        }
                        out
                    },
                )
                .track_scroll(&self.thread_scroll)
                .flex_1()
                .w_full()
                .h_full();

                let scrollbar = Scrollbar::vertical(&self.thread_scroll);
                list_col = list_col.child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(vlist)
                        .child(scrollbar),
                );
            }

            list_col.into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(head)
            .child(body)
            .into_any_element()
    }
}

impl Render for SidebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::cloned(cx);
        let (lang, pal) = {
            let st = reg.settings.read(cx);
            (st.lang(), palette_of(st))
        };
        let (rail_tab, viewport, compact_layout) = {
            let o = reg.overlay.read(cx);
            (o.rail_tab, o.viewport, o.compact_layout)
        };
        let session_hidden = {
            let s = reg.session.read(cx);
            s.app_locked || !s.logged_in
        };
        if rail_tab != self.last_rail_tab {
            self.last_rail_tab = rail_tab;
            self.filter_open = false;
            self.more_menu_open = false;
            if rail_tab != MainTab::Messages {
                self.clear_pin_search_state(window, cx);
            }
        }
        if session_hidden {
            self.clear_pin_search_state(window, cx);
        }
        let (sync_prog, store_search, store_search_open) = {
            let conv = reg.conversation.read(cx);
            (
                conv.sync_progress.clone(),
                conv.search.clone(),
                conv.search_open,
            )
        };

        if store_search_open && !self.last_search_open {
            let fh = self.search_input.focus_handle(cx);
            window.focus(&fh, cx);
        }
        self.last_search_open = store_search_open;

        if self.last_lang != lang {
            self.last_lang = lang;
            let search_ph = t(lang, "Tìm kiếm", "Search");
            self.search_input
                .update(cx, |st, cx| st.set_placeholder(search_ph, window, cx));
        }

        if store_search != self.last_search_sync {
            self.last_search_sync = store_search.clone();
            self.search_input
                .update(cx, |st, cx| st.set_value(store_search, window, cx));
        }

        let win_active = window.is_window_active();
        let main_pane: AnyElement = match rail_tab {
            MainTab::Contacts => self.render_contacts_sidebar(pal, lang, cx),
            MainTab::Notifications => self.render_notifications_pane(pal, lang, cx),
            MainTab::Trash => self.render_trash_pane(pal, lang, cx),
            MainTab::Messages => self.render_threads_pane(win_active, pal, lang, cx),
        };

        let live_vw = f64::from(window.viewport_size().width);
        let effective_vw = if live_vw > 100.0 { live_vw } else { viewport.0 };
        let sidebar_w = if compact_layout {
            if effective_vw < 600.0 {
                (effective_vw as f32 - 84.0).clamp(200.0, 324.0)
            } else {
                (effective_vw as f32 - 64.0 - 44.0).clamp(SIDEBAR_COMPACT_WIDTH_PX, 324.0)
            }
        } else if effective_vw < 1060.0 {
            286.0
        } else {
            SIDEBAR_WIDTH_PX
        };

        let mut root = div()
            .id("main-sidebar")
            .w(px(sidebar_w))
            .h_full()
            .flex_shrink_0()
            .rounded(px(Radius::PANEL))
            .bg(pal.bg2)
            .border_1()
            .border_color(if compact_layout {
                pal.border_strong
            } else {
                pal.border
            })
            .when(compact_layout, |d| {
                d.shadow(Elevation::floating_panel(pal.is_dark))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.filter_open || this.more_menu_open {
                        this.filter_open = false;
                        this.more_menu_open = false;
                        cx.notify();
                    }
                }),
            )
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(main_pane);

        if sync_prog.running {
            let strip_lbl = if sync_prog.messages > 0 {
                if lang.is_en() {
                    format!(
                        "Syncing · {} msgs ({}%)",
                        sync_prog.messages, sync_prog.percent
                    )
                } else {
                    format!(
                        "Đang đồng bộ · {} tin ({}%)",
                        sync_prog.messages, sync_prog.percent
                    )
                }
            } else if !sync_prog.status.trim().is_empty() {
                sync_prog.status
            } else {
                t(lang, "Đang đồng bộ tin nhắn…", "Syncing messages…").to_string()
            };
            let has_real_progress = sync_prog.messages > 0 || sync_prog.round_done > 0;
            let pct = (sync_prog.percent as f32 / 100.0).clamp(0.04, 1.0);
            let mut sync_strip = div()
                .id("sidebar-sync-strip")
                .w_full()
                .flex_shrink_0()
                .px(px(12.0))
                .py(px(8.0))
                .rounded_b(px(Radius::PANEL - 1.0))
                .bg(pal.surface)
                .border_t_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(5.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface2))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::Sync);
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon(IconKind::Sync, 13.0, pal.accent_fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pal.fs(TypeScale::CAPTION))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text2)
                                .truncate()
                                .child(strip_lbl),
                        ),
                );
            if has_real_progress {
                sync_strip = sync_strip.child(
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded_full()
                        .bg(pal.surface3)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(relative(pct))
                                .rounded_full()
                                .bg(pal.accent),
                        ),
                );
            }
            root = root.child(sync_strip);
        }

        root
    }
}
