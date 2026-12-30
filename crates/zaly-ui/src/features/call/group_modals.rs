//! Pre-call group member picker (`GroupCallPickModalView`) and in-call invite (`GroupCallInviteModalView`) modals.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, Entity, FontWeight, SharedString, Subscription, Window, div, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::{Input, InputEvent, InputState};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots};
use crate::design::theme::{Palette, palette_from_app};
use crate::design::tokens::Radius;

fn close_modal(cx: &mut gpui::App) {
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_modal();
        cx.notify();
    });
}

/// Modal to pick group members before initiating a group voice/video call.
pub struct GroupCallPickModalView {
    search_input: Entity<InputState>,
    selected: HashSet<String>,
    video_mode: bool,
    was_open: bool,
    auto_selected_gid: String,
    last_lang: Lang,
    _subscriptions: Vec<Subscription>,
}

impl GroupCallPickModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(lang, "Tìm thành viên…", "Search members…"))
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.overlay, |this, overlay, cx| {
            if !matches!(
                overlay.read(cx).active_modal,
                Some(ActiveModal::GroupCallPick)
            ) {
                this.was_open = false;
                this.auto_selected_gid.clear();
                this.selected.clear();
            }
            cx.notify();
        }));
        subs.push(cx.observe(&reg.info, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::GroupCallPick)
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |_this, _inp, _ev: &InputEvent, _w, cx| cx.notify(),
        ));

        Self {
            search_input,
            selected: HashSet::new(),
            video_mode: true,
            was_open: false,
            auto_selected_gid: String::new(),
            last_lang: lang,
            _subscriptions: subs,
        }
    }
}

impl Render for GroupCallPickModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let open = matches!(
            reg.overlay.read(cx).active_modal,
            Some(ActiveModal::GroupCallPick)
        );
        if !open {
            self.was_open = false;
            return div().into_any_element();
        }

        let (lang, hide_names, info, my_uid) = {
            let s = reg.settings.read(cx);
            let inf = reg.info.read(cx);
            let sess = reg.session.read(cx);
            (
                s.lang(),
                AntiPeekFlags::from_settings(&s.shell_settings).hide_names,
                inf.group_info.clone(),
                sess.my_uid.clone(),
            )
        };

        if !self.was_open {
            self.was_open = true;
            self.auto_selected_gid.clear();
            self.selected.clear();
            self.video_mode = true;
            self.search_input
                .update(cx, |st, cx| st.set_value("", window, cx));
        }

        if self.last_lang != lang {
            self.last_lang = lang;
            self.search_input.update(cx, |st, cx| {
                st.set_placeholder(t(lang, "Tìm thành viên…", "Search members…"), window, cx);
            });
        }

        let members: Vec<_> = info
            .members
            .iter()
            .filter(|m| !m.uid.trim().is_empty() && m.uid != my_uid)
            .cloned()
            .collect();

        if !members.is_empty() && self.auto_selected_gid != info.id {
            self.auto_selected_gid = info.id.clone();
            self.selected = members.iter().take(7).map(|m| m.uid.clone()).collect();
        }

        let pal = palette_from_app(cx);
        let q = self.search_input.read(cx).value().trim().to_lowercase();
        let filtered: Vec<_> = members
            .into_iter()
            .filter(|m| q.is_empty() || m.name.to_lowercase().contains(&q))
            .collect();

        let title = if hide_names || info.name.is_empty() {
            t(lang, "Gọi nhóm", "Group call").to_string()
        } else {
            format!("{} {}", t(lang, "Gọi nhóm", "Group call"), info.name)
        };

        let mut list = div()
            .id("group-call-pick-list")
            .max_h(px(280.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.0));

        if filtered.is_empty() {
            list = list.child(
                div()
                    .py(px(18.0))
                    .text_center()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Đang tải danh sách thành viên nhóm…",
                        "Loading group members…",
                    )),
            );
        } else {
            for m in filtered {
                let is_on = self.selected.contains(&m.uid);
                let uid_toggle = m.uid.clone();
                let uid_key = m.uid.clone();
                let av = render_avatar(&m.avatar, &m.name, 30.0, false, pal, cx);
                list = list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "gcp-row-{uid_key}"
                        ))))
                        .group(SharedString::from(format!("gcp-row-grp-{uid_key}")))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(if is_on { pal.accent_soft } else { pal.surface2 })
                        .cursor_pointer()
                        .hover(move |s| s.bg(if is_on { pal.accent_soft } else { pal.surface3 }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.selected.remove(&uid_toggle) {
                                this.selected.insert(uid_toggle.clone());
                            }
                            cx.notify();
                        }))
                        .child(pick_checkbox(is_on, pal))
                        .child(av)
                        .child(mask_flex_text_dots(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pal.fs(13.0))
                                .text_color(pal.text)
                                .truncate()
                                .child(m.name.clone())
                                .into_any_element(),
                            "••••••",
                            hide_names,
                            &format!("gcp-row-grp-{uid_key}"),
                            13.5,
                            pal.text,
                        )),
                );
            }
        }

        let conv_id = info.id.clone();
        let conv_name = info.name.clone();
        let conv_avatar = info.avatar.clone();
        let can_call = !self.selected.is_empty();
        let video_mode = self.video_mode;

        let mode_row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .id("gcp-mode-video")
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .py(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(if video_mode {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if video_mode { pal.accent } else { pal.border })
                    .text_color(if video_mode { pal.accent_fg } else { pal.text2 })
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.video_mode = true;
                        cx.notify();
                    }))
                    .child(icon(
                        IconKind::Video,
                        14.0,
                        if video_mode { pal.accent_fg } else { pal.muted },
                    ))
                    .child(t(lang, "Gọi video", "Video Call")),
            )
            .child(
                div()
                    .id("gcp-mode-audio")
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .py(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(if !video_mode {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if !video_mode { pal.accent } else { pal.border })
                    .text_color(if !video_mode {
                        pal.accent_fg
                    } else {
                        pal.text2
                    })
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.video_mode = false;
                        cx.notify();
                    }))
                    .child(icon(
                        IconKind::Phone,
                        14.0,
                        if !video_mode {
                            pal.accent_fg
                        } else {
                            pal.muted
                        },
                    ))
                    .child(t(lang, "Gọi thoại", "Voice Call")),
            );

        let dialog = div()
            .w(px(420.0))
            .max_w(px(460.0))
            .rounded(px(Radius::SHEET))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .flex()
            .flex_col()
            .child(modal_header(title, pal, move |_, cx| close_modal(cx)))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(mode_row)
                    .child(Input::new(&self.search_input).small().cleanable(true))
                    .child(list),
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
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(format!(
                                "{} {} {}",
                                t(lang, "Đã chọn", "Selected"),
                                self.selected.len(),
                                t(lang, "thành viên", "members")
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(action_btn(
                                "gcp-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_modal(cx),
                            ))
                            .child(
                                div()
                                    .id("gcp-start")
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if can_call { pal.accent } else { pal.surface3 })
                                    .text_color(if can_call { pal.accent_ink } else { pal.muted })
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .when(can_call, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let ids: Vec<String> =
                                                    this.selected.iter().cloned().collect();
                                                let video = this.video_mode;
                                                let cid = conv_id.clone();
                                                let cname = conv_name.clone();
                                                let cavatar = conv_avatar.clone();
                                                close_modal(cx);
                                                actions::call_group::start_group_call_from_pick(
                                                    cid, cname, cavatar, ids, video, cx,
                                                );
                                            }))
                                    })
                                    .child(icon(
                                        if video_mode {
                                            IconKind::Video
                                        } else {
                                            IconKind::Phone
                                        },
                                        14.0,
                                        if can_call { pal.accent_ink } else { pal.muted },
                                    ))
                                    .child(if video_mode {
                                        t(lang, "Gọi video", "Video Call")
                                    } else {
                                        t(lang, "Gọi thoại", "Voice Call")
                                    }),
                            ),
                    ),
            );

        modal_backdrop(
            "group-call-pick-backdrop",
            pal,
            move |_, cx| close_modal(cx),
            dialog,
        )
    }
}

