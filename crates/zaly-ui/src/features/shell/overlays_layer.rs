//! Root-layer drawers (compact sidebar & overlay info inspector) and floating overlays
//! (menus, popovers, quick-react bar, modals, lightbox, and toast) mounted by [`RootShell`].

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, BoxShadow, Context, Div, MouseButton, Window, div,
    ease_out_quint, point, px,
};
use zaly_state::{ActiveModal, AppRegistry};

use crate::design::theme::Palette;
use crate::features::contacts::render_contact_manager_modal;
use crate::features::info::{render_group_card, render_info_panel, render_person_card};
use crate::features::overlays::{
    render_global_modals, render_message_detail, render_message_menu, render_ocr_result_overlay,
    render_reaction_detail, render_side_context_menu, render_strangers_group_menu,
    render_thread_context_menu,
};
use crate::features::settings::{render_profile_modal, render_storage_modal, render_sync_modal};

use super::rail;
use super::root::RootShell;
use super::toast;

pub(super) struct DrawerLayerState {
    pub show_sidebar_overlay: bool,
    pub show_info_overlay: bool,
    pub is_mobile_narrow: bool,
    pub sidebar_anim_key: u64,
    pub info_anim_key: u64,
    pub pal: Palette,
}

impl RootShell {
    /// Mount responsive slide-over drawers (compact sidebar and overlay info inspector)
    /// over `main_stage`, honoring `pal.reduce_motion`.
    pub(super) fn mount_compact_drawers(
        &self,
        mut main_stage: Div,
        reg: &AppRegistry,
        st: DrawerLayerState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let pal = st.pal;
        let scrim_col = pal.black_alpha(if pal.is_dark { 0.44 } else { 0.22 });

        if st.show_sidebar_overlay {
            let ov_dismiss = reg.overlay.clone();
            let scrim_base = div()
                .id("compact-sidebar-scrim")
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right_0()
                .bg(scrim_col)
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    ov_dismiss.update(cx, |o, cx| {
                        o.compact_sidebar_open = false;
                        cx.notify();
                    });
                });
            let scrim: gpui::AnyElement = if pal.reduce_motion {
                scrim_base.into_any_element()
            } else {
                scrim_base
                    .with_animation(
                        ("compact-sidebar-scrim-in", st.sidebar_anim_key),
                        Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                        |el, delta| el.opacity(delta),
                    )
                    .into_any_element()
            };

            let drawer_content: gpui::AnyElement = if st.is_mobile_narrow {
                div()
                    .h_full()
                    .flex()
                    .flex_row()
                    .gap(px(4.0))
                    .child(
                        div()
                            .h_full()
                            .rounded(px(crate::design::tokens::Radius::PANEL))
                            .bg(pal.rail)
                            .border_1()
                            .border_color(pal.border)
                            .overflow_hidden()
                            .child(rail::render_rail(window, cx)),
                    )
                    .child(self.sidebar.clone())
                    .into_any_element()
            } else {
                self.sidebar.clone().into_any_element()
            };

