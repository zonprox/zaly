//! Main Contacts workspace (`ContactsPaneView`) hosting Friends, Groups, Requests, and Phone search tabs.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, ListAlignment, ListState, Subscription, Window, div,
    px,
};
use gpui_component::input::{InputEvent, InputState};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppEvent, AppRegistry, ContactsTab, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::{Layout, Radius};

use super::contact_tip_icon_btn;
use super::friends_tab::FriendListItem;
use super::locked_hidden_thread_ids;

/// Main Contacts pane GPUI entity.
pub struct ContactsPaneView {
    pub(super) search_input: Entity<InputState>,
    pub(super) phone_input: Entity<InputState>,
    pub(super) greeting_input: Entity<InputState>,
    pub(super) friends_list_state: ListState,
    pub(super) groups_list_state: ListState,
    pub(super) cached_friends_key: (u64, usize, usize, u64, String, bool, bool),
    pub(super) cached_friends: Rc<Vec<FriendListItem>>,
    pub(super) cached_friends_count: usize,
    pub(super) cached_groups_key: (u64, usize, u64, String),
    pub(super) cached_groups: Rc<Vec<domain::Thread>>,
    pub(super) only_online: bool,
    pub(super) sort_az: bool,
    pub(super) friend_more_menu: Option<(domain::FriendItem, f32, f32)>,
    pub(super) friend_more_gen: u64,
    pub(super) incoming_limit: usize,
    pub(super) sent_limit: usize,
    pub(super) suggestions_limit: usize,
    pub(super) phone_searching: bool,
    pub(super) phone_found: Option<domain::UserProfileDetail>,
    pub(super) phone_error: String,
    phone_search_gen: u64,
    last_session_gen: u64,
    last_lang: Lang,
    _subscriptions: Vec<Subscription>,
}

