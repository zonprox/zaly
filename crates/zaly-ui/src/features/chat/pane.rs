//! Center chat pane entity (`ChatPaneView`): virtualized message stream, typing pill, and overlays.

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, Entity, ExternalPaths, Focusable,
    FollowMode, FontWeight, ListAlignment, ListOffset, ListScrollEvent, ListState, MouseButton,
    Pixels, Render, SharedString, Subscription, Window, div, ease_out_quint, list, px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::stores::chat::MSG_WINDOW_KEEP;
use zaly_state::{ActiveMenu, AppEvent, AppRegistry, actions};

use crate::design::format::{local_offset_for, now_ms};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::palette_of;
use crate::design::tokens::{Elevation, Radius};

use super::bubbles::render_message_row;
use super::header::ChatHeaderProps;
use super::pane_extras::{
    ChatListEntry, active_upload, msg_boundary_key, render_chat_menu, render_e2ee_banner,
    render_empty_entry, render_empty_pane, render_load_older_entry, render_multi_select_bar,
    render_upload_entry, resolve_prepended_anchor_index, resolve_scroll_anchor_from_entries,
};
use super::rows::{Row, build_rows, is_undecryptable_e2ee};
use super::wallpaper::render_wallpaper_backdrop;

type UploadProgressPair = (i64, i64);
type ChatEntriesCacheKey = (
    String,
    usize,
    String,
    String,
    bool,
    bool,
    bool,
    Option<UploadProgressPair>,
);

/// Center chat pane view (GPUI Entity).
pub struct ChatPaneView {
    pub(super) chat_search_input: Entity<InputState>,
    list_state: ListState,
    pub(super) search_list_open: bool,
    pub(super) search_sender_open: bool,
    pub(super) pinned_expanded: bool,
    last_search_open: bool,
    last_active_tid: Option<String>,
    prev_entry_count: usize,
    prev_has_older: bool,
    prev_first_msg_id: String,
    cached_entries_key: ChatEntriesCacheKey,
    cached_entries: Rc<Vec<ChatListEntry>>,
    scroll_anchor: Option<(String, i64, Pixels)>,
    is_scrolled_up: bool,
    e2ee_banner_dismissed: HashSet<String>,
    _subscriptions: Vec<Subscription>,
}

fn msg_anchor_key(m: &domain::Message) -> String {
    if !m.id.is_empty() {
        m.id.clone()
    } else {
        m.cli_id.clone()
    }
}

