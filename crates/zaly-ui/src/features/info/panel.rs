//! Collapsible right-hand Conversation Info panel (`InfoPanelView`).

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, FontWeight, SharedString, Subscription, Window, div, px,
};
use gpui_component::input::{InputEvent, InputState};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppEvent, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::{Elevation, Layout, Radius, TypeScale};

use super::archive::{ArchiveViewData, collect_all_links};
use super::board::GroupSectionProps;
use super::board_extras::DangerSectionProps;
use super::panel_sections::PanelHeroProps;
use super::{current_uid, group_roles, same_group_id};

pub(super) type ClickHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;

pub(super) struct SectionHeadProps {
    pub key: &'static str,
    pub title: String,
    pub right_el: Option<AnyElement>,
    pub load_todos_on_open: bool,
    pub pal: Palette,
}

type InfoLinksCacheKey = (String, usize, usize, String, i64);

/// 300px right collapsible Conversation Info panel.
pub struct InfoPanelView {
    pub(super) alias_input: Entity<InputState>,
    pub(super) group_name_input: Entity<InputState>,
    pub(super) reminder_input: Entity<InputState>,
    pub(super) todo_input: Entity<InputState>,
    pub(super) archive_search_input: Entity<InputState>,
    pub(super) archive_tab: Option<usize>,
    pub(super) collapsed: HashSet<&'static str>,
    pub(super) editing_name: bool,
    pub(super) auto_del_ttl: i64,
    pub(super) auto_del_open: bool,
    auto_del_tid: String,
    pub(super) prev_auto_del_ttl: Option<(String, i64, u64)>,
    pub(super) group_link: String,
    group_link_busy: bool,
    group_link_tid: String,
    pub(super) poll_hyd_key: String,
    info_hyd_key: (u64, String),
    last_tid: String,
    last_session_gen: u64,
    cached_links_key: Option<InfoLinksCacheKey>,
    cached_links: Vec<domain::MediaLink>,
    last_lang: Lang,
    _subs: Vec<Subscription>,
}

