//! Morphing Dock quick-peek unread stack and 1:1 reveal settings popover.

use gpui::Role;
use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, MouseButton, SharedString, div, px};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zalo_domain::model::settings::DockRevealMode;
use zaly_state::{AppRegistry, MainTab, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::badge::count_badge;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots};
use crate::design::primitives::segmented::{SegmentItem, segmented_control};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::dock_pill::DockPillView;

impl DockPillView {
    pub(super) fn render_peek_stack(
        &self,
        peek_threads: &[domain::Thread],
        total_unread: i64,
        is_compact: bool,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let view_hover = cx.entity().clone();
        let view_gear = cx.entity().clone();
        let view_expand = cx.entity().clone();

        let mut stack = div()
            .id("morphing-dock-peek-stack")
            .w(px(276.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(Elevation::popover(pal.is_dark))
            .p(px(10.0))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_hover(move |hovered, _, cx| {
                view_hover.update(cx, |this, cx| {
                    this.peek_hovered = *hovered;
                    if *hovered {
                        this.cancel_peek_close();
                    } else if !this.any_hovered() {
                        this.schedule_peek_close(cx);
                    }
                });
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .pb(px(4.0))
                    .border_b_1()
                    .border_color(pal.line_soft)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(lang, "Tin nhắn chưa đọc", "Unread peek")),
                            )
                            .when(total_unread > 0, |d| {
                                d.child(count_badge(
                                    if total_unread > 99 {
                                        "99+".to_string()
                                    } else {
                                        total_unread.to_string()
                                    },
                                    pal.badge,
                                    pal.white(),
                                    false,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("dock-peek-settings-btn")
                                    .role(Role::Button)
                                    .aria_label(t(lang, "Tuỳ chỉnh Dock", "Dock settings"))
                                    .size(px(24.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if self.settings_open {
                                        pal.accent_soft
                                    } else {
                                        pal.surface2
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(t(lang, "Tuỳ chỉnh Dock", "Dock settings"))
                                            .build(w, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_gear.update(cx, |this, cx| {
                                            this.settings_open = !this.settings_open;
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(
                                        IconKind::Settings,
                                        13.0,
                                        if self.settings_open {
                                            pal.accent_fg
                                        } else {
                                            pal.muted
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .id("dock-peek-expand-btn")
                                    .role(Role::Button)
                                    .aria_label(t(lang, "Mở thanh bên", "Expand sidebar"))
                                    .size(px(24.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .tooltip(move |w, cx| {
                                        Tooltip::new(t(lang, "Mở thanh bên", "Expand sidebar"))
                                            .build(w, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_expand.update(cx, |this, cx| {
                                            this.close_transient_popovers(cx);
                                        });
                                        actions::appearance::set_dock_peek_open(false, cx);
                                        if is_compact {
                                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                                o.compact_sidebar_open = true;
                                                o.sidebar_drawer_gen =
                                                    o.sidebar_drawer_gen.wrapping_add(1);
                                                cx.notify();
                                            });
                                        } else {
                                            actions::appearance::set_dock_collapsed(false, cx);
                                        }
                                    })
                                    .child(icon(IconKind::SidebarLeft, 13.0, pal.text2)),
                            ),
                    ),
            );

        if peek_threads.is_empty() {
            let v_empty = cx.entity().clone();
            stack = stack.child(
                div()
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .text_color(pal.muted)
                            .child(t(
                                lang,
                                "Không có tin nhắn chưa đọc",
                                "All caught up — no unread chats",
                            )),
                    )
                    .child(
                        div()
                            .id("dock-peek-open-cloud")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(pal.accent_soft)
                            .text_size(pal.fs(TypeScale::CAPTION))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent_hover()))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                v_empty.update(cx, |this, cx| this.close_transient_popovers(cx));
                                actions::appearance::set_dock_peek_open(false, cx);
                                actions::chat::open_cloud_now(cx);
                            })
                            .child(t(lang, "Mở My Documents", "Open My Documents")),
                    ),
            );
            return stack.into_any_element();
        }

        for (ix, th) in peek_threads.iter().enumerate() {
            let tid = th.id.clone();
            let grp = format!("prv-dock-peek-{ix}-{}", th.id);
            let display_name = if th.cloud {
                zalo_domain::model::resolve_cloud_display_name(&th.name, &th.id)
            } else {
                th.name.clone()
            };
            let v_card = cx.entity().clone();
            let preview_txt = if th.last.trim().is_empty() {
                t(lang, "Tin nhắn mới", "New message").to_string()
            } else {
                th.last.clone()
            };
            let unread_lbl = if th.unread > 99 {
                "99+".to_string()
            } else {
                th.unread.to_string()
            };
            stack = stack.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "dock-peek-card-{ix}-{}",
                        th.id
                    ))))
                    .group(SharedString::from(grp.clone()))
                    .w_full()
                    .px(px(8.0))
                    .py(px(7.0))
                    .rounded(px(Radius::MD))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface2).border_color(pal.border))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        v_card.update(cx, |this, cx| this.close_transient_popovers(cx));
                        actions::appearance::set_dock_peek_open(false, cx);
                        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                            o.rail_tab = MainTab::Messages;
                            o.compact_sidebar_open = false;
                            cx.notify();
                        });
                        actions::chat::select_thread(tid.clone(), cx);
                    })
                    .child(render_avatar(
                        &th.avatar,
                        &display_name,
                        32.0,
                        false,
                        pal,
                        cx,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.0))
                                    .child(mask_flex_text_dots(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(pal.fs(TypeScale::CALLOUT))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .truncate()
                                            .child(display_name)
                                            .into_any_element(),
                                        "••••••",
                                        flags.hide_names,
                                        &grp,
                                        TypeScale::CALLOUT,
                                        pal.text,
                                    ))
                                    .when(th.unread_mention, |d| {
                                        d.child(
                                            div()
                                                .px(px(4.0))
                                                .py(px(0.5))
                                                .rounded_full()
                                                .bg(pal.accent_soft)
                                                .text_size(pal.fs(TypeScale::MICRO))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.accent_fg)
                                                .child("@"),
                                        )
                                    })
                                    .child(count_badge(unread_lbl, pal.badge, pal.white(), false)),
                            )
                            .child(mask_flex_text_dots(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(preview_txt)
                                    .into_any_element(),
                                "••••••",
                                flags.hide_preview,
                                &grp,
                                TypeScale::CAPTION,
                                pal.muted,
                            )),
                    ),
            );
        }

        stack.into_any_element()
    }

    pub(super) fn render_settings_popover(
        &self,
        reveal_mode: DockRevealMode,
        is_compact: bool,
        pal: Palette,
        lang: Lang,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view_close = cx.entity().clone();
        let view_expand = cx.entity().clone();
        let is_hover = reveal_mode == DockRevealMode::HoverEdge;

        // 1:1 visual preview diagram showing collapsed pill + hover/click reveal cue
        let preview_box = div()
            .w_full()
            .h(px(62.0))
            .rounded(px(Radius::MD))
            .bg(pal.bg)
            .border_1()
            .border_color(pal.border)
            .p(px(6.0))
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .w(px(if is_hover { 6.0 } else { 14.0 }))
                    .h(px(30.0))
                    .rounded_full()
                    .bg(pal.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!is_hover, |d| {
                        d.child(div().size(px(5.0)).rounded_full().bg(pal.white()))
                    }),
            )
            .child(
                div()
                    .w(px(64.0))
                    .h_full()
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.accent_border())
                    .p(px(5.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .child(div().w_full().h(px(6.0)).rounded_full().bg(pal.surface3))
                    .child(
                        div()
                            .w(px(40.0))
                            .h(px(6.0))
                            .rounded_full()
                            .bg(pal.accent_soft),
                    )
                    .child(div().w(px(48.0)).h(px(6.0)).rounded_full().bg(pal.surface3)),
            )
            .child(
                div()
                    .flex_1()
                    .h_full()
                    .rounded(px(Radius::SM))
                    .bg(pal.surface)
                    .p(px(5.0))
                    .flex()
                    .flex_col()
                    .justify_end()
                    .items_end()
                    .gap(px(4.0))
                    .child(div().w(px(38.0)).h(px(6.0)).rounded_full().bg(pal.accent)),
            );

        let mode_seg = segmented_control(
            vec![
                SegmentItem {
                    id: "dock-mode-click".into(),
                    label: t(lang, "Nhấp chuột", "Click").into(),
                    icon: None,
                    badge: None,
                    active: reveal_mode == DockRevealMode::Click,
                    on_select: Box::new(|_, cx| {
                        actions::appearance::set_dock_reveal_mode(DockRevealMode::Click, cx);
                    }),
                },
                SegmentItem {
                    id: "dock-mode-hover".into(),
                    label: t(lang, "Chạm cạnh trái", "Hover edge").into(),
                    icon: None,
                    badge: None,
                    active: reveal_mode == DockRevealMode::HoverEdge,
                    on_select: Box::new(|_, cx| {
                        actions::appearance::set_dock_reveal_mode(DockRevealMode::HoverEdge, cx);
                    }),
                },
            ],
            true,
            true,
            pal,
        );

        div()
            .id("morphing-dock-settings-popover")
            .w(px(260.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(Elevation::popover(pal.is_dark))
            .p(px(11.0))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(t(lang, "Cài đặt Morphing Dock", "Morphing Dock")),
                    )
                    .child(
                        div()
                            .id("dock-settings-close")
                            .size(px(22.0))
                            .rounded_full()
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                view_close.update(cx, |this, cx| {
                                    this.settings_open = false;
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Close, 12.0, pal.muted)),
                    ),
            )
            .child(preview_box)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CAPTION))
                            .text_color(pal.muted)
                            .child(t(lang, "Cách mở danh sách chat", "Reveal behavior")),
                    )
                    .child(mode_seg),
            )
            .when(!is_compact, |d| {
                d.child(
                    div()
                        .id("dock-settings-pin-sidebar")
                        .w_full()
                        .py(px(6.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent_border())
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.accent_hover()))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            view_expand.update(cx, |this, cx| {
                                this.close_transient_popovers(cx);
                            });
                            actions::appearance::set_dock_peek_open(false, cx);
                            actions::appearance::set_dock_collapsed(false, cx);
                        })
                        .child(icon(IconKind::SidebarLeft, 13.0, pal.accent_fg))
                        .child(t(lang, "Ghim mở thanh bên", "Pin sidebar open")),
                )
            })
            .into_any_element()
    }
}