impl ChatPaneView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let placeholder = t(
            lang,
            "Tìm tin nhắn trong hội thoại này…",
            "Search messages in this conversation…",
        );
        let chat_search_input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));

        let list_state = ListState::new(0, ListAlignment::Bottom, px(320.0));
        list_state.set_follow_mode(FollowMode::Tail);

        let weak_self = cx.entity().downgrade();
        list_state.set_scroll_handler(move |ev: &ListScrollEvent, _window, cx| {
            let near_bottom = ev.is_following_tail || !ev.is_scrolled;
            let should_load_older = !near_bottom && ev.visible_range.start <= 2 && ev.count >= 10;
            let visible_start = ev.visible_range.start;

            let _ = weak_self.update(cx, |this, cx| {
                if !near_bottom {
                    // `ListState::scroll` invokes `scroll_handler` while `list_state.0` is mutably
                    // borrowed; capture an immediate item-level anchor from `ev.visible_range`
                    // without borrowing `list_state`, then refine the pixel offset via `cx.defer`.
                    let msgs = &AppRegistry::get(cx).chat.read(cx).messages;
                    this.capture_scroll_anchor_at(
                        ListOffset {
                            item_ix: visible_start,
                            offset_in_item: px(0.0),
                        },
                        msgs,
                    );
                } else {
                    this.scroll_anchor = None;
                }
                if this.is_scrolled_up != !near_bottom {
                    this.is_scrolled_up = !near_bottom;
                    cx.notify();
                }
            });

            if !near_bottom {
                let weak_anchor = weak_self.clone();
                cx.defer(move |cx| {
                    let _ = weak_anchor.update(cx, |this, cx| {
                        if !this.list_state.is_following_tail() {
                            let msgs = &AppRegistry::get(cx).chat.read(cx).messages;
                            this.capture_scroll_anchor(msgs);
                        } else {
                            this.scroll_anchor = None;
                        }
                    });
                });
            }

            let reg = AppRegistry::cloned(cx);
            if should_load_older {
                let can_load = {
                    let c = reg.chat.read(cx);
                    c.has_older && !c.load_older_busy && !c.loading_chat && c.messages.len() >= 10
                };
                if can_load {
                    actions::chat::load_older(cx);
                }
            }

            let mut should_load_newer = false;
            let (trimmed, returned_bottom) = reg.chat.update(cx, |c, cx| {
                if c.has_newer {
                    let near_bottom_edge =
                        near_bottom || (ev.count >= 10 && ev.visible_range.end + 2 >= ev.count);
                    if near_bottom_edge
                        && !c.load_newer_busy
                        && !c.loading_chat
                        && !c.messages.is_empty()
                    {
                        should_load_newer = true;
                    }
                    if c.at_bottom {
                        c.at_bottom = false;
                        cx.notify();
                    }
                    return (false, false);
                }
                let was_away = !c.at_bottom;
                let mut changed = c.at_bottom != near_bottom || (near_bottom && c.unread_below > 0);
                let mut trimmed = false;
                c.at_bottom = near_bottom;
                if near_bottom {
                    c.unread_below = 0;
                    if was_away
                        && !c.select_mode
                        && actions::chat_helpers::trim_messages_vec_to_window(
                            &mut c.messages,
                            MSG_WINDOW_KEEP,
                        )
                    {
                        c.has_older = true;
                        changed = true;
                        trimmed = true;
                    }
                }
                if changed {
                    cx.notify();
                }
                (trimmed, near_bottom && was_away)
            });

            if should_load_newer {
                actions::chat::load_newer(cx);
            }

            if returned_bottom {
                actions::chat::mark_active_read_now(cx);
            }
            if trimmed {
                let weak_defer = weak_self.clone();
                cx.defer(move |cx| {
                    let _ = weak_defer.update(cx, |this, cx| {
                        this.list_state.set_follow_mode(FollowMode::Tail);
                        this.list_state.scroll_to_end();
                        cx.notify();
                    });
                });
            }
        });

        let mut subscriptions = Vec::new();

        let sub_input = cx.subscribe_in(
            &chat_search_input,
            window,
            |this, input, event: &InputEvent, _window, cx| match event {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    let has_filter = !AppRegistry::get(cx)
                        .chat
                        .read(cx)
                        .chat_search_filter
                        .is_default();
                    this.search_list_open = !q.trim().is_empty() || has_filter;
                    actions::chat_search::run_chat_search(q, cx);
                }
                InputEvent::PressEnter { shift, .. } => {
                    let delta = if *shift { -1 } else { 1 };
                    actions::chat_search::chat_search_step(delta, cx);
                }
                _ => {}
            },
        );
        subscriptions.push(sub_input);

        let sub_chat_events =
            cx.subscribe(&reg.chat, |this, _chat, event: &AppEvent, cx| match event {
                AppEvent::ScrollChatBottom => {
                    this.is_scrolled_up = false;
                    this.list_state.set_follow_mode(FollowMode::Tail);
                    this.list_state.scroll_to_end();
                    cx.notify();
                }
                AppEvent::ScrollChatToIndex(msg_idx) => {
                    let offset = local_offset_for(Some(cx));
                    let reg = AppRegistry::get(cx);
                    let is_group = reg
                        .conversation
                        .read(cx)
                        .active_thread()
                        .is_some_and(|th| th.group);
                    let (has_older, rows) = {
                        let c = reg.chat.read(cx);
                        (c.has_older, build_rows(&c.messages, is_group, offset))
                    };
                    if let Some(pos) = rows.iter().position(|r| match r {
                        Row::Msg { idx, run, .. } => *idx == *msg_idx || run.contains(msg_idx),
                        Row::E2eeGroup { indices, .. } => indices.contains(msg_idx),
                        _ => false,
                    }) {
                        let target_ix = 1 + usize::from(has_older) + pos;
                        this.list_state.pause_following_tail();
                        this.list_state.scroll_to_reveal_item(target_ix);
                    }
                    cx.notify();
                }
                AppEvent::StateChanged => {
                    cx.notify();
                }
                _ => {}
            });
        subscriptions.push(sub_chat_events);

        subscriptions.push(cx.observe(&reg.chat, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&reg.conversation, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&reg.overlay, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&reg.info, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&reg.settings, |_, _, cx| cx.notify()));

        Self {
            chat_search_input,
            list_state,
            search_list_open: false,
            search_sender_open: false,
            pinned_expanded: false,
            last_search_open: false,
            last_active_tid: None,
            prev_entry_count: 0,
            prev_has_older: false,
            prev_first_msg_id: String::new(),
            cached_entries_key: (
                String::new(),
                0,
                String::new(),
                String::new(),
                false,
                false,
                false,
                None,
            ),
            cached_entries: Rc::new(Vec::new()),
            scroll_anchor: None,
            is_scrolled_up: false,
            e2ee_banner_dismissed: HashSet::new(),
            _subscriptions: subscriptions,
        }
    }

    fn capture_scroll_anchor(&mut self, messages: &[domain::Message]) {
        let top = self.list_state.logical_scroll_top();
        self.capture_scroll_anchor_at(top, messages);
    }

    fn capture_scroll_anchor_at(&mut self, top: ListOffset, messages: &[domain::Message]) {
        if let Some(anchor) =
            resolve_scroll_anchor_from_entries(top, &self.cached_entries, messages)
        {
            self.scroll_anchor = Some(anchor);
        }
    }

    fn resolve_scroll_anchor_ix(&self, messages: &[domain::Message]) -> Option<(usize, Pixels)> {
        let (anchor_key, anchor_ts, off_px) = self.scroll_anchor.as_ref()?;
        let target_msg_idx = if !anchor_key.is_empty() {
            messages
                .iter()
                .position(|m| msg_anchor_key(m) == *anchor_key)
        } else {
            None
        }
        .or_else(|| {
            (*anchor_ts > 0)
                .then(|| messages.iter().position(|m| m.ts >= *anchor_ts))
                .flatten()
        })?;
        self.cached_entries
            .iter()
            .position(|entry| match entry {
                ChatListEntry::Row(Row::Msg { idx, run, .. }) => {
                    *idx == target_msg_idx || run.contains(&target_msg_idx)
                }
                _ => false,
            })
            .map(|ix| (ix, *off_px))
    }

    fn sync_local_ui_state(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let reg = AppRegistry::get(cx);
        let active = reg.conversation.read(cx).active.clone();
        let search_open = reg.chat.read(cx).chat_search_open;
        let thread_switched = active != self.last_active_tid;
        if thread_switched {
            self.last_active_tid = active;
            self.pinned_expanded = false;
            self.search_list_open = false;
            self.search_sender_open = false;
            self.is_scrolled_up = false;
            self.scroll_anchor = None;
            self.prev_entry_count = 0;
            self.prev_has_older = false;
            self.prev_first_msg_id.clear();
            self.chat_search_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
            });
        }
        if search_open && !self.last_search_open {
            let fh = self.chat_search_input.focus_handle(cx);
            window.focus(&fh, cx);
            actions::chat_search::load_chat_search_senders(cx);
        } else if !search_open && self.last_search_open {
            self.search_list_open = false;
            self.search_sender_open = false;
            self.chat_search_input.update(cx, |inp, cx| {
                inp.set_value("", window, cx);
            });
        }
        self.last_search_open = search_open;
        thread_switched
    }

    /// Build the full chat pane, accepting the `composer` slot and floating `picker` slot.
    pub fn render_pane(
        &mut self,
        composer: AnyElement,
        picker: Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let thread_switched = self.sync_local_ui_state(window, cx);
        let reg = AppRegistry::cloned(cx);

        let (
            lang,
            pal,
            active_tid,
            active_thread,
            loading_chat,
            has_older,
            has_newer,
            load_older_busy,
            chat_search_open,
            chat_menu_open,
            show_info,
            pinned,
            pinned_hidden,
            pinned_index,
            select_mode,
            typing,
            upload_pair,
            unread_below,
            at_bottom_store,
            member_total,
            msg_count,
            first_msg_id,
            last_msg_id,
            compact_layout,
            wallpaper_cfg,
            send_allowed,
        ) = {
            let c = reg.chat.read(cx);
            let conv = reg.conversation.read(cx);
            let info = reg.info.read(cx);
            let ov = reg.overlay.read(cx);
            let sett = reg.settings.read(cx);
            let sess = reg.session.read(cx);
            let pal = palette_of(sett);
            let th = conv.active_thread().cloned();
            let tid = conv.active.clone();
            let typing = c.typing_until > now_ms() as u64;
            let member_total = {
                let th_m = th.as_ref().map(|x| x.member).unwrap_or(0);
                let gi_m = if tid.as_deref() == Some(info.group_info.id.as_str()) {
                    info.group_info.total
                } else {
                    0
                };
                gi_m.max(th_m)
            };
            let first_msg_id = c.messages.first().map(msg_boundary_key).unwrap_or_default();
            let last_msg_id = c
                .messages
                .last()
                .map(|m| format!("{}:{}:{}:{}", m.id, m.cli_id, m.ts, m.kind))
                .unwrap_or_default();
            let send_allowed =
                actions::chat_send::can_send_in_thread(conv, info, sess.effective_uid());
            (
                reg.lang(cx),
                pal,
                tid,
                th,
                c.loading_chat,
                c.has_older,
                c.has_newer,
                c.load_older_busy,
                c.chat_search_open,
                ov.active_menu == Some(ActiveMenu::ChatHeader),
                info.show_info,
                info.pinned.clone(),
                info.pinned_hidden,
                info.pinned_index,
                c.select_mode,
                typing,
                active_upload(c),
                c.unread_below,
                c.at_bottom,
                member_total,
                c.messages.len(),
                first_msg_id,
                last_msg_id,
                ov.compact_layout,
                sett.shell_settings.wallpaper.clone(),
                send_allowed,
            )
        };

        let flags = AntiPeekFlags::from_app(cx);
        let Some(tid) = active_tid else {
            return render_empty_pane(compact_layout, lang, pal, window, cx);
        };

        let is_group = active_thread.as_ref().is_some_and(|x| x.group);
        let is_oa = active_thread.as_ref().is_some_and(|x| x.oa);
        let is_cloud = active_thread.as_ref().is_some_and(|x| x.cloud)
            || reg.resolve_cloud_id(cx).as_deref() == Some(tid.as_str());

        let header = self.render_header(
            ChatHeaderProps {
                tid: &tid,
                thread: active_thread.as_ref(),
                is_group,
                is_oa,
                is_cloud,
                typing,
                member_total,
                loading_chat,
                chat_search_open,
                chat_menu_open,
                show_info,
                lang,
                pal,
            },
            cx,
        );

        let search_bar = if chat_search_open {
            Some(self.render_search_bar(lang, pal, cx))
        } else {
            None
        };

        let (pinned_bar, pinned_dropdown) = if !pinned.is_empty() && !pinned_hidden {
            let (bar, drop) = self.render_pinned_bar(&pinned, pinned_index, lang, pal, cx);
            (Some(bar), drop)
        } else {
            (None, None)
        };

        let e2ee_count = {
            let c = reg.chat.read(cx);
            c.messages
                .iter()
                .filter(|m| is_undecryptable_e2ee(m))
                .count()
        };
        let e2ee_banner = if e2ee_count > 0 && !self.e2ee_banner_dismissed.contains(&tid) {
            let tid_dis = tid.clone();
            let view_dis = cx.entity().clone();
            Some(render_e2ee_banner(e2ee_count, lang, pal, move |_, cx| {
                let tid_c = tid_dis.clone();
                view_dis.update(cx, |this, cx| {
                    this.e2ee_banner_dismissed.insert(tid_c);
                    cx.notify();
                });
            }))
        } else {
            None
        };

        let cache_key = (
            tid.clone(),
            msg_count,
            first_msg_id.clone(),
            last_msg_id,
            is_group,
            has_older,
            loading_chat,
            upload_pair,
        );
        let entries_rebuilt = self.cached_entries_key != cache_key;
        if entries_rebuilt {
            let offset = local_offset_for(Some(cx));
            let rows = {
                let c = reg.chat.read(cx);
                build_rows(&c.messages, is_group, offset)
            };
            let mut entries: Vec<ChatListEntry> = Vec::with_capacity(rows.len() + 4);
            entries.push(ChatListEntry::TopPad);
            if has_older {
                entries.push(ChatListEntry::LoadOlder);
            }
            if rows.is_empty() {
                entries.push(ChatListEntry::Empty);
            } else {
                for r in rows {
                    entries.push(ChatListEntry::Row(r));
                }
            }
            if let Some((done, tot)) = upload_pair {
                entries.push(ChatListEntry::Upload { done, tot });
            }
            entries.push(ChatListEntry::BottomPad);
            self.cached_entries = Rc::new(entries);
            self.cached_entries_key = cache_key;
        }

        let total_entries = self.cached_entries.len();
        let old_len = self.list_state.item_count();
        let prepended_older = !thread_switched
            && !first_msg_id.is_empty()
            && !self.prev_first_msg_id.is_empty()
            && first_msg_id != self.prev_first_msg_id
            && total_entries > old_len
            && old_len > 0;

        if thread_switched || (self.prev_entry_count <= 3 && msg_count > 0 && at_bottom_store) {
            self.list_state.reset(total_entries);
            self.list_state.set_follow_mode(FollowMode::Tail);
            self.list_state.scroll_to_end();
            self.is_scrolled_up = false;
        } else if prepended_older {
            let (insert_at, added) = if self.prev_has_older == has_older {
                let ins = 1 + usize::from(has_older);
                let add = total_entries - old_len;
                self.list_state.splice(ins..ins, add);
                (ins, add)
            } else if self.prev_has_older && !has_older {
                let add = total_entries + 1 - old_len;
                self.list_state.splice(1..2, add);
                (1, add)
            } else {
                let add = total_entries - old_len;
                self.list_state.splice(1..1, add);
                (1, add)
            };
            let anchor_ix = resolve_prepended_anchor_index(
                &reg.chat.read(cx).messages,
                &self.cached_entries,
                &self.prev_first_msg_id,
            )
            .unwrap_or_else(|| (insert_at + added).min(total_entries.saturating_sub(1)));
            self.list_state.scroll_to(ListOffset {
                item_ix: anchor_ix,
                offset_in_item: px(0.0),
            });
        } else if total_entries != old_len
            || (entries_rebuilt && !self.list_state.is_following_tail() && old_len > 0)
        {
            if self.list_state.is_following_tail() {
                self.list_state.splice(0..old_len, total_entries);
                self.list_state.set_follow_mode(FollowMode::Tail);
                self.list_state.scroll_to_end();
            } else {
                if total_entries > old_len && old_len > 0 {
                    let tail_start = old_len.saturating_sub(1);
                    let new_tail = total_entries - tail_start;
                    self.list_state.splice(tail_start..old_len, new_tail);
                } else if total_entries != old_len {
                    self.list_state.splice(0..old_len, total_entries);
                }
                if let Some((anchor_ix, offset_in_item)) =
                    self.resolve_scroll_anchor_ix(&reg.chat.read(cx).messages)
                {
                    self.list_state.scroll_to(ListOffset {
                        item_ix: anchor_ix,
                        offset_in_item,
                    });
                }
            }
        }
        if !self.list_state.is_following_tail() {
            self.capture_scroll_anchor(&reg.chat.read(cx).messages);
        } else {
            self.scroll_anchor = None;
        }
        self.prev_entry_count = total_entries;
        self.prev_has_older = has_older;
        self.prev_first_msg_id = first_msg_id;

        let entries_rc = self.cached_entries.clone();
        let msg_list = list(self.list_state.clone(), move |ix, window, cx| {
            let Some(entry) = entries_rc.get(ix) else {
                return div().into_any_element();
            };
            match entry {
                ChatListEntry::TopPad => div().w_full().h(px(16.0)).into_any_element(),
                ChatListEntry::BottomPad => div().w_full().h(px(14.0)).into_any_element(),
                ChatListEntry::LoadOlder => render_load_older_entry(load_older_busy, lang, pal),
                ChatListEntry::Empty => render_empty_entry(loading_chat, lang, pal),
                ChatListEntry::Row(r) => render_message_row(r, is_group, pal, window, cx),
                ChatListEntry::Upload { done, tot } => render_upload_entry(*done, *tot, lang, pal),
            }
        })
        .w_full()
        .h_full();

        let show_jump_bottom =
            (self.is_scrolled_up || !at_bottom_store || unread_below > 0 || has_newer)
                && msg_count > 0;

        let [thumb_bg, thumb_hover, thumb_active] = pal.typing_dots();
        let chat_scrollbar = Scrollbar::vertical(&self.list_state)
            .id("chat-msg-scrollbar")
            .mode(ScrollbarMode::Always)
            .styles(move |styles| {
                styles
                    .track(|s| s.bg(gpui::transparent_black()))
                    .thumb(move |s| s.bg(thumb_bg))
                    .thumb_hover(move |s| s.bg(thumb_hover))
                    .thumb_active(move |s| s.bg(thumb_active))
            });

        let has_pinned = pinned_bar.is_some();
        let mut stream_stage = div()
            .id("chat-stream-stage")
            .group("prv-chat-pane")
            .hover(|s| s)
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .when(has_pinned, |el| el.pt(px(12.0)))
            .bg(gpui::transparent_black())
            .overflow_hidden()
            .child(msg_list)
            .child(chat_scrollbar);

        if let Some(bar) = search_bar {
            stream_stage = stream_stage.child(bar);
        }
        if let Some(drop_el) = pinned_dropdown {
            stream_stage = stream_stage.child(drop_el);
        }

        if show_jump_bottom {
            let tid_latest = tid.clone();
            stream_stage = stream_stage.child(
                div()
                    .id("chat-to-bottom-fab")
                    .absolute()
                    .right(px(16.0))
                    .bottom(px(14.0))
                    .h(px(36.0))
                    .px(px(11.0))
                    .rounded_full()
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.is_scrolled_up = false;
                        let reg = AppRegistry::cloned(cx);
                        if reg.chat.read(cx).has_newer {
                            this.list_state.set_follow_mode(FollowMode::Tail);
                            actions::chat::load_chat(tid_latest.clone(), cx);
                            this.list_state.scroll_to_end();
                            cx.notify();
                            return;
                        }
                        reg.chat.update(cx, |c, cx| {
                            c.at_bottom = true;
                            c.unread_below = 0;
                            if !c.select_mode
                                && actions::chat_helpers::trim_messages_vec_to_window(
                                    &mut c.messages,
                                    MSG_WINDOW_KEEP,
                                )
                            {
                                c.has_older = true;
                            }
                            c.scroll_seq = c.scroll_seq.wrapping_add(1);
                            cx.notify();
                        });
                        actions::chat::mark_active_read_now(cx);
                        this.list_state.set_follow_mode(FollowMode::Tail);
                        this.list_state.scroll_to_end();
                        cx.notify();
                    }))
                    .when(has_newer && unread_below == 0, |el| {
                        el.child(
                            div()
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .child(t(lang, "Mới nhất", "Latest")),
                        )
                    })
                    .when(unread_below > 0, |el| {
                        el.child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded_full()
                                .bg(pal.accent)
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.accent_ink)
                                .child(if unread_below > 99 {
                                    "99+".to_string()
                                } else {
                                    unread_below.to_string()
                                }),
                        )
                    })
                    .child(icon(IconKind::ChevronDown, 16.0, pal.text)),
            );
        }

        if typing {
            let typing_title = active_thread
                .as_ref()
                .map(|x| x.name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_default();
            if !typing_title.is_empty() {
                let typing_text = if lang.is_en() {
                    format!("{typing_title} is typing")
                } else {
                    format!("{typing_title} đang soạn tin")
                };
                let masked_typing = if lang.is_en() {
                    "•••••• is typing"
                } else {
                    "•••••• đang soạn tin"
                };
                let typing_lbl = mask_text_dots(
                    div()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .child(typing_text)
                        .into_any_element(),
                    masked_typing,
                    flags.hide_names,
                    "prv-chat-pane",
                    12.0,
                    pal.accent_fg,
                );
                let dot_color = pal.accent2;
                let make_dot = |idx: usize, phase_shift: f32| -> AnyElement {
                    let dot = div().size(px(5.0)).rounded_full().bg(dot_color);
                    if pal.reduce_motion {
                        dot.opacity(0.65).into_any_element()
                    } else {
                        dot.with_animation(
                            SharedString::from(format!("chat-typing-dot-{idx}")),
                            Animation::new(Duration::from_millis(1050)).repeat(),
                            move |el, delta| {
                                let t_phase = (delta - phase_shift).rem_euclid(1.0);
                                let wave = if t_phase < 0.45 {
                                    (t_phase / 0.45 * std::f32::consts::PI).sin()
                                } else {
                                    0.0
                                };
                                el.mb(px(wave * 3.5)).opacity(0.32 + 0.68 * wave)
                            },
                        )
                        .into_any_element()
                    }
                };
                let typing_pill = div()
                    .id("chat-typing-floating")
                    .absolute()
                    .left(px(16.0))
                    .bottom(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(5.0))
                    .rounded_full()
                    .bg(pal.glass)
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow(Elevation::floating_pill(pal.is_dark))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(3.0))
                            .h(px(10.0))
                            .child(make_dot(0, 0.0))
                            .child(make_dot(1, 0.16))
                            .child(make_dot(2, 0.32)),
                    )
                    .child(typing_lbl);
                stream_stage = stream_stage.child(if pal.reduce_motion {
                    typing_pill.into_any_element()
                } else {
                    typing_pill
                        .with_animation(
                            "chat-typing-pill-enter",
                            Animation::new(Duration::from_millis(160))
                                .with_easing(ease_out_quint()),
                            |el, delta| el.opacity(0.2 + 0.8 * delta).mb(px(-(1.0 - delta) * 4.0)),
                        )
                        .into_any_element()
                });
            }
        }

        if !send_allowed && reg.picker.read(cx).sticker_open {
            cx.defer(|cx| {
                AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                    if p.sticker_open {
                        p.sticker_open = false;
                        cx.notify();
                    }
                });
            });
        }

        if send_allowed && let Some(picker_el) = picker {
            stream_stage = stream_stage.child(
                gpui::deferred(
                    div()
                        .absolute()
                        .bottom(px(8.0))
                        .left(px(12.0))
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(picker_el),
                )
                .with_priority(20),
            );
        }

        let bottom_bar: AnyElement = if select_mode {
            render_multi_select_bar(lang, pal, cx)
        } else {
            composer
        };

        let wp_layer = render_wallpaper_backdrop(&wallpaper_cfg, &tid, pal, cx);
        let mut root = div()
            .id("chat-pane")
            .relative()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .rounded(px(Radius::PANEL))
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .bg(pal.chat_bg)
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_2().border_color(pal.accent)
            })
            .on_drop::<ExternalPaths>(move |paths, _window, cx| {
                let list: Vec<String> = paths
                    .paths()
                    .iter()
                    .map(|p| p.to_string_lossy().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                actions::chat_send::handle_dropped_or_pasted_paths(list, cx);
            })
            .on_mouse_up(MouseButton::Left, |_, _, cx| {
                actions::message::end_drag_select(cx);
            })
            .flex()
            .flex_col()
            .when_some(wp_layer, |el, wp| el.child(wp))
            .child(header)
            .when_some(pinned_bar, |el, bar| el.child(bar))
            .when_some(e2ee_banner, |el, bar| el.child(bar))
            .child(stream_stage)
            .child(bottom_bar);

        if chat_menu_open {
            root = root.child(render_chat_menu(active_thread.as_ref(), lang, pal, cx));
        }

        root.into_any_element()
    }
}

impl Render for ChatPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_pane(div().into_any_element(), None, window, cx)
    }
}

#[cfg(test)]
#[path = "pane_tests.rs"]
mod tests;
