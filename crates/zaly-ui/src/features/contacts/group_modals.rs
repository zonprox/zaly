//! Create Group and Invite Members to Group modal views.

use std::collections::HashSet;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, Entity, FontWeight, ListAlignment, ListState, SharedString,
    Subscription, Window, div, list, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use zalo_content::text::fold_vi_ascii;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots};
use crate::design::theme::palette_from_app;
use crate::design::tokens::Radius;

use super::{checkbox_circle, locked_hidden_thread_ids};

fn close_modal(cx: &mut gpui::App) {
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_modal();
        cx.notify();
    });
}

/// Create New Group modal GPUI entity.
pub struct CreateGroupModalView {
    name_input: Entity<InputState>,
    search_input: Entity<InputState>,
    selected: HashSet<String>,
    list_state: ListState,
    last_list_len: usize,
    was_open: bool,
    last_lang: Lang,
    _subscriptions: Vec<Subscription>,
}

impl CreateGroupModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nhập tên nhóm (tuỳ chọn)…",
                "Enter group name (optional)…",
            ))
        });
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tìm bạn bè để thêm vào nhóm…",
                "Search friends to add…",
            ))
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.overlay, |this, ov, cx| {
            if !matches!(ov.read(cx).active_modal, Some(ActiveModal::CreateGroup)) {
                this.was_open = false;
                this.selected.clear();
            }
            cx.notify();
        }));
        subs.push(cx.observe(&reg.social, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::CreateGroup)
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.settings, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::CreateGroup)
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(
            &name_input,
            window,
            |_this, _inp, _ev: &InputEvent, _w, cx| {
                cx.notify();
            },
        ));
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |_this, _inp, _ev: &InputEvent, _w, cx| {
                cx.notify();
            },
        ));

        Self {
            name_input,
            search_input,
            selected: HashSet::new(),
            list_state: ListState::new(0, ListAlignment::Top, px(400.0)),
            last_list_len: 0,
            was_open: false,
            last_lang: lang,
            _subscriptions: subs,
        }
    }
}