/// Modal to invite additional group members into an active group call.
pub struct GroupCallInviteModalView {
    search_input: Entity<InputState>,
    selected: HashSet<String>,
    was_open: bool,
    last_lang: Lang,
    _subscriptions: Vec<Subscription>,
}

impl GroupCallInviteModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(lang, "Tìm thành viên…", "Search members…"))
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.overlay, |this, overlay, cx| {
            if !matches!(
                overlay.read(cx).active_modal,
                Some(ActiveModal::GroupCallInvite)
            ) {
                this.was_open = false;
                this.selected.clear();
            }
            cx.notify();
        }));
        subs.push(cx.observe(&reg.call, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::GroupCallInvite)
            ) {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(
            &search_input,
            window,
            |_this, _inp, _ev: &InputEvent, _w, cx| cx.notify(),
        ));

        Self {
            search_input,
            selected: HashSet::new(),
            was_open: false,
            last_lang: lang,
            _subscriptions: subs,
        }
    }
}

impl Render for GroupCallInviteModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let open = matches!(
            reg.overlay.read(cx).active_modal,
            Some(ActiveModal::GroupCallInvite)
        );
        if !open {
            self.was_open = false;
            return div().into_any_element();
        }

        let (lang, hide_names, call_conv_id, roster_id, roster_loading, members, in_call, my_uid) = {
            let s = reg.settings.read(cx);
            let call = reg.call.read(cx);
            let sess = reg.session.read(cx);
            let conv_id = call
                .group_call
                .as_ref()
                .map(|g| g.conv_id.trim().to_string())
                .unwrap_or_default();
            let in_call: HashSet<String> = call
                .group_call
                .as_ref()
                .map(|g| g.members.iter().map(|m| m.id.clone()).collect())
                .unwrap_or_default();
            let valid_roster = !conv_id.is_empty() && call.roster_group_id == conv_id;
            let members = if valid_roster && !call.roster_loading {
                call.roster_group_members.clone()
            } else {
                Vec::new()
            };
            (
                s.lang(),
                AntiPeekFlags::from_settings(&s.shell_settings).hide_names,
                conv_id,
                call.roster_group_id.clone(),
                call.roster_loading,
                members,
                in_call,
                sess.my_uid.clone(),
            )
        };

        if !self.was_open {
            self.was_open = true;
            self.selected.clear();
            self.search_input
                .update(cx, |st, cx| st.set_value("", window, cx));
            if !call_conv_id.is_empty() && (roster_id != call_conv_id || members.is_empty()) {
                actions::call_group::load_call_group_roster(&call_conv_id, false, cx);
            }
        }

        if self.last_lang != lang {
            self.last_lang = lang;
            self.search_input.update(cx, |st, cx| {
                st.set_placeholder(t(lang, "Tìm thành viên…", "Search members…"), window, cx);
            });
        }

        let pal = palette_from_app(cx);
        let q = self.search_input.read(cx).value().trim().to_lowercase();
        let valid_member_uids: HashSet<String> = members
            .iter()
            .filter(|m| {
                !m.uid.trim().is_empty()
                    && m.uid != my_uid
                    && !in_call.contains(&m.uid)
                    && !in_call.contains(&m.global)
            })
            .map(|m| m.uid.clone())
            .collect();
        let options: Vec<_> = members
            .into_iter()
            .filter(|m| valid_member_uids.contains(&m.uid))
            .filter(|m| q.is_empty() || m.name.to_lowercase().contains(&q))
            .collect();

        let mut list = div()
            .id("group-call-invite-list")
            .max_h(px(280.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.0));

        if roster_loading && options.is_empty() {
            list = list.child(
                div()
                    .py(px(18.0))
                    .text_center()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Đang tải danh sách thành viên nhóm…",
                        "Loading group members…",
                    )),
            );
        } else if options.is_empty() {
            list = list.child(
                div()
                    .py(px(18.0))
                    .text_center()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Tất cả thành viên đã ở trong cuộc gọi.",
                        "All members are already in the call.",
                    )),
            );
        } else {
            for m in options {
                let is_on = self.selected.contains(&m.uid);
                let uid_toggle = m.uid.clone();
                let uid_key = m.uid.clone();
                let av = render_avatar(&m.avatar, &m.name, 30.0, false, pal, cx);
                list = list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "gci-row-{uid_key}"
                        ))))
                        .group(SharedString::from(format!("gci-row-grp-{uid_key}")))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(if is_on { pal.accent_soft } else { pal.surface2 })
                        .cursor_pointer()
                        .hover(move |s| s.bg(if is_on { pal.accent_soft } else { pal.surface3 }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.selected.remove(&uid_toggle) {
                                this.selected.insert(uid_toggle.clone());
                            }
                            cx.notify();
                        }))
                        .child(pick_checkbox(is_on, pal))
                        .child(av)
                        .child(mask_flex_text_dots(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pal.fs(13.0))
                                .text_color(pal.text)
                                .truncate()
                                .child(m.name.clone())
                                .into_any_element(),
                            "••••••",
                            hide_names,
                            &format!("gci-row-grp-{uid_key}"),
                            13.5,
                            pal.text,
                        )),
                );
            }
        }

        let can_invite = !self.selected.is_empty();
        let dialog = div()
            .w(px(420.0))
            .max_w(px(460.0))
            .rounded(px(Radius::SHEET))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Mời vào cuộc gọi nhóm", "Invite to group call"),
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
                    .child(list),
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
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(format!(
                                "{} {} {}",
                                t(lang, "Đã chọn", "Selected"),
                                self.selected.len(),
                                t(lang, "người", "people")
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(action_btn(
                                "gci-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_modal(cx),
                            ))
                            .child(
                                div()
                                    .id("gci-submit")
                                    .px(px(14.0))
                                    .py(px(7.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if can_invite { pal.accent } else { pal.surface3 })
                                    .text_color(if can_invite {
                                        pal.accent_ink
                                    } else {
                                        pal.muted
                                    })
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .when(can_invite, |el| {
                                        let allowed = valid_member_uids.clone();
                                        el.cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let ids: Vec<String> = this
                                                    .selected
                                                    .iter()
                                                    .filter(|id| allowed.contains(*id))
                                                    .cloned()
                                                    .collect();
                                                if ids.is_empty() {
                                                    return;
                                                }
                                                close_modal(cx);
                                                actions::call_group::group_invite_call_members(
                                                    ids, cx,
                                                );
                                            }))
                                    })
                                    .child(t(lang, "Mời vào cuộc gọi", "Invite to call")),
                            ),
                    ),
            );

        modal_backdrop(
            "group-call-invite-backdrop",
            pal,
            move |_, cx| close_modal(cx),
            dialog,
        )
    }
}

fn pick_checkbox(checked: bool, pal: Palette) -> AnyElement {
    div()
        .size(px(18.0))
        .rounded(px(Radius::MENU_ITEM))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(if checked {
            pal.accent
        } else {
            gpui::transparent_black()
        })
        .border_1()
        .border_color(if checked {
            pal.accent
        } else {
            pal.border_strong
        })
        .when(checked, |el| {
            el.child(icon(IconKind::Check, 11.0, pal.white()))
        })
        .into_any_element()
}