            let drawer_base = div()
                .id("compact-sidebar-drawer")
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .h_full()
                .max_w_full()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .shadow(vec![BoxShadow {
                    color: pal.black_alpha(if pal.is_dark { 0.52 } else { 0.18 }),
                    offset: point(px(10.0), px(0.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(drawer_content);
            let drawer: gpui::AnyElement = if pal.reduce_motion {
                drawer_base.into_any_element()
            } else {
                drawer_base
                    .with_animation(
                        ("compact-sidebar-drawer-in", st.sidebar_anim_key),
                        Animation::new(Duration::from_millis(210)).with_easing(ease_out_quint()),
                        |el, delta| {
                            el.opacity(0.28 + 0.72 * delta)
                                .ml(px(-(1.0 - delta) * 32.0))
                        },
                    )
                    .into_any_element()
            };

            main_stage = main_stage.child(scrim).child(drawer);
        }

        if st.show_info_overlay {
            let info_dismiss = reg.info.clone();
            let scrim_base = div()
                .id("overlay-info-scrim")
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .right_0()
                .bg(scrim_col)
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                    cx.stop_propagation();
                    info_dismiss.update(cx, |i, cx| {
                        i.show_info = false;
                        cx.notify();
                    });
                });
            let scrim: gpui::AnyElement = if pal.reduce_motion {
                scrim_base.into_any_element()
            } else {
                scrim_base
                    .with_animation(
                        ("overlay-info-scrim-in", st.info_anim_key),
                        Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                        |el, delta| el.opacity(delta),
                    )
                    .into_any_element()
            };

            let drawer_base = div()
                .id("overlay-info-drawer")
                .absolute()
                .top_0()
                .bottom_0()
                .right_0()
                .h_full()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .shadow(vec![BoxShadow {
                    color: pal.black_alpha(if pal.is_dark { 0.52 } else { 0.18 }),
                    offset: point(px(-10.0), px(0.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(render_info_panel(&self.info));
            let drawer: gpui::AnyElement = if pal.reduce_motion {
                drawer_base.into_any_element()
            } else {
                drawer_base
                    .with_animation(
                        ("overlay-info-drawer-in", st.info_anim_key),
                        Animation::new(Duration::from_millis(210)).with_easing(ease_out_quint()),
                        |el, delta| {
                            el.opacity(0.28 + 0.72 * delta)
                                .mr(px(-(1.0 - delta) * 32.0))
                        },
                    )
                    .into_any_element()
            };

            main_stage = main_stage.child(scrim).child(drawer);
        }

        main_stage
    }

    /// Mount all floating root overlays (call pill, context menus, quick-react bar, modals,
    /// and status toast) in strict z-priority order.
    pub(super) fn mount_root_overlays(
        &self,
        mut root: gpui::Stateful<Div>,
        active_modal: Option<ActiveModal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        root = root.child(self.call_pill.clone());

        if let Some(m) = render_message_menu(window, cx) {
            root = root.child(m);
        }
        if let Some(m) = render_thread_context_menu(window, cx) {
            root = root.child(m);
        }
        if let Some(m) = render_strangers_group_menu(window, cx) {
            root = root.child(m);
        }
        if let Some(m) = render_side_context_menu(window, cx) {
            root = root.child(m);
        }
        if let Some(m) = self
            .quick_react
            .update(cx, |v, cx| v.render_bar(window, cx))
        {
            root = root.child(gpui::deferred(m).with_priority(65));
        }

        if let Some(ActiveModal::PersonCard(person)) = active_modal.as_ref() {
            root = root
                .child(gpui::deferred(render_person_card(person, window, cx)).with_priority(45));
        }
        if let Some(ActiveModal::GroupPopup { settings, members }) = active_modal.as_ref() {
            root = root.child(
                gpui::deferred(render_group_card(*settings, *members, window, cx))
                    .with_priority(45),
            );
        }

        root = root.child(render_global_modals(&self.modals));
        if let Some(m) = render_reaction_detail(cx) {
            root = root.child(gpui::deferred(m).with_priority(65));
        }
        if let Some(m) = render_message_detail(cx) {
            root = root.child(m);
        }

        match active_modal {
            Some(ActiveModal::CreateGroup) => {
                root = root.child(self.create_group_modal.clone());
            }
            Some(ActiveModal::InviteGroup) => {
                root = root.child(self.invite_members_modal.clone());
            }
            Some(ActiveModal::GroupCallPick) => {
                root = root.child(self.group_call_pick_modal.clone());
            }
            Some(ActiveModal::GroupCallInvite) => {
                root = root.child(self.group_call_invite_modal.clone());
            }
            Some(ActiveModal::Profile) => {
                root = root.child(render_profile_modal(&self.profile_modal));
            }
            Some(ActiveModal::Sync) => {
                root = root.child(render_sync_modal(window, cx));
            }
            Some(ActiveModal::Storage) => {
                root = root.child(
                    gpui::deferred(render_storage_modal(&self.storage_modal)).with_priority(35),
                );
            }
            Some(ActiveModal::ContactManager { .. }) => {
                root = root.child(
                    gpui::deferred(render_contact_manager_modal(&self.contact_manager))
                        .with_priority(35),
                );
            }
            _ => {}
        }

        if let Some(ocr_el) = render_ocr_result_overlay(true, cx) {
            root = root.child(gpui::deferred(ocr_el).with_priority(68));
        }

        if let Some(toast_el) = toast::render_toast(cx) {
            root = root.child(gpui::deferred(toast_el).with_priority(75));
        }

        root
    }
}
