//! Bottom call control dock and small button helpers for [`ActiveCallWindowView`].

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, Window, div, px};
use zalo_domain::i18n::Lang;
use zaly_state::{ActiveCallSnapshot, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::{Palette, palette_from_app};
use crate::design::tokens::{Elevation, TypeScale};

use super::layout::dock_label_texts;
use super::view::ActiveCallWindowView;

impl ActiveCallWindowView {
    pub(super) fn render_dock(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let labels = dock_label_texts(lang);
        let (is_group, muted, speaker_off, cam_on, show_cam, sharing_screen, show_screen) =
            match &self.snap {
                ActiveCallSnapshot::OneToOne(c) => (
                    false,
                    c.muted,
                    c.speaker_off,
                    c.cam_on,
                    c.video || c.cam_on || c.state == "connected",
                    c.sharing_screen,
                    c.state == "connected",
                ),
                ActiveCallSnapshot::Group(g) => (
                    true,
                    g.muted,
                    g.speaker_off,
                    g.cam_on,
                    true,
                    g.sharing_screen,
                    true,
                ),
                ActiveCallSnapshot::None => (false, false, false, false, false, false, false),
            };

        let pal = palette_from_app(cx);
        let mut row = div().flex().items_center().justify_center().gap(px(14.0));

        // 0: Mic
        row = row.child(dock_btn(
            "ac-dock-mic",
            if muted {
                IconKind::MicOff
            } else {
                IconKind::Mic
            },
            labels[0],
            if muted {
                DockBtnTone::Off
            } else {
                DockBtnTone::Neutral
            },
            pal,
            move |_, cx| {
                if is_group {
                    actions::call_group::group_toggle_mute(cx);
                } else {
                    actions::call::call_toggle_mute(cx);
                }
            },
        ));

        // 1: Speaker
        row = row.child(dock_btn(
            "ac-dock-spk",
            if speaker_off {
                IconKind::VolumeOff
            } else {
                IconKind::Volume
            },
            labels[1],
            if speaker_off {
                DockBtnTone::Off
            } else {
                DockBtnTone::Neutral
            },
            pal,
            move |_, cx| {
                if is_group {
                    actions::call_group::group_toggle_speaker(cx);
                } else {
                    actions::call::call_toggle_speaker(cx);
                }
            },
        ));

        // 2: Camera
        if show_cam {
            row = row.child(dock_btn(
                "ac-dock-cam",
                if cam_on {
                    IconKind::Video
                } else {
                    IconKind::CameraOff
                },
                labels[2],
                if cam_on {
                    DockBtnTone::Active
                } else {
                    DockBtnTone::Off
                },
                pal,
                move |_, cx| {
                    if is_group {
                        actions::call_group::group_toggle_camera(cx);
                    } else {
                        actions::call::call_toggle_camera(cx);
                    }
                },
            ));
        }

        // 3: Screen
        if show_screen {
            row = row.child(dock_btn(
                "ac-dock-screen",
                IconKind::Monitor,
                labels[3],
                if sharing_screen {
                    DockBtnTone::Active
                } else {
                    DockBtnTone::Neutral
                },
                pal,
                move |_, cx| {
                    if is_group {
                        actions::call_group::group_toggle_screen_share(cx);
                    } else {
                        actions::call::call_toggle_screen_share(String::new(), cx);
                    }
                },
            ));
        }

        // 4: Devices
        let dev_open = self.show_devices;
        row = row.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.0))
                .child(
                    div()
                        .id("ac-dock-devices")
                        .size(px(44.0))
                        .rounded_full()
                        .bg(if dev_open {
                            pal.accent_alpha(0.40)
                        } else {
                            pal.stage_surface
                        })
                        .border_1()
                        .border_color(if dev_open {
                            pal.accent_alpha(0.68)
                        } else {
                            pal.stage_border
                        })
                        .hover(move |s| s.bg(pal.stage_surface_hover))
                        .active(move |s| s.opacity(0.82))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_devices_popover(cx);
                        }))
                        .child(icon(IconKind::Settings, 19.0, pal.stage_text)),
                )
                .child(
                    div()
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .text_color(pal.stage_muted)
                        .child(labels[4]),
                ),
        );

        // 5: Members (group call)
        if is_group {
            let roster_open = self.show_roster;
            row = row.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("ac-dock-members")
                            .size(px(44.0))
                            .rounded_full()
                            .bg(if roster_open {
                                pal.accent_alpha(0.40)
                            } else {
                                pal.stage_surface
                            })
                            .border_1()
                            .border_color(if roster_open {
                                pal.accent_alpha(0.68)
                            } else {
                                pal.stage_border
                            })
                            .hover(move |s| s.bg(pal.stage_surface_hover))
                            .active(move |s| s.opacity(0.82))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_roster = !this.show_roster;
                                if this.show_roster {
                                    this.show_devices = false;
                                }
                                cx.notify();
                            }))
                            .child(icon(IconKind::Users, 19.0, pal.stage_text)),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CAPTION))
                            .text_color(pal.stage_muted)
                            .child(labels[5]),
                    ),
            );
        }

        // 6: End
        row = row.child(dock_btn(
            "ac-dock-end",
            IconKind::PhoneOff,
            labels[6],
            DockBtnTone::Danger,
            pal,
            move |_, cx| {
                if is_group {
                    actions::call_group::group_hangup(cx);
                } else {
                    actions::call::call_hangup(cx);
                }
            },
        ));

        // Clear Liquid Glass floating capsule docked 18px above the media stage bottom with a
        // subtle 35% dark dimming scrim beneath for bright video legibility (`liquid-glass.md`).
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .pb(px(18.0))
            .pt(px(28.0))
            .px(px(16.0))
            .bg(gpui::linear_gradient(
                180.0,
                gpui::linear_color_stop(gpui::transparent_black(), 0.0),
                gpui::linear_color_stop(pal.black_alpha(0.35), 1.0),
            ))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .px(px(20.0))
                    .py(px(10.0))
                    .rounded_full()
                    .bg(pal.stage_glass)
                    .border_1()
                    .border_color(pal.stage_border)
                    .shadow(Elevation::popover(true))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(row),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum DockBtnTone {
    Neutral,
    Active,
    Off,
    Danger,
}

