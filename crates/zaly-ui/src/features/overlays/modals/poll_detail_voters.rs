//! Poll voter breakdown sub-view for [`GlobalModalsView`].

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::resolve_person_identity;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::{GlobalModalsView, close_active_modal};

impl GlobalModalsView {
    pub(super) fn render_poll_voters_body(
        &self,
        vid: i64,
        cur: &domain::PollInfo,
        all_voter_ids: &[String],
        my_uid: &str,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let reg = AppRegistry::cloned(cx);
        let view_back = cx.entity().clone();
        let sub_title = if vid == 0 {
            t(lang, "Tất cả người bình chọn", "All voters").to_string()
        } else {
            cur.options
                .iter()
                .find(|o| o.id == vid)
                .map(|o| o.content.clone())
                .unwrap_or_default()
        };

        let mut children = Vec::new();
        children.push(
            div()
                .id("pd-voter-back")
                .flex()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    view_back.update(cx, |this, cx| {
                        this.pd_voter_view = None;
                        cx.notify();
                    });
                })
                .child(icon(IconKind::ChevronLeft, 15.0, pal.accent_fg))
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(sub_title),
                )
                .into_any_element(),
        );

        let target_uids: Vec<String> = if vid == 0 {
            all_voter_ids.to_vec()
        } else {
            cur.options
                .iter()
                .find(|o| o.id == vid)
                .map(|o| o.voters.clone())
                .unwrap_or_default()
        };

        if target_uids.is_empty() {
            children.push(
                div()
                    .py(px(18.0))
                    .text_center()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(t(lang, "Chưa có ai bình chọn", "No votes yet"))
                    .into_any_element(),
            );
            return children;
        }

        let resolved_profiles = reg.overlay.read(cx).poll_resolved_profiles.clone();
        for (vi, vuid) in target_uids.iter().enumerate() {
            let (mut vname, vav) = resolve_person_identity(&reg, vuid, "", &resolved_profiles, cx);
            if vuid == my_uid {
                let you = t(lang, "Bạn", "You");
                if vname.is_empty() {
                    vname = you.to_string();
                } else if !vname.contains(you) {
                    vname = format!("{vname} ({you})");
                }
            }
            let choices: Vec<String> = if vid == 0 {
                cur.options
                    .iter()
                    .filter(|o| o.voters.iter().any(|x| x == vuid))
                    .map(|o| o.content.clone())
                    .collect()
            } else {
                Vec::new()
            };
            let u_c = vuid.clone();
            let n_c = vname.clone();
            let a_c = vav.clone();

            children.push(
                div()
                    .id(SharedString::from(format!("pd-vrow-{vi}")))
                    .px(px(9.0))
                    .py(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        if !u_c.is_empty() && u_c != "0" {
                            close_active_modal(cx);
                            actions::social::open_person_card(
                                domain::GroupMember {
                                    uid: u_c.clone(),
                                    name: n_c.clone(),
                                    avatar: a_c.clone(),
                                    ..Default::default()
                                },
                                cx,
                            );
                        }
                    })
                    .child(render_avatar(&vav, &vname, 28.0, false, pal, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(vname),
                            )
                            .when(!choices.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(choices.join(" · ")),
                                )
                            }),
                    )
                    .into_any_element(),
            );
        }

        children
    }
}

pub(super) fn resolve_voter_identity(
    reg: &AppRegistry,
    uid: &str,
    hint: &str,
    resolved: &std::collections::HashMap<String, domain::UserMini>,
    cx: &App,
) -> (String, String) {
    resolve_person_identity(reg, uid, hint, resolved, cx)
}
