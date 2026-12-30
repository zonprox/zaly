//! Group participants roster drawer and audio/video device selector popover.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, SharedString, div, px};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{ActiveCallSnapshot, AppRegistry, GroupUi, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::{Palette, dark_palette};
use crate::design::tokens::Radius;

use super::view::ActiveCallWindowView;

impl ActiveCallWindowView {
    pub(super) fn render_roster_drawer(
        &mut self,
        g: &GroupUi,
        lang: zalo_domain::i18n::Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_roster_members_loaded(&g.conv_id, cx);
        let in_call: HashSet<String> = g.members.iter().map(|m| m.id.clone()).collect();
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let gid = g.conv_id.trim();
        let reg = AppRegistry::get(cx);
        let my_uid = reg.session.read(cx).my_uid.clone();
        let (roster_members, roster_loading) = {
            let call_st = reg.call.read(cx);
            if !gid.is_empty() && call_st.roster_group_id == gid && !call_st.roster_loading {
                (call_st.roster_group_members.clone(), false)
            } else {
                (Vec::new(), !gid.is_empty())
            }
        };
        let invite_candidates: Vec<domain::GroupMember> = roster_members
            .iter()
            .filter(|m| {
                !m.uid.trim().is_empty()
                    && m.uid != my_uid
                    && !in_call.contains(&m.uid)
                    && !in_call.contains(&m.global)
            })
            .cloned()
            .collect();
        let selected_cnt = self.roster_selected.len();
        let mut list = div()
            .id("ac-roster-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0));

        for (idx, m) in g.members.iter().enumerate() {
            let av = render_avatar(&m.avatar, &m.name, 30.0, false, pal, cx);
            let st_txt = if m.me || m.call_state == 2 {
                t(lang, "Đang trong cuộc gọi", "In call")
            } else if m.call_state == 1 {
                t(lang, "Đang đổ chuông…", "Ringing…")
            } else {
                t(lang, "Đã rời / Chưa tham gia", "Left / Not joined")
            };
            let hover_grp = format!("ac-rost-m-{idx}");
            list = list.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "ac-rost-row-{idx}"
                    ))))
                    .group(SharedString::from(hover_grp.clone()))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.white_alpha(0.05))
                    .child(av)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(mask_text_dots(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.stage_text)
                                    .truncate()
                                    .child(m.name.clone())
                                    .into_any_element(),
                                "••••••",
                                hide_names && !m.me,
                                &hover_grp,
                                12.5,
                                pal.stage_text,
                            ))
                            .child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.stage_muted)
                                    .truncate()
                                    .child(st_txt),
                            ),
                    )
                    .child(icon(
                        if m.muted {
                            IconKind::MicOff
                        } else {
                            IconKind::Mic
                        },
                        13.0,
                        if m.muted {
                            pal.stage_danger_fg()
                        } else {
                            pal.stage_success_fg()
                        },
                    )),
            );
        }

        if roster_loading && invite_candidates.is_empty() {
            list = list.child(
                div()
                    .pt(px(12.0))
                    .text_size(pal.fs(12.0))
                    .text_color(pal.stage_muted)
                    .child(t(
                        lang,
                        "Đang tải danh sách thành viên nhóm…",
                        "Loading group members…",
                    )),
            );
        } else if !invite_candidates.is_empty() {
            list = list.child(
                div()
                    .pt(px(10.0))
                    .pb(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.stage_accent_fg())
                            .child(format!(
                                "{} ({})",
                                t(lang, "Mời thêm từ nhóm", "Invite from group"),
                                invite_candidates.len()
                            )),
                    )
                    .when(selected_cnt > 0, |el| {
                        el.child(
                            div()
                                .id("ac-roster-inv-selected")
                                .px(px(8.0))
                                .py(px(2.5))
                                .rounded(px(Radius::MENU_ITEM))
                                .bg(pal.stage_success_solid())
                                .hover(move |s| s.bg(pal.stage_success_hover()))
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.white())
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let ids: Vec<String> = this.roster_selected.drain().collect();
                                    if !ids.is_empty() {
                                        actions::call_group::group_invite_call_members(ids, cx);
                                    }
                                    cx.notify();
                                }))
                                .child(format!("{} ({selected_cnt})", t(lang, "Mời", "Invite"))),
                        )
                    }),
            );
            for cand in invite_candidates.into_iter().take(40) {
                let av = render_avatar(&cand.avatar, &cand.name, 26.0, false, pal, cx);
                let uid = cand.uid.clone();
                let uid_chk = cand.uid.clone();
                let uid_key = cand.uid.clone();
                let is_sel = self.roster_selected.contains(&uid);
                let cand_hover_grp = format!("ac-cand-hover-{uid_key}");
                list = list.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "ac-cand-row-{uid_key}"
                        ))))
                        .group(SharedString::from(cand_hover_grp.clone()))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(Radius::SM))
                        .bg(if is_sel {
                            pal.stage_accent_alpha(0.24)
                        } else {
                            pal.white_alpha(0.04)
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this.roster_selected.remove(&uid_chk) {
                                this.roster_selected.insert(uid_chk.clone());
                            }
                            cx.notify();
                        }))
                        .child(av)
                        .child(
                            div().flex_1().min_w_0().child(mask_text_dots(
                                div()
                                    .w_full()
                                    .truncate()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.stage_text)
                                    .child(cand.name.clone())
                                    .into_any_element(),
                                "••••••",
                                hide_names,
                                &cand_hover_grp,
                                12.0,
                                pal.stage_text,
                            )),
                        )
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "ac-quick-inv-{uid_key}"
                                ))))
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(Radius::MENU_ITEM))
                                .bg(pal.stage_accent())
                                .hover(move |s| s.bg(pal.stage_accent_hover()))
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.white())
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    actions::call_group::group_invite_call_members(
                                        vec![uid.clone()],
                                        cx,
                                    );
                                })
                                .child(t(lang, "Mời", "Invite")),
                        ),
                );
            }
        }

        let conv_reload = g.conv_id.clone();
        div()
            .w(px(278.0))
            .h_full()
            .flex_shrink_0()
            .bg(pal.stage_panel())
            .border_l_1()
            .border_color(pal.white_alpha(0.10))
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_b_1()
                    .border_color(pal.white_alpha(0.09))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.stage_text)
                            .child(format!(
                                "{} ({})",
                                t(lang, "Thành viên", "Participants"),
                                g.members.len()
                            )),
                    )
                    .child(
                        div()
                            .id("ac-roster-refresh-invite")
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.stage_accent_alpha(0.28))
                            .hover(move |s| s.bg(pal.stage_accent_alpha(0.44)))
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.stage_accent_fg())
                            .cursor_pointer()
                            .on_click(cx.listener(move |_this, _, _, cx| {
                                actions::call_group::load_call_group_roster(&conv_reload, true, cx);
                            }))
                            .child(icon(IconKind::Refresh, 12.0, pal.stage_accent_fg()))
                            .child(t(lang, "Làm mới", "Refresh")),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    pub(super) fn render_devices_popover(
        &self,
        lang: zalo_domain::i18n::Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = dark_palette();
        let is_group = matches!(self.snap, ActiveCallSnapshot::Group(_));
        let d = AppRegistry::get(cx).call.read(cx).devices.clone();

        let mut body = div()
            .id("ac-dev-pop-scroll")
            .max_h(px(340.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.0));

        if d.loading && !d.loaded {
            body = body.child(
                div()
                    .py(px(16.0))
                    .text_center()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.stage_muted)
                    .child(t(lang, "Đang tải danh sách thiết bị…", "Loading devices…")),
            );
        } else {
            let mut mic_sec = div().flex().flex_col().gap(px(4.0)).child(dev_sec_hdr(
                IconKind::Mic,
                t(lang, "Micro", "Microphone"),
                pal,
            ));
            for (idx, (id, label)) in d.inputs.iter().enumerate() {
                let selected = d.selected_input == *id;
                let dev_id = id.clone();
                mic_sec = mic_sec.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "ac-mic-dev-{idx}"
                        ))))
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(Radius::SM))
                        .bg(if selected {
                            pal.stage_accent_alpha(0.30)
                        } else {
                            pal.white_alpha(0.05)
                        })
                        .hover(move |s| s.bg(pal.white_alpha(0.14)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            if is_group {
                                actions::call_group::group_set_audio_device(
                                    Some(dev_id.clone()),
                                    None,
                                    cx,
                                );
                            } else {
                                actions::call::call_set_audio_device(
                                    Some(dev_id.clone()),
                                    None,
                                    cx,
                                );
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.stage_text)
                                .child(label.clone()),
                        )
                        .when(selected, |el| {
                            el.child(icon(IconKind::Check, 13.0, pal.stage_accent_fg()))
                        }),
                );
            }
            body = body.child(mic_sec);

            let mut spk_sec = div().flex().flex_col().gap(px(4.0)).child(dev_sec_hdr(
                IconKind::Volume,
                t(lang, "Loa", "Speaker"),
                pal,
            ));
            for (idx, (id, label)) in d.outputs.iter().enumerate() {
                let selected = d.selected_output == *id;
                let dev_id = id.clone();
                spk_sec = spk_sec.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "ac-spk-dev-{idx}"
                        ))))
                        .px(px(9.0))
                        .py(px(6.0))
                        .rounded(px(Radius::SM))
                        .bg(if selected {
                            pal.stage_accent_alpha(0.30)
                        } else {
                            pal.white_alpha(0.05)
                        })
                        .hover(move |s| s.bg(pal.white_alpha(0.14)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |_this, _, _, cx| {
                            if is_group {
                                actions::call_group::group_set_audio_device(
                                    None,
                                    Some(dev_id.clone()),
                                    cx,
                                );
                            } else {
                                actions::call::call_set_audio_device(
                                    None,
                                    Some(dev_id.clone()),
                                    cx,
                                );
                            }
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.stage_text)
                                .child(label.clone()),
                        )
                        .when(selected, |el| {
                            el.child(icon(IconKind::Check, 13.0, pal.stage_accent_fg()))
                        }),
                );
            }
            body = body.child(spk_sec);

            if !d.videos.is_empty() {
                let mut cam_sec = div().flex().flex_col().gap(px(4.0)).child(dev_sec_hdr(
                    IconKind::Camera,
                    t(lang, "Camera", "Camera"),
                    pal,
                ));
                for (idx, (path, label, _is_def)) in d.videos.iter().enumerate() {
                    let selected = d.selected_video == *path;
                    let dev_path = path.clone();
                    cam_sec = cam_sec.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "ac-cam-dev-{idx}"
                            ))))
                            .px(px(9.0))
                            .py(px(6.0))
                            .rounded(px(Radius::SM))
                            .bg(if selected {
                                pal.stage_accent_alpha(0.30)
                            } else {
                                pal.white_alpha(0.05)
                            })
                            .hover(move |s| s.bg(pal.white_alpha(0.14)))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |_this, _, _, cx| {
                                if is_group {
                                    actions::call_group::group_set_video_device(
                                        dev_path.clone(),
                                        cx,
                                    );
                                } else {
                                    actions::call::call_set_video_device(dev_path.clone(), cx);
                                }
                                let reg = AppRegistry::cloned(cx);
                                let l = reg.lang(cx);
                                reg.show_toast(
                                    t(l, "Đã đổi thiết bị camera", "Changed camera device"),
                                    false,
                                    cx,
                                );
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.stage_text)
                                    .child(label.clone()),
                            )
                            .when(selected, |el| {
                                el.child(icon(IconKind::Check, 13.0, pal.stage_accent_fg()))
                            }),
                    );
                }
                body = body.child(cam_sec);
            }
        }

        div()
            .absolute()
            .bottom(px(90.0))
            .right(px(16.0))
            .w(px(292.0))
            .p(px(12.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.stage_bg_alpha(0.98))
            .border_1()
            .border_color(pal.white_alpha(0.16))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(13.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.stage_text)
                            .child(if is_group {
                                t(lang, "Thiết bị cuộc gọi nhóm", "Group call devices")
                            } else {
                                t(lang, "Thiết bị cuộc gọi", "Call devices")
                            }),
                    )
                    .child(
                        div()
                            .id("ac-dev-pop-close")
                            .size(px(24.0))
                            .rounded_full()
                            .hover(move |s| s.bg(pal.white_alpha(0.14)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_devices = false;
                                cx.notify();
                            }))
                            .child(icon(IconKind::Close, 13.0, pal.stage_muted)),
                    ),
            )
            .child(body)
            .into_any_element()
    }
}

fn dev_sec_hdr(ico: IconKind, label: &'static str, pal: Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .pt(px(2.0))
        .child(icon(ico, 13.0, pal.stage_accent_fg()))
        .child(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::BOLD)
                .text_color(pal.stage_accent_fg())
                .child(label),
        )
        .into_any_element()
}