fn dock_btn(
    id: &'static str,
    ico: IconKind,
    label: &'static str,
    tone: DockBtnTone,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, hover_bg, border) = match tone {
        DockBtnTone::Danger => (
            pal.stage_danger,
            pal.danger_alpha(0.86),
            pal.danger_alpha(0.65),
        ),
        DockBtnTone::Active => (
            pal.accent_alpha(0.40),
            pal.accent_alpha(0.55),
            pal.accent_alpha(0.68),
        ),
        DockBtnTone::Off => (
            pal.danger_alpha(0.24),
            pal.danger_alpha(0.34),
            pal.danger_alpha(0.45),
        ),
        DockBtnTone::Neutral => (pal.stage_surface, pal.stage_surface_hover, pal.stage_border),
    };

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.0))
        .child(
            div()
                .id(id)
                .size(px(44.0))
                .rounded_full()
                .bg(bg)
                .border_1()
                .border_color(border)
                .hover(move |s| s.bg(hover_bg))
                .active(move |s| s.opacity(0.82))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
                .child(icon(ico, 19.0, pal.stage_text)),
        )
        .child(
            div()
                .text_size(pal.fs(TypeScale::CAPTION))
                .text_color(pal.stage_muted)
                .child(label),
        )
        .into_any_element()
}

pub(super) fn status_chip(text: &str, bg: gpui::Hsla, fg: gpui::Hsla, pal: Palette) -> AnyElement {
    div()
        .px(px(12.0))
        .py(px(5.0))
        .rounded_full()
        .bg(bg)
        .text_size(pal.fs(TypeScale::CALLOUT))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(text.to_string())
        .into_any_element()
}