impl InfoPanelView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let alias_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(lang, "Nhập biệt danh…", "Enter alias…"))
        });
        let group_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(lang, "Tên nhóm mới…", "New group name…"))
        });
        let reminder_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nội dung nhắc hẹn…",
                "Reminder content…",
            ))
        });
        let todo_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(lang, "Thêm việc cần làm…", "Add a to-do…"))
        });
        let archive_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(lang, "Tìm kiếm…", "Search…")));

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.conversation, |this, conv, cx| {
            let cur_tid = conv.read(cx).active.clone().unwrap_or_default();
            if this.last_tid != cur_tid {
                this.last_tid = cur_tid;
                this.archive_tab = None;
                this.editing_name = false;
                this.auto_del_open = false;
                this.auto_del_ttl = 0;
                this.auto_del_tid.clear();
                this.prev_auto_del_ttl = None;
                this.group_link.clear();
                this.group_link_tid.clear();
                this.group_link_busy = false;
                this.cached_links_key = None;
                this.cached_links.clear();
            }
            if AppRegistry::get(cx).info.read(cx).show_info {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.overlay, |this, overlay, cx| {
            if let Some((ref pend_tid, prev_ttl, seq_before)) = this.prev_auto_del_ttl {
                let toast = &overlay.read(cx).toast;
                if toast.seq != seq_before {
                    let was_error = toast.error;
                    let same_tid = this.last_tid == *pend_tid;
                    this.prev_auto_del_ttl = None;
                    if was_error && same_tid {
                        this.auto_del_ttl = prev_ttl;
                        this.auto_del_tid.clear();
                        cx.notify();
                    }
                }
            }
        }));
        subs.push(cx.subscribe_in(
            &reg.session,
            window,
            |this, sess, ev: &AppEvent, window, cx| {
                let s = sess.read(cx);
                let session_changed = s.session_gen != this.last_session_gen;
                if matches!(ev, AppEvent::LoggedInChanged(false)) || !s.logged_in || session_changed
                {
                    this.last_session_gen = s.session_gen;
                    this.reset_session_state(window, cx);
                }
            },
        ));
        for obs in [
            cx.observe(&reg.info, |_, _, cx| cx.notify()),
            cx.observe(&reg.chat, |_, _, cx| {
                if AppRegistry::get(cx).info.read(cx).show_info {
                    cx.notify();
                }
            }),
            cx.observe(&reg.settings, |_, _, cx| {
                if AppRegistry::get(cx).info.read(cx).show_info {
                    cx.notify();
                }
            }),
            cx.observe(&reg.session, |this, sess, cx| {
                let s = sess.read(cx);
                if s.session_gen != this.last_session_gen {
                    this.last_session_gen = s.session_gen;
                    this.auto_del_tid.clear();
                    this.auto_del_ttl = 0;
                    this.auto_del_open = false;
                    this.prev_auto_del_ttl = None;
                    this.group_link.clear();
                    this.group_link_tid.clear();
                    this.group_link_busy = false;
                    this.poll_hyd_key.clear();
                    this.last_tid.clear();
                    this.cached_links_key = None;
                    this.cached_links.clear();
                }
                if AppRegistry::get(cx).info.read(cx).show_info {
                    cx.notify();
                }
            }),
        ] {
            subs.push(obs);
        }

        subs.push(cx.subscribe_in(
            &alias_input,
            window,
            |this, state, ev: &InputEvent, _, cx| {
                let val = state.read(cx).value().to_string();
                AppRegistry::cloned(cx)
                    .info
                    .update(cx, |info, _| info.alias = val);
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    actions::conv::alias_now(cx);
                    this.editing_name = false;
                    cx.notify();
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &group_name_input,
            window,
            |this, state, ev: &InputEvent, _, cx| {
                let val = state.read(cx).value().to_string();
                AppRegistry::cloned(cx)
                    .info
                    .update(cx, |info, _| info.group_name_draft = val);
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    actions::group::rename_group_now(cx);
                    this.editing_name = false;
                    cx.notify();
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &reminder_input,
            window,
            |_this, state, ev: &InputEvent, window, cx| {
                let val = state.read(cx).value().to_string();
                AppRegistry::cloned(cx)
                    .info
                    .update(cx, |info, _| info.reminder_title = val);
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    actions::productivity::reminder_now(cx);
                    state.update(cx, |inp, cx| inp.set_value("", window, cx));
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &todo_input,
            window,
            |this, state, ev: &InputEvent, window, cx| {
                let val = state.read(cx).value().to_string();
                AppRegistry::cloned(cx)
                    .info
                    .update(cx, |info, _| info.todo_draft = val);
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_todo(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &archive_search_input,
            window,
            |_this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));

        let mut collapsed = HashSet::new();
        collapsed.insert("reminders");
        collapsed.insert("todos");

        let init_session_gen = reg.session.read(cx).session_gen;
        Self {
            alias_input,
            group_name_input,
            reminder_input,
            todo_input,
            archive_search_input,
            archive_tab: None,
            collapsed,
            editing_name: false,
            auto_del_ttl: 0,
            auto_del_open: false,
            auto_del_tid: String::new(),
            prev_auto_del_ttl: None,
            group_link: String::new(),
            group_link_busy: false,
            group_link_tid: String::new(),
            poll_hyd_key: String::new(),
            info_hyd_key: (0, String::new()),
            last_tid: String::new(),
            last_session_gen: init_session_gen,
            cached_links_key: None,
            cached_links: Vec::new(),
            last_lang: lang,
            _subs: subs,
        }
    }

    fn reset_session_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.archive_tab = None;
        self.editing_name = false;
        self.auto_del_ttl = 0;
        self.auto_del_open = false;
        self.auto_del_tid.clear();
        self.prev_auto_del_ttl = None;
        self.group_link.clear();
        self.group_link_busy = false;
        self.group_link_tid.clear();
        self.poll_hyd_key.clear();
        self.info_hyd_key = (self.last_session_gen, String::new());
        self.last_tid.clear();
        self.cached_links_key = None;
        self.cached_links.clear();
        for inp in [
            &self.alias_input,
            &self.group_name_input,
            &self.reminder_input,
            &self.todo_input,
            &self.archive_search_input,
        ] {
            inp.update(cx, |st, cx| st.set_value("", window, cx));
        }
        cx.notify();
    }

    fn sync_placeholders(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        if self.last_lang == lang {
            return;
        }
        self.last_lang = lang;
        self.alias_input.update(cx, |st, cx| {
            st.set_placeholder(t(lang, "Nhập biệt danh…", "Enter alias…"), window, cx);
        });
        self.group_name_input.update(cx, |st, cx| {
            st.set_placeholder(t(lang, "Tên nhóm mới…", "New group name…"), window, cx);
        });
        self.reminder_input.update(cx, |st, cx| {
            st.set_placeholder(
                t(lang, "Nội dung nhắc hẹn…", "Reminder content…"),
                window,
                cx,
            );
        });
        self.todo_input.update(cx, |st, cx| {
            st.set_placeholder(t(lang, "Thêm việc cần làm…", "Add a to-do…"), window, cx);
        });
        self.archive_search_input.update(cx, |st, cx| {
            st.set_placeholder(t(lang, "Tìm kiếm…", "Search…"), window, cx);
        });
    }

    pub(super) fn submit_todo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let content = self.todo_input.read(cx).value().trim().to_string();
        if content.is_empty() {
            return;
        }
        let tid = AppRegistry::get(cx).conversation.read(cx).active.clone();
        actions::productivity::todo_create_now(content, tid, cx);
        self.todo_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
    }

    fn fetch_auto_delete_if_needed(&mut self, tid: &str, cx: &mut Context<Self>) {
        if tid.is_empty() || self.auto_del_tid == tid {
            return;
        }
        self.auto_del_tid = tid.to_string();
        let tid_check = tid.to_string();
        let this = cx.weak_entity();
        actions::conv::fetch_auto_delete_ttl(
            tid.to_string(),
            move |ttl, cx| {
                let _ = this.update(cx, |view, cx| {
                    if view.auto_del_tid == tid_check {
                        view.auto_del_ttl = ttl;
                        cx.notify();
                    }
                });
            },
            cx,
        );
    }

    pub(super) fn run_group_link_action(
        &mut self,
        gid: String,
        action: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.group_link_busy || gid.is_empty() {
            return;
        }
        self.group_link_busy = true;
        self.group_link_tid = gid.clone();
        let gid_check = gid.clone();
        cx.notify();
        let this = cx.weak_entity();
        actions::group::run_group_link_action(
            gid,
            action,
            move |res_opt, cx| {
                let reg = AppRegistry::cloned(cx);
                let _ = this.update(cx, |view, cx| {
                    if view.group_link_tid != gid_check {
                        return;
                    }
                    view.group_link_busy = false;
                    if let Some(res) = res_opt {
                        let lang = reg.lang(cx);
                        match res {
                            Ok(link) => match action {
                                "disable" => {
                                    view.group_link.clear();
                                    reg.show_toast(
                                        t(
                                            lang,
                                            "Đã tắt link tham gia nhóm",
                                            "Disabled group invite link",
                                        ),
                                        false,
                                        cx,
                                    );
                                }
                                "new" => {
                                    view.group_link = link;
                                    reg.show_toast(
                                        t(
                                            lang,
                                            "Đã tạo link tham gia mới",
                                            "Created new group invite link",
                                        ),
                                        false,
                                        cx,
                                    );
                                }
                                _ => {
                                    if link.is_empty() {
                                        reg.show_toast(
                                            t(
                                                lang,
                                                "Nhóm chưa bật link tham gia",
                                                "Group invite link is not enabled",
                                            ),
                                            false,
                                            cx,
                                        );
                                    } else {
                                        view.group_link = link;
                                    }
                                }
                            },
                            Err(e) => reg.show_toast(e, true, cx),
                        }
                    }
                    cx.notify();
                });
            },
            cx,
        );
    }

    pub(super) fn render_section_head(
        &self,
        props: SectionHeadProps,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = props.key;
        let pal = props.pal;
        let closed = self.collapsed.contains(key);
        let load_todos_on_open = props.load_todos_on_open;
        let view_tog = cx.entity().clone();
        div()
            .id(SharedString::from(format!("info-sec-hd-{key}")))
            .w_full()
            .py(px(4.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                let mut opened = false;
                view_tog.update(cx, |this, cx| {
                    if !this.collapsed.remove(key) {
                        this.collapsed.insert(key);
                    } else {
                        opened = true;
                    }
                    cx.notify();
                });
                if opened && load_todos_on_open {
                    actions::productivity::load_todos_now(cx);
                }
            })
            .child(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text)
                    .child(props.title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(props.right_el, |el, r| el.child(r))
                    .child(icon(
                        if closed {
                            IconKind::ChevronRight
                        } else {
                            IconKind::ChevronDown
                        },
                        12.0,
                        pal.muted,
                    )),
            )
            .into_any_element()
    }
}

impl Render for InfoPanelView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::cloned(cx);
        let (
            lang,
            pal,
            tid,
            thread,
            media,
            group,
            pinned,
            reminders,
            reminder_delay,
            todos,
            todo_loading,
            all_links,
            info_tab,
            poll_cache,
            saved_files,
            downloading_files,
            is_leader,
            is_admin,
        ) = {
            let info = reg.info.read(cx);
            if !info.show_info {
                return div().into_any_element();
            }
            let conv = reg.conversation.read(cx);
            let Some(tid) = conv.active.clone() else {
                return div().into_any_element();
            };
            let thread = conv.active_thread().cloned().unwrap_or_default();
            let me_uid = current_uid(cx);
            let (is_leader, is_admin) = if same_group_id(&info.group_info.id, &tid) {
                group_roles(&me_uid, &info.group_info)
            } else {
                (false, false)
            };
            let settings = reg.settings.read(cx);
            let chat = reg.chat.read(cx);
            let last_msg = chat.messages.last();
            let links_key: InfoLinksCacheKey = (
                tid.clone(),
                info.media.links.len(),
                chat.messages.len(),
                last_msg.map(|m| m.id.clone()).unwrap_or_default(),
                last_msg.map(|m| m.ts).unwrap_or(0),
            );
            let all_links = if self.cached_links_key.as_ref() == Some(&links_key) {
                self.cached_links.clone()
            } else {
                let computed = collect_all_links(&info.media, &chat.messages);
                self.cached_links_key = Some(links_key);
                self.cached_links = computed.clone();
                computed
            };
            (
                settings.lang(),
                palette_of(settings),
                tid,
                thread,
                info.media.clone(),
                info.group_info.clone(),
                info.pinned.clone(),
                info.reminders.clone(),
                info.reminder_delay_mins,
                info.todos.clone(),
                info.todo_loading,
                all_links,
                info.info_tab,
                chat.poll_cache.clone(),
                chat.saved_files.clone(),
                chat.downloading_files.clone(),
                is_leader,
                is_admin,
            )
        };

        self.sync_placeholders(lang, window, cx);
        self.fetch_auto_delete_if_needed(&tid, cx);
        if thread.group && (!same_group_id(&group.id, &tid) || group.members.is_empty()) {
            let hyd_key = (self.last_session_gen, tid.clone());
            if self.info_hyd_key != hyd_key {
                self.info_hyd_key = hyd_key;
                cx.defer(|cx| {
                    actions::chat_search::load_info_coalesced(cx);
                });
            }
        }

        if let Some(atab) = self.archive_tab {
            return self.render_archive_view(
                atab,
                ArchiveViewData {
                    media: &media,
                    all_links: &all_links,
                    saved_files: &saved_files,
                    downloading: &downloading_files,
                },
                lang,
                pal,
                cx,
            );
        }

        let is_group = thread.group;
        let is_oa = thread.oa;
        let is_cloud = thread.cloud;
        let group_matched = is_group && same_group_id(&group.id, &tid);
        let group_total = if group_matched {
            group
                .total
                .max(thread.member)
                .max(group.members.len() as i64)
        } else {
            thread.member
        };
        let avatar_url = if group_matched && !group.avatar.is_empty() {
            group.avatar.clone()
        } else {
            thread.avatar.clone()
        };
        let can_edit_group = !group_matched || is_admin || !group.settings.block_name;

        let slots =
            crate::design::primitives::title_bar::StageChromeSlots::for_workspace(window, cx);
        let trailing_chrome = crate::design::primitives::title_bar::render_stage_trailing_chrome(
            slots.trailing_in_info,
            pal,
            window,
            cx,
        );
        let top_header = div()
            .id("info-panel-header")
            .w_full()
            .h(px(Layout::HEADER_H))
            .flex_shrink_0()
            .pl(px(14.0))
            .pr(px(
                if slots.trailing_in_info && !cfg!(target_os = "macos") {
                    6.0
                } else {
                    14.0
                },
            ))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                crate::design::primitives::title_bar::attach_header_drag(
                    div()
                        .id("info-panel-header-drag")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .items_center(),
                )
                .child(
                    div()
                        .text_size(pal.fs(TypeScale::HEADLINE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(if is_group {
                            t(lang, "Thông tin nhóm", "Group Info")
                        } else {
                            t(lang, "Thông tin hội thoại", "Conversation Info")
                        }),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("info-close-btn")
                            .role(gpui::Role::Button)
                            .aria_label("Close Info")
                            .size(px(28.0))
                            .rounded_full()
                            .bg(pal.hover_subtle)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .active(move |s| s.bg(pal.active_subtle))
                            .on_click(move |_, _, cx| {
                                AppRegistry::cloned(cx).info.update(cx, |info, cx| {
                                    info.show_info = false;
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Close, 14.0, pal.muted)),
                    )
                    .when_some(trailing_chrome, |d, tc| d.child(tc)),
            );

        let (identity, quick_row) = self.render_identity_and_quick_row(
            PanelHeroProps {
                tid: &tid,
                thread: &thread,
                group: &group,
                avatar_url: &avatar_url,
                group_total,
                can_edit_group,
                lang,
                pal,
            },
            cx,
        );

        if info_tab == 2 {
            self.collapsed.remove("reminders");
        } else if info_tab == 1 {
            self.collapsed.remove("pinned");
        }

        let mut body = div()
            .id("info-body-scroll")
            .group("prv-info-body")
            .hover(|s| s)
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(12.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(12.0));

        if is_group {
            body = body.child(self.render_group_section(
                GroupSectionProps {
                    tid: &tid,
                    group: &group,
                    group_total,
                    is_admin,
                    lang,
                    pal,
                },
                cx,
            ));
        }

        body = body
            .child(self.render_media_preview_section(&media.photos, lang, pal, cx))
            .child(self.render_files_preview_section(
                &media.files,
                &saved_files,
                &downloading_files,
                lang,
                pal,
                cx,
            ))
            .child(self.render_links_preview_section(&all_links, lang, pal, cx))
            .child(self.render_pinned_section(&pinned, lang, pal, cx));

        if is_group {
            body = body.child(self.render_polls_section(&tid, &poll_cache, lang, pal, cx));
        }

        body = body
            .child(self.render_reminders_section(
                &reminders,
                reminder_delay,
                &thread.name,
                lang,
                pal,
                cx,
            ))
            .child(self.render_todos_section(&todos, todo_loading, lang, pal, cx))
            .child(self.render_security_section(&tid, &thread, lang, pal, cx))
            .child(self.render_danger_section(DangerSectionProps {
                tid: &tid,
                thread_name: &thread.name,
                is_group,
                is_oa,
                is_cloud,
                is_leader,
                lang,
                pal,
            }));

        let live_vw = f32::from(window.viewport_size().width);
        let is_overlay = live_vw > 100.0 && live_vw < 1160.0;
        let info_w = if is_overlay {
            (live_vw - 64.0 - 44.0).clamp(264.0, 312.0)
        } else {
            Layout::INSPECTOR_W
        };
        div()
            .id("info-panel")
            .w(px(info_w))
            .h_full()
            .flex_shrink_0()
            .rounded(px(Radius::PANEL))
            .bg(pal.bg2)
            .border_1()
            .border_color(if is_overlay {
                pal.border_strong
            } else {
                pal.border
            })
            .when(is_overlay, |d| {
                d.shadow(Elevation::floating_panel(pal.is_dark))
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(top_header)
            .child(identity)
            .child(quick_row)
            .child(body)
            .into_any_element()
    }
}

/// Build [`InfoPanelView`] inside the shell layout.
pub fn render_info_panel(view: &Entity<InfoPanelView>) -> AnyElement {
    view.clone().into_any_element()
}