impl ContactsPaneView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tìm bạn bè hoặc nhóm theo tên…",
                "Search friends or groups by name…",
            ))
        });
        let phone_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nhập số điện thoại (vd: 09xxxxxxxx)…",
                "Enter phone number (e.g. 09xxxxxxxx)…",
            ))
        });
        let greeting_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(lang, "Lời chào kết bạn…", "Greeting message…"))
                .default_value(t(
                    lang,
                    "Xin chào, mình muốn kết bạn với bạn!",
                    "Hi, I'd like to add you as a friend!",
                ))
        });

        let initial_session_gen = reg.session_gen(cx);

        let mut subs = Vec::new();
        for obs in [
            cx.observe(&reg.social, |_, _, cx| cx.notify()),
            cx.observe(&reg.conversation, |_, _, cx| cx.notify()),
            cx.observe(&reg.overlay, |_, _, cx| cx.notify()),
            cx.observe(&reg.settings, |_, _, cx| cx.notify()),
        ] {
            subs.push(obs);
        }
        subs.push(
            cx.observe_in(&reg.session, window, |this, sess, window, cx| {
                let s = sess.read(cx);
                if !s.logged_in || s.session_gen != this.last_session_gen {
                    let cur_gen = s.session_gen;
                    this.reset_session_state(cur_gen, window, cx);
                }
                cx.notify();
            }),
        );
        subs.push(cx.subscribe_in(
            &reg.session,
            window,
            |this, sess, ev: &AppEvent, window, cx| {
                if let AppEvent::LoggedInChanged(logged_in) = ev {
                    let cur_gen = sess.read(cx).session_gen;
                    if !*logged_in || cur_gen != this.last_session_gen {
                        this.reset_session_state(cur_gen, window, cx);
                        cx.notify();
                    }
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |_this, _inp, _ev: &InputEvent, _w, cx| {
                cx.notify();
            },
        ));
        subs.push(cx.subscribe_in(
            &phone_input,
            window,
            |this, _inp, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.trigger_phone_search(cx);
                } else {
                    cx.notify();
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &greeting_input,
            window,
            |_this, _inp, _ev: &InputEvent, _w, cx| {
                cx.notify();
            },
        ));

        let should_load = {
            let soc = reg.social.read(cx);
            soc.friends.is_empty() && !soc.friends_loading
        };
        if should_load {
            actions::social::load_contacts_now(cx);
        }

        Self {
            search_input,
            phone_input,
            greeting_input,
            friends_list_state: ListState::new(0, ListAlignment::Top, px(280.0)),
            groups_list_state: ListState::new(0, ListAlignment::Top, px(280.0)),
            cached_friends_key: (u64::MAX, usize::MAX, 0, 0, String::new(), false, true),
            cached_friends: Rc::new(Vec::new()),
            cached_friends_count: 0,
            cached_groups_key: (u64::MAX, usize::MAX, 0, String::new()),
            cached_groups: Rc::new(Vec::new()),
            only_online: false,
            sort_az: true,
            friend_more_menu: None,
            friend_more_gen: 0,
            incoming_limit: 24,
            sent_limit: 24,
            suggestions_limit: 18,
            phone_searching: false,
            phone_found: None,
            phone_error: String::new(),
            phone_search_gen: 0,
            last_session_gen: initial_session_gen,
            last_lang: lang,
            _subscriptions: subs,
        }
    }

    fn reset_session_state(
        &mut self,
        next_session_gen: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.last_session_gen = next_session_gen;
        self.cached_friends_key = (u64::MAX, usize::MAX, 0, 0, String::new(), false, true);
        self.cached_friends = Rc::new(Vec::new());
        self.cached_friends_count = 0;
        self.friends_list_state.reset(0);
        self.cached_groups_key = (u64::MAX, usize::MAX, 0, String::new());
        self.cached_groups = Rc::new(Vec::new());
        self.groups_list_state.reset(0);
        self.only_online = false;
        self.sort_az = true;
        self.friend_more_menu = None;
        self.friend_more_gen = self.friend_more_gen.wrapping_add(1);
        self.incoming_limit = 24;
        self.sent_limit = 24;
        self.suggestions_limit = 18;
        self.phone_searching = false;
        self.phone_found = None;
        self.phone_error.clear();
        self.phone_search_gen = self.phone_search_gen.wrapping_add(1);
        let lang = AppRegistry::get(cx).lang(cx);
        self.search_input
            .update(cx, |st, cx| st.set_value("", window, cx));
        self.phone_input
            .update(cx, |st, cx| st.set_value("", window, cx));
        self.greeting_input.update(cx, |st, cx| {
            st.set_value(
                t(
                    lang,
                    "Xin chào, mình muốn kết bạn với bạn!",
                    "Hi, I'd like to add you as a friend!",
                ),
                window,
                cx,
            );
        });
    }

    fn sync_placeholders(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        if self.last_lang == lang {
            return;
        }
        self.last_lang = lang;
        self.search_input.update(cx, |st, cx| {
            st.set_placeholder(
                t(
                    lang,
                    "Tìm bạn bè hoặc nhóm theo tên…",
                    "Search friends or groups by name…",
                ),
                window,
                cx,
            );
        });
        self.phone_input.update(cx, |st, cx| {
            st.set_placeholder(
                t(
                    lang,
                    "Nhập số điện thoại (vd: 09xxxxxxxx)…",
                    "Enter phone number (e.g. 09xxxxxxxx)…",
                ),
                window,
                cx,
            );
        });
        self.greeting_input.update(cx, |st, cx| {
            st.set_placeholder(
                t(lang, "Lời chào kết bạn…", "Greeting message…"),
                window,
                cx,
            );
        });
    }

    pub(super) fn trigger_phone_search(&mut self, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
            return;
        }
        let phone = self.phone_input.read(cx).value().trim().to_string();
        if phone.is_empty() || self.phone_searching {
            return;
        }
        self.phone_search_gen = self.phone_search_gen.wrapping_add(1);
        let req_gen = self.phone_search_gen;
        let guard = reg.session_guard(cx);
        self.phone_searching = true;
        self.phone_error.clear();
        self.phone_found = None;
        cx.notify();

        let this = cx.weak_entity();
        actions::social::find_user_by_phone(
            phone,
            move |res_opt, cx| {
                let valid_session = guard.is_valid(reg.session.read(cx));
                let _ = this.update(cx, |view, cx| {
                    if !valid_session || view.phone_search_gen != req_gen {
                        return;
                    }
                    view.phone_searching = false;
                    if let Some(res) = res_opt {
                        match res {
                            Ok(user) => view.phone_found = Some(user),
                            Err(err) => view.phone_error = err,
                        }
                    }
                    cx.notify();
                });
            },
            cx,
        );
    }

    fn render_top_bar(
        &self,
        pal: Palette,
        lang: Lang,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::get(cx);
        let tab = reg.overlay.read(cx).contacts_tab;
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let only_online = self.only_online;
        let hidden_ids = locked_hidden_thread_ids(cx);
        let soc = reg.social.read(cx);
        let online_cnt = soc
            .friends
            .iter()
            .filter(|f| !hidden_ids.contains(&f.uid) && f.online)
            .count();
        let shown_friends = soc
            .friends
            .iter()
            .filter(|f| !hidden_ids.contains(&f.uid))
            .filter(|f| !only_online || f.online)
            .filter(|f| {
                query.is_empty()
                    || f.name.to_lowercase().contains(&query)
                    || f.zalo_name.to_lowercase().contains(&query)
            })
            .count();
        let groups_cnt = reg
            .conversation
            .read(cx)
            .threads
            .iter()
            .filter(|th| th.group && !hidden_ids.contains(&th.id))
            .filter(|th| query.is_empty() || th.name.to_lowercase().contains(&query))
            .count();
        let incoming_cnt = soc.incoming_reqs.iter().filter(|r| r.incoming).count();
        let sent_cnt = soc.sent_reqs.len();
        let friends_loading = soc.friends_loading;
        let reqs_loading = soc.reqs_loading;

        let (hdr_ico, hdr_title, hdr_sub) = match tab {
            ContactsTab::Friends => (
                IconKind::Users,
                t(lang, "Danh sách bạn bè", "Friends list").to_string(),
                format!(
                    "{shown_friends} {} · {online_cnt} {}",
                    t(lang, "hiển thị", "shown"),
                    t(lang, "đang hoạt động", "online")
                ),
            ),
            ContactsTab::Groups => (
                IconKind::Chat,
                format!(
                    "{} ({groups_cnt})",
                    t(lang, "Danh sách nhóm", "Groups list")
                ),
                t(
                    lang,
                    "Nhóm đã tham gia đồng bộ từ Zalo",
                    "Joined groups synced from Zalo",
                )
                .to_string(),
            ),
            ContactsTab::Requests => (
                IconKind::UserPlus,
                t(lang, "Lời mời kết bạn", "Friend requests").to_string(),
                format!(
                    "{incoming_cnt} {} · {sent_cnt} {}",
                    t(lang, "đã nhận", "received"),
                    t(lang, "đã gửi", "sent")
                ),
            ),
            ContactsTab::FindByPhone => (
                IconKind::Search,
                t(
                    lang,
                    "Tìm & Thêm bạn bằng số điện thoại",
                    "Find & Add friend by phone number",
                )
                .to_string(),
                t(
                    lang,
                    "Nhập số điện thoại Việt Nam (vd: 09xxxxxxxx)",
                    "Enter phone number (e.g. 09xxxxxxxx)",
                )
                .to_string(),
            ),
        };

        let right_action: Option<AnyElement> = match tab {
            ContactsTab::Friends => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("contacts-top-manage-friends")
                            .h(px(32.0))
                            .px(px(11.0))
                            .rounded(px(8.0))
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border())
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                    o.close_popovers();
                                    o.open_modal(ActiveModal::ContactManager { tab: 0 });
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Users, 14.5, pal.accent_fg))
                            .child(t(lang, "Quản lý bạn bè", "Manage friends")),
                    )
                    .child(contact_tip_icon_btn(
                        "contacts-top-refresh",
                        IconKind::Refresh,
                        15.5,
                        if friends_loading {
                            t(lang, "Đang tải lại…", "Refreshing…")
                        } else {
                            t(lang, "Làm mới danh sách bạn", "Refresh friends")
                        },
                        false,
                        pal,
                        move |_, _, cx| {
                            actions::social::load_contacts_force(cx);
                        },
                    ))
                    .into_any_element(),
            ),
            ContactsTab::Groups => Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("contacts-top-manage-groups")
                            .h(px(32.0))
                            .px(px(11.0))
                            .rounded(px(8.0))
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent_border())
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                    o.close_popovers();
                                    o.open_modal(ActiveModal::ContactManager { tab: 1 });
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Users, 15.0, pal.accent_fg))
                            .child(t(lang, "Quản lý nhóm", "Manage groups")),
                    )
                    .child(contact_tip_icon_btn(
                        "contacts-groups-refresh",
                        IconKind::Refresh,
                        16.0,
                        t(lang, "Làm mới danh sách nhóm", "Refresh groups"),
                        false,
                        pal,
                        move |_, _, cx| {
                            actions::social::load_contacts_force(cx);
                        },
                    ))
                    .into_any_element(),
            ),
            ContactsTab::Requests => Some(contact_tip_icon_btn(
                "contacts-reqs-refresh",
                IconKind::Refresh,
                16.0,
                if reqs_loading {
                    t(lang, "Đang tải…", "Loading…")
                } else {
                    t(lang, "Làm mới lời mời kết bạn", "Refresh requests")
                },
                false,
                pal,
                move |_, _, cx| {
                    actions::social::load_friend_requests_now(cx);
                },
            )),
            ContactsTab::FindByPhone => None,
        };

        let slots =
            crate::design::primitives::title_bar::StageChromeSlots::for_workspace(window, cx);
        let leading_chrome = crate::design::primitives::title_bar::render_stage_leading_chrome(
            slots, pal, lang, window, cx,
        );
        let trailing_chrome = crate::design::primitives::title_bar::render_stage_trailing_chrome(
            slots.trailing_in_stage,
            pal,
            window,
            cx,
        );

        div()
            .id("contacts-top-header")
            .h(px(Layout::HEADER_H))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(12.0))
            .pl(px(16.0))
            .pr(px(
                if slots.trailing_in_stage && !cfg!(target_os = "macos") {
                    6.0
                } else {
                    16.0
                },
            ))
            .bg(pal.sheet_bg())
            .border_b_1()
            .border_color(pal.border)
            .when_some(leading_chrome, |d, lc| d.child(lc))
            .child(
                crate::design::primitives::title_bar::attach_header_drag(
                    div()
                        .id("contacts-top-header-drag")
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .items_center()
                        .gap(px(11.0)),
                )
                .child(icon(hdr_ico, 18.0, pal.accent_fg))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            div()
                                .text_size(pal.fs(15.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(hdr_title),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .truncate()
                                .child(hdr_sub),
                        ),
                ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .when_some(right_action, |el, btn| el.child(btn))
                    .when_some(trailing_chrome, |el, tc| el.child(tc)),
            )
            .into_any_element()
    }
}

impl Render for ContactsPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let settings = reg.settings.read(cx);
        let lang = settings.lang();
        let pal = palette_of(settings);
        let tab = reg.overlay.read(cx).contacts_tab;
        self.sync_placeholders(lang, window, cx);

        let body = match tab {
            ContactsTab::Friends => self.render_friends_tab(pal, lang, cx),
            ContactsTab::Groups => self.render_groups_tab(pal, lang, cx),
            ContactsTab::Requests => self.render_requests_tab(pal, lang, window, cx),
            ContactsTab::FindByPhone => self.render_phone_tab(pal, lang, cx),
        };

        let more_popup = if tab == ContactsTab::Friends {
            self.friend_more_menu
                .as_ref()
                .map(|(f, x, y)| self.render_friend_more_popup(f, (*x, *y), window, pal, lang, cx))
        } else {
            None
        };

        div()
            .relative()
            .size_full()
            .rounded(px(Radius::PANEL))
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(pal.chat_bg)
            .child(self.render_top_bar(pal, lang, window, cx))
            .child(body)
            .when_some(more_popup, |el, p| el.child(p))
    }
}