impl Render for CreateGroupModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let open = matches!(
            reg.overlay.read(cx).active_modal,
            Some(ActiveModal::CreateGroup)
        );
        if !open {
            self.was_open = false;
            return div().into_any_element();
        }

        let friends = reg.social.read(cx).friends.clone();
        let hidden_ids = locked_hidden_thread_ids(cx);
        let settings = reg.settings.read(cx);
        let lang = settings.lang();
        let hide_names = settings.shell_settings.privacy_hide_names;

        if !self.was_open {
            self.was_open = true;
            self.selected.clear();
            self.name_input
                .update(cx, |st, cx| st.set_value("", window, cx));
            self.search_input
                .update(cx, |st, cx| st.set_value("", window, cx));
            if friends.is_empty() {
                actions::social::load_contacts_now(cx);
            }
        }

        if self.last_lang != lang {
            self.last_lang = lang;
            self.name_input.update(cx, |st, cx| {
                st.set_placeholder(
                    t(
                        lang,
                        "Nhập tên nhóm (tuỳ chọn)…",
                        "Enter group name (optional)…",
                    ),
                    window,
                    cx,
                );
            });
            self.search_input.update(cx, |st, cx| {
                st.set_placeholder(
                    t(
                        lang,
                        "Tìm bạn bè để thêm vào nhóm…",
                        "Search friends to add…",
                    ),
                    window,
                    cx,
                );
            });
        }

        let pal = palette_from_app(cx);
        let q = self.search_input.read(cx).value().trim().to_lowercase();
        let q_folded = fold_vi_ascii(&q);
        let rows: Vec<domain::FriendItem> = friends
            .into_iter()
            .filter(|f| !hidden_ids.contains(&f.uid))
            .filter(|f| {
                q.is_empty()
                    || f.name.to_lowercase().contains(&q)
                    || fold_vi_ascii(&f.name).contains(&q_folded)
            })
            .collect();
        let count = self.selected.len();

        let list_el: AnyElement = if rows.is_empty() {
            div()
                .id("create-group-friend-list")
                .h(px(280.0))
                .py(px(20.0))
                .text_center()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Đang tải danh sách bạn bè…",
                    "Loading friends list…",
                ))
                .into_any_element()
        } else {
            if self.last_list_len != rows.len() {
                self.last_list_len = rows.len();
                self.list_state.reset(rows.len());
            }
            let rows_rc = Rc::new(rows);
            let selected_rc = Rc::new(self.selected.clone());
            let view_entity = cx.entity().clone();
            let vlist = list(self.list_state.clone(), move |ix, _window, cx| {
                let Some(f) = rows_rc.get(ix) else {
                    return div().into_any_element();
                };
                let is_on = selected_rc.contains(&f.uid);
                let uid_toggle = f.uid.clone();
                let uid_key = f.uid.clone();
                let view_click = view_entity.clone();
                let av = render_avatar(&f.avatar, &f.name, 34.0, f.online, pal, cx);
                let hover_grp = format!("cg-row-hover-{uid_key}");
                div()
                    .w_full()
                    .pb(px(4.0))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "cg-row-{uid_key}"
                            ))))
                            .group(SharedString::from(hover_grp.clone()))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(Radius::MD))
                            .bg(if is_on { pal.accent_soft } else { pal.surface2 })
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(if is_on { pal.accent_soft } else { pal.surface3 })
                            })
                            .on_click(move |_, _, cx| {
                                let uid = uid_toggle.clone();
                                view_click.update(cx, |this, cx| {
                                    if !this.selected.remove(&uid) {
                                        this.selected.insert(uid);
                                    }
                                    cx.notify();
                                });
                            })
                            .child(checkbox_circle(is_on, pal))
                            .child(av)
                            .child(mask_flex_text_dots(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(f.name.clone())
                                    .into_any_element(),
                                "••••••",
                                hide_names,
                                &hover_grp,
                                13.5,
                                pal.text,
                            )),
                    )
                    .into_any_element()
            })
            .size_full();
            div()
                .id("create-group-friend-list")
                .h(px(280.0))
                .w_full()
                .overflow_hidden()
                .child(vlist)
                .into_any_element()
        };

        let can_submit = count >= 2;
        let dialog = div()
            .w(px(460.0))
            .max_w(px(480.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Tạo nhóm trò chuyện mới", "Create new group chat"),
                pal,
                move |_, cx| close_modal(cx),
            ))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(Input::new(&self.name_input).small())
                    .child(Input::new(&self.search_input).small().cleanable(true))
                    .child(list_el),
            )
            .child(
                div()
                    .px(px(16.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(format!(
                                "{} {count} {}",
                                t(lang, "Đã chọn", "Selected"),
                                t(lang, "thành viên (tối thiểu 2)", "members (minimum 2)")
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(action_btn(
                                "cg-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_modal(cx),
                            ))
                            .child(
                                div()
                                    .id("cg-submit")
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if can_submit { pal.accent } else { pal.surface3 })
                                    .text_color(if can_submit {
                                        pal.accent_ink
                                    } else {
                                        pal.muted
                                    })
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .when(can_submit, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let gname = this
                                                    .name_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .to_string();
                                                let members: Vec<String> =
                                                    this.selected.iter().cloned().collect();
                                                actions::group::create_group_now(
                                                    gname, members, cx,
                                                );
                                            }))
                                    })
                                    .child(t(lang, "Tạo nhóm", "Create group")),
                            ),
                    ),
            );

        modal_backdrop(
            "create-group-modal-backdrop",
            pal,
            move |_, cx| close_modal(cx),
            dialog,
        )
    }
}

/// Invite Members to Group modal GPUI entity.
pub struct InviteMembersModalView {
    search_input: Entity<InputState>,
    selected: HashSet<String>,
    list_state: ListState,
    last_list_len: usize,
    was_open: bool,
    last_lang: Lang,
    _subscriptions: Vec<Subscription>,
}

impl InviteMembersModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tìm bạn bè để mời…",
                "Search friends to invite…",
            ))
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.overlay, |this, ov, cx| {
            if !matches!(ov.read(cx).active_modal, Some(ActiveModal::InviteGroup)) {
                this.was_open = false;
                this.selected.clear();
            }
            cx.notify();
        }));
        subs.push(cx.observe(&reg.social, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::InviteGroup)
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.info, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::InviteGroup)
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.settings, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::InviteGroup)
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |_this, _inp, _ev: &InputEvent, _w, cx| {
                cx.notify();
            },
        ));

        Self {
            search_input,
            selected: HashSet::new(),
            list_state: ListState::new(0, ListAlignment::Top, px(400.0)),
            last_list_len: 0,
            was_open: false,
            last_lang: lang,
            _subscriptions: subs,
        }
    }
}

