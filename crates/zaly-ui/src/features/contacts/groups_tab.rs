//! Groups list tab inside `ContactsPaneView`.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, SharedString, div, list, px};
use gpui_component::Sizable as _;
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::primitives::avatar::{GroupAvatarProps, render_group_avatar};
use crate::design::primitives::modal_frame::action_btn;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::workspace::ContactsPaneView;
use super::{empty_notice, hash_strings_sig, is_locked_hidden_thread, locked_hidden_thread_ids};

impl ContactsPaneView {
    pub(super) fn render_groups_tab(
        &mut self,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::get(cx);
        let session_gen = reg.session_gen(cx);
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let hidden_ids = locked_hidden_thread_ids(cx);
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let (threads_len, threads_sig) = {
            let conv = reg.conversation.read(cx);
            let sig = hash_strings_sig(
                conv.threads
                    .iter()
                    .filter(|th| th.group && !hidden_ids.contains(&th.id))
                    .map(|th| th.id.as_str()),
            ) ^ hash_strings_sig(hidden_ids.iter().map(String::as_str));
            (conv.threads.len(), sig)
        };
        let gkey = (session_gen, threads_len, threads_sig, query.clone());
        if self.cached_groups_key != gkey {
            let groups: Vec<domain::Thread> = reg
                .conversation
                .read(cx)
                .threads
                .iter()
                .filter(|th| th.group && !hidden_ids.contains(&th.id))
                .filter(|th| query.is_empty() || th.name.to_lowercase().contains(&query))
                .cloned()
                .collect();
            let gl = groups.len();
            self.cached_groups = Rc::new(groups);
            self.cached_groups_key = gkey;
            self.groups_list_state.reset(gl);
        }
        let groups_len = self.cached_groups.len();

        let toolbar = div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .px(px(20.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .child(
                div()
                    .flex_1()
                    .child(Input::new(&self.search_input).small().cleanable(true)),
            )
            .child(
                div()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(format!("{} {}", groups_len, t(lang, "nhóm", "groups"))),
            );

        let body: AnyElement = if groups_len == 0 {
            empty_notice(t(lang, "Chưa có nhóm nào khớp", "No matching groups"), pal)
        } else {
            let groups_rc = self.cached_groups.clone();
            let vlist = list(self.groups_list_state.clone(), move |ix, _window, cx| {
                let Some(g) = groups_rc.get(ix) else {
                    return div().into_any_element();
                };
                let av = render_group_avatar(
                    GroupAvatarProps {
                        src: &g.avatar,
                        name: &g.name,
                        member_avatars: &g.member_avatars,
                        member_count: g.member,
                        size_px: 40.0,
                        ring_color: pal.surface,
                        pal,
                    },
                    cx,
                );
                let sub = if g.member > 0 {
                    format!("{} {}", g.member, t(lang, "thành viên", "members"))
                } else {
                    t(lang, "Nhóm trò chuyện", "Group chat").to_string()
                };

                let gid_open = g.id.clone();
                let gid_leave = g.id.clone();
                let gname_leave = g.name.clone();
                let gid_key = g.id.clone();
                let row_hover_grp = format!("grp-row-hover-{gid_key}");

                div()
                    .w_full()
                    .px(px(16.0))
                    .py(px(4.0))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "group-row-{gid_key}"
                            ))))
                            .group(SharedString::from(row_hover_grp.clone()))
                            .min_h(px(56.0))
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .px(px(14.0))
                            .py(px(8.0))
                            .rounded(px(Radius::LG))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .hover(move |s| s.bg(pal.surface2))
                            .child(av)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(mask_text_dots(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .truncate()
                                            .child(g.name.clone())
                                            .into_any_element(),
                                        "••••••",
                                        hide_names,
                                        &row_hover_grp,
                                        13.5,
                                        pal.text,
                                    ))
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(sub),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .flex_shrink_0()
                                    .child(action_btn(
                                        ElementId::Name(SharedString::from(format!(
                                            "grp-open-{gid_key}"
                                        ))),
                                        t(lang, "Mở nhóm", "Open Group"),
                                        true,
                                        false,
                                        pal,
                                        move |_, cx| {
                                            if is_locked_hidden_thread(&gid_open, cx) {
                                                return;
                                            }
                                            actions::chat::open_direct_chat(gid_open.clone(), cx);
                                        },
                                    ))
                                    .child(action_btn(
                                        ElementId::Name(SharedString::from(format!(
                                            "grp-leave-{gid_key}"
                                        ))),
                                        t(lang, "Rời nhóm", "Leave Group"),
                                        false,
                                        true,
                                        pal,
                                        move |_, cx| {
                                            if is_locked_hidden_thread(&gid_leave, cx) {
                                                return;
                                            }
                                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                                o.open_modal(
                                                    zaly_state::ActiveModal::ConfirmThreadAction {
                                                        tid: gid_leave.clone(),
                                                        kind: "leave".to_string(),
                                                        label: gname_leave.clone(),
                                                    },
                                                );
                                                cx.notify();
                                            });
                                        },
                                    )),
                            ),
                    )
                    .into_any_element()
            })
            .w_full()
            .h_full();

            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(vlist)
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }
}