impl Render for InviteMembersModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let open = matches!(
            reg.overlay.read(cx).active_modal,
            Some(ActiveModal::InviteGroup)
        );
        if !open {
            self.was_open = false;
            return div().into_any_element();
        }

        let friends = reg.social.read(cx).friends.clone();
        let hidden_ids = locked_hidden_thread_ids(cx);
        let existing: HashSet<String> = reg
            .info
            .read(cx)
            .group_info
            .members
            .iter()
            .map(|m| m.uid.clone())
            .collect();
        let active_gid = reg.conversation.read(cx).active.clone().unwrap_or_default();
        let settings = reg.settings.read(cx);
        let lang = settings.lang();
        let hide_names = AntiPeekFlags::from_settings(&settings.shell_settings).hide_names;

        if !self.was_open {
            self.was_open = true;
            self.selected.clear();
            self.search_input
                .update(cx, |st, cx| st.set_value("", window, cx));
            if friends.is_empty() {
                actions::social::load_contacts_now(cx);
            }
        }

        if self.last_lang != lang {
            self.last_lang = lang;
            self.search_input.update(cx, |st, cx| {
                st.set_placeholder(
                    t(lang, "Tìm bạn bè để mời…", "Search friends to invite…"),
                    window,
                    cx,
                );
            });
        }

        let pal = palette_from_app(cx);
        let q = self.search_input.read(cx).value().trim().to_lowercase();
        let q_folded = fold_vi_ascii(&q);
        let rows: Vec<domain::FriendItem> = friends
            .into_iter()
            .filter(|f| !hidden_ids.contains(&f.uid) && !existing.contains(&f.uid))
            .filter(|f| {
                q.is_empty()
                    || f.name.to_lowercase().contains(&q)
                    || fold_vi_ascii(&f.name).contains(&q_folded)
            })
            .collect();
        let count = self.selected.len();

        let list_el: AnyElement = if rows.is_empty() {
            div()
                .id("invite-members-friend-list")
                .h(px(300.0))
                .py(px(20.0))
                .text_center()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Không còn bạn bè nào ngoài nhóm",
                    "No other friends outside this group",
                ))
                .into_any_element()
        } else {
            if self.last_list_len != rows.len() {
                self.last_list_len = rows.len();
                self.list_state.reset(rows.len());
            }
            let rows_rc = Rc::new(rows);
            let selected_rc = Rc::new(self.selected.clone());
            let view_entity = cx.entity().clone();
            let vlist = list(self.list_state.clone(), move |ix, _window, cx| {
                let Some(f) = rows_rc.get(ix) else {
                    return div().into_any_element();
                };
                let is_on = selected_rc.contains(&f.uid);
                let uid_toggle = f.uid.clone();
                let uid_key = f.uid.clone();
                let view_click = view_entity.clone();
                let av = render_avatar(&f.avatar, &f.name, 34.0, f.online, pal, cx);
                let hover_grp = format!("inv-row-hover-{uid_key}");
                div()
                    .w_full()
                    .pb(px(4.0))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "inv-row-{uid_key}"
                            ))))
                            .group(SharedString::from(hover_grp.clone()))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .px(px(10.0))
                            .py(px(7.0))
                            .rounded(px(Radius::MD))
                            .bg(if is_on { pal.accent_soft } else { pal.surface2 })
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(if is_on { pal.accent_soft } else { pal.surface3 })
                            })
                            .on_click(move |_, _, cx| {
                                let uid = uid_toggle.clone();
                                view_click.update(cx, |this, cx| {
                                    if !this.selected.remove(&uid) {
                                        this.selected.insert(uid);
                                    }
                                    cx.notify();
                                });
                            })
                            .child(checkbox_circle(is_on, pal))
                            .child(av)
                            .child(mask_flex_text_dots(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(f.name.clone())
                                    .into_any_element(),
                                "••••••",
                                hide_names,
                                &hover_grp,
                                13.5,
                                pal.text,
                            )),
                    )
                    .into_any_element()
            })
            .size_full();
            div()
                .id("invite-members-friend-list")
                .h(px(300.0))
                .w_full()
                .overflow_hidden()
                .child(vlist)
                .into_any_element()
        };

        let can_submit = count > 0 && !active_gid.is_empty();
        let dialog = div()
            .w(px(460.0))
            .max_w(px(480.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Thêm thành viên vào nhóm", "Add members to group"),
                pal,
                move |_, cx| close_modal(cx),
            ))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(Input::new(&self.search_input).small().cleanable(true))
                    .child(list_el),
            )
            .child(
                div()
                    .px(px(16.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(format!(
                                "{} {count} {}",
                                t(lang, "Đã chọn", "Selected"),
                                t(lang, "người", "people")
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(action_btn(
                                "inv-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_modal(cx),
                            ))
                            .child(
                                div()
                                    .id("inv-submit")
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if can_submit { pal.accent } else { pal.surface3 })
                                    .text_color(if can_submit {
                                        pal.accent_ink
                                    } else {
                                        pal.muted
                                    })
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .when(can_submit, |el| {
                                        let gid = active_gid.clone();
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let members: Vec<String> =
                                                    this.selected.iter().cloned().collect();
                                                actions::group::invite_members_now(
                                                    gid.clone(),
                                                    members,
                                                    cx,
                                                );
                                            }))
                                    })
                                    .child(t(lang, "Thêm vào nhóm", "Add to group")),
                            ),
                    ),
            );

        modal_backdrop(
            "invite-members-modal-backdrop",
            pal,
            move |_, cx| close_modal(cx),
            dialog,
        )
    }
}
