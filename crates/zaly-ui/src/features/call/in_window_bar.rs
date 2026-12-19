//! Compact in-window incoming call banner (`render_call_bar`) and floating edge pill (`CallPillView`).

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Context, ElementId, FontWeight,
    MouseButton, MouseMoveEvent, MouseUpEvent, SharedString, Subscription, Window, div,
    linear_color_stop, linear_gradient, point, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zaly_state::stores::CallUi;
use zaly_state::{ActiveModal, AppEvent, AppRegistry, GroupUi, actions};

use crate::design::format::{fmt_dur, now_ms};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::{Palette, dark_palette, palette_from_app};

const PILL_COLLAPSED_W: f32 = 58.0;
const PILL_EXPANDED_1V1_W: f32 = 286.0;
const PILL_EXPANDED_GRP_W: f32 = 322.0;

fn elapsed_label(started_ms: i64) -> String {
    if started_ms <= 0 {
        return String::new();
    }
    let secs = ((now_ms() - started_ms).max(0) / 1000) as u64;
    fmt_dur(secs)
}

/// Floating incoming-call banner above the chat pane when the standalone popup window is closed.
pub fn render_call_bar(_window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let reg = AppRegistry::get(cx);
    {
        let sess = reg.session.read(cx);
        if !sess.logged_in || sess.app_locked {
            return None;
        }
    }
    let (lang, hide_names, call_opt, grp_opt) = {
        let s = reg.settings.read(cx);
        let c = reg.call.read(cx);
        (
            s.lang(),
            AntiPeekFlags::from_settings(&s.shell_settings).hide_names,
            c.call_state.clone(),
            c.group_call.clone(),
        )
    };
    let pal = palette_from_app(cx);

    if let Some(call) = call_opt {
        let ended = call.state == "ended" || call.state == "incoming-ended";
        if !ended && call.state == "incoming" && !super::incoming_window::is_open(cx) {
            return Some(render_incoming_1v1_bar(&call, lang, hide_names, pal, cx));
        }
    }

    if let Some(grp) = grp_opt {
        let ended = grp.state == "ended" || grp.state == "incoming-ended";
        if !ended && grp.incoming() && !super::incoming_window::is_open(cx) {
            return Some(render_incoming_group_bar(&grp, lang, hide_names, pal, cx));
        }
    }

    None
}

/// Floating active-call pill docked to the right edge of the chat pane.
pub struct CallPillView {
    top_y: f32,
    hovered: bool,
    hover_gen: u64,
    dragging: bool,
    drag_start_mouse_y: f32,
    drag_start_top_y: f32,
    drag_moved: bool,
    _sub: Subscription,
}

impl CallPillView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let call_entity = AppRegistry::get(cx).call.clone();
        let sub = cx.observe(&call_entity, |_, _, cx| cx.notify());
        cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let active = cx.update(|cx| {
                    let Some(reg) = AppRegistry::try_get(cx) else {
                        return false;
                    };
                    let c = reg.call.read(cx);
                    let c_act = c.call_state.as_ref().is_some_and(|st| {
                        !matches!(st.state.as_str(), "incoming" | "ended" | "incoming-ended")
                    });
                    let g_act = c.group_call.as_ref().is_some_and(|g| {
                        !g.incoming() && !matches!(g.state.as_str(), "ended" | "incoming-ended")
                    });
                    c_act || g_act
                });
                if active && weak.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();

        Self {
            top_y: 68.0,
            hovered: false,
            hover_gen: 0,
            dragging: false,
            drag_start_mouse_y: 0.0,
            drag_start_top_y: 68.0,
            drag_moved: false,
            _sub: sub,
        }
    }

    fn pill_action_btn(
        id: &'static str,
        ico: IconKind,
        icon_size: f32,
        tip: &'static str,
        active_off: bool,
        danger: bool,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let pal = dark_palette();
        let (bg, hover_bg, fg) = if danger {
            (pal.stage_danger, pal.stage_danger_hover(), pal.white())
        } else if active_off {
            (
                pal.stage_danger_alpha(0.24),
                pal.stage_danger_alpha(0.36),
                pal.stage_danger_fg(),
            )
        } else {
            (pal.stage_surface, pal.white_alpha(0.22), pal.stage_text)
        };

        div()
            .id(id)
            .size(px(30.0))
            .rounded_full()
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_click(window, cx);
            })
            .child(icon(ico, icon_size, fg))
            .into_any_element()
    }
}

impl Render for CallPillView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        {
            let sess = reg.session.read(cx);
            if !sess.logged_in || sess.app_locked {
                return div().into_any_element();
            }
        }
        let (lang, hide_names, call_opt, grp_opt) = {
            let s = reg.settings.read(cx);
            let c = reg.call.read(cx);
            (
                s.lang(),
                AntiPeekFlags::from_settings(&s.shell_settings).hide_names,
                c.call_state.clone(),
                c.group_call.clone(),
            )
        };
        let pal = palette_from_app(cx);

        enum ActivePill {
            OneToOne(CallUi),
            Group(GroupUi),
        }

        let active_pill = if let Some(c) = call_opt {
            if !matches!(c.state.as_str(), "incoming" | "ended" | "incoming-ended") {
                Some(ActivePill::OneToOne(c))
            } else {
                None
            }
        } else if let Some(g) = grp_opt {
            if !g.incoming() && !matches!(g.state.as_str(), "ended" | "incoming-ended") {
                Some(ActivePill::Group(g))
            } else {
                None
            }
        } else {
            None
        };

        let Some(pill_kind) = active_pill else {
            if self.dragging || self.hovered {
                self.dragging = false;
                self.hovered = false;
            }
            return div().into_any_element();
        };

        let vp_h = f32::from(window.viewport_size().height).max(300.0);
        let max_y = (vp_h - 68.0).max(68.0);
        self.top_y = self.top_y.clamp(12.0, max_y);

        let is_group = matches!(pill_kind, ActivePill::Group(_));
        let expanded_w = if is_group {
            PILL_EXPANDED_GRP_W
        } else {
            PILL_EXPANDED_1V1_W
        };
        let expanded = self.hovered || self.dragging;

        let (name, avatar, sub_text, muted) = match &pill_kind {
            ActivePill::OneToOne(c) => {
                let dur = elapsed_label(c.started_ms);
                let state_txt = match c.state.as_str() {
                    "calling" => t(lang, "Đang gọi…", "Calling…"),
                    "connecting" => t(lang, "Đang kết nối…", "Connecting…"),
                    "connected" => t(lang, "Đang gọi", "In call"),
                    other => other,
                };
                let sub = if dur.is_empty() {
                    state_txt.to_string()
                } else {
                    format!("{state_txt} · {dur}")
                };
                (c.name.clone(), c.avatar.clone(), sub, c.muted)
            }
            ActivePill::Group(g) => {
                let dur = elapsed_label(g.started_ms);
                let active_cnt = g
                    .members
                    .iter()
                    .filter(|m| m.me || !matches!(m.call_state, 0 | 4))
                    .count()
                    .max(g.count.max(0) as usize);
                let count_lbl = if active_cnt > 0 {
                    if lang.is_en() {
                        if active_cnt == 1 {
                            "1 participant".to_string()
                        } else {
                            format!("{active_cnt} participants")
                        }
                    } else {
                        format!("{active_cnt} người")
                    }
                } else {
                    t(lang, "Cuộc gọi nhóm", "Group call").to_string()
                };
                let sub = if dur.is_empty() {
                    count_lbl
                } else {
                    format!("{count_lbl} · {dur}")
                };
                (g.name.clone(), g.avatar.clone(), sub, g.muted)
            }
        };

        let av = render_avatar(&avatar, &name, 32.0, is_group, pal, cx);

        let grip = div()
            .flex()
            .flex_col()
            .gap(px(2.5))
            .px(px(2.0))
            .py(px(4.0))
            .opacity(if self.dragging { 0.9 } else { 0.55 })
            .flex_shrink_0()
            .child(div().size(px(3.0)).rounded_full().bg(pal.stage_accent_fg()))
            .child(div().size(px(3.0)).rounded_full().bg(pal.stage_accent_fg()))
            .child(div().size(px(3.0)).rounded_full().bg(pal.stage_accent_fg()));

        let av_wrap = div().relative().flex_shrink_0().child(av).child(
            div()
                .absolute()
                .right(px(-1.0))
                .bottom(px(-1.0))
                .size(px(9.0))
                .rounded_full()
                .bg(pal.stage_success_hover())
                .border_2()
                .border_color(pal.stage_card())
                .shadow(vec![BoxShadow {
                    color: pal.stage_success_alpha(0.85),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(6.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        );

        let meta = div()
            .w(px(140.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .min_w_0()
            .pr(px(4.0))
            .child(mask_text_dots(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.white())
                    .truncate()
                    .child(name)
                    .into_any_element(),
                "••••••",
                hide_names,
                "call-edge-pill",
                12.5,
                pal.white(),
            ))
            .child(
                div()
                    .text_size(pal.fs(11.0))
                    .text_color(pal.accent_fg)
                    .truncate()
                    .child(sub_text),
            );

        let mut row = div()
            .flex()
            .items_center()
            .gap(px(7.0))
            .pl(px(8.0))
            .pr(px(10.0))
            .py(px(6.0))
            .child(grip)
            .child(av_wrap)
            .child(meta);

        if is_group {
            row = row.child(Self::pill_action_btn(
                "callpill-grp-invite",
                IconKind::UserPlus,
                15.0,
                t(
                    lang,
                    "Mời thêm thành viên vào cuộc gọi",
                    "Invite more members to the call",
                ),
                false,
                false,
                move |_, cx| {
                    let reg = AppRegistry::cloned(cx);
                    let conv_id = reg
                        .call
                        .read(cx)
                        .group_call
                        .as_ref()
                        .map(|g| g.conv_id.clone())
                        .unwrap_or_default();
                    reg.overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::GroupCallInvite);
                        cx.notify();
                    });
                    if !conv_id.trim().is_empty() {
                        actions::call_group::load_call_group_roster(&conv_id, false, cx);
                    }
                },
            ));
        }

        row = row
            .child(Self::pill_action_btn(
                "callpill-mute",
                if muted {
                    IconKind::MicOff
                } else {
                    IconKind::Mic
                },
                15.0,
                if muted {
                    t(lang, "Bật micro", "Unmute microphone")
                } else {
                    t(lang, "Tắt micro", "Mute microphone")
                },
                muted,
                false,
                move |_, cx| {
                    if is_group {
                        actions::call_group::group_toggle_mute(cx);
                    } else {
                        actions::call::call_toggle_mute(cx);
                    }
                },
            ))
            .child(Self::pill_action_btn(
                "callpill-end",
                IconKind::PhoneOff,
                16.0,
                if is_group {
                    t(lang, "Rời cuộc gọi nhóm", "Leave group call")
                } else {
                    t(lang, "Kết thúc cuộc gọi", "End call")
                },
                false,
                true,
                move |_, cx| {
                    if is_group {
                        actions::call_group::group_hangup(cx);
                    } else {
                        actions::call::call_hangup(cx);
                    }
                },
            ));

        let pill_tip = if is_group {
            t(
                lang,
                "Kéo lên/xuống dọc mép phải · Bấm để quay lại cuộc gọi nhóm",
                "Drag up/down along right edge · Click to return to group call",
            )
        } else {
            t(
                lang,
                "Kéo lên/xuống dọc mép phải · Bấm để quay lại cuộc gọi",
                "Drag up/down along right edge · Click to return to call",
            )
        };

        let (grad_top, grad_bottom) = pal.stage_card_grad();
        let pill_box = div()
            .id("call-edge-pill")
            .group("call-edge-pill")
            .h(px(46.0))
            .rounded_l_full()
            .rounded_r(px(0.0))
            .bg(linear_gradient(
                135.0,
                linear_color_stop(grad_top, 0.0),
                linear_color_stop(grad_bottom, 1.0),
            ))
            .border_1()
            .border_r_0()
            .border_color(pal.stage_accent_alpha(if expanded { 0.56 } else { 0.42 }))
            .shadow(vec![
                BoxShadow {
                    color: pal.black_alpha(if expanded { 0.62 } else { 0.52 }),
                    offset: point(px(-8.0), px(10.0)),
                    blur_radius: px(if expanded { 34.0 } else { 26.0 }),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: pal.stage_accent_alpha(if expanded { 0.30 } else { 0.22 }),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(18.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ])
            .overflow_hidden()
            .flex()
            .items_center()
            .when(self.dragging, |d| d.cursor_ns_resize())
            .when(!self.dragging, |d| d.cursor_pointer())
            .tooltip(move |window, cx| Tooltip::new(pill_tip).build(window, cx))
            .on_hover(cx.listener(|this, hov, _, cx| {
                if this.hovered != *hov {
                    this.hovered = *hov;
                    this.hover_gen = this.hover_gen.wrapping_add(1);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.dragging = true;
                    this.drag_start_mouse_y = f32::from(ev.position.y);
                    this.drag_start_top_y = this.top_y;
                    this.drag_moved = false;
                    cx.notify();
                }),
            )
            .child(row);

        let animated_pill = if self.dragging || pal.reduce_motion {
            pill_box
                .w(px(if expanded {
                    expanded_w
                } else {
                    PILL_COLLAPSED_W
                }))
                .into_any_element()
        } else if self.hover_gen == 0 && !expanded {
            pill_box.w(px(PILL_COLLAPSED_W)).into_any_element()
        } else {
            let anim_id = ElementId::Name(SharedString::from(format!(
                "call-pill-slide-{}-{}",
                if expanded { "open" } else { "close" },
                self.hover_gen
            )));
            let from_w = if expanded {
                PILL_COLLAPSED_W
            } else {
                expanded_w
            };
            let to_w = if expanded {
                expanded_w
            } else {
                PILL_COLLAPSED_W
            };
            pill_box
                .with_animation(
                    anim_id,
                    Animation::new(Duration::from_millis(210)),
                    move |el, delta| {
                        let ease = 1.0 - (1.0 - delta).powi(3);
                        let cur_w = from_w + (to_w - from_w) * ease;
                        el.w(px(cur_w))
                    },
                )
                .into_any_element()
        };

        let anchor = div()
            .absolute()
            .right_0()
            .top(px(self.top_y))
            .child(animated_pill);

        if self.dragging {
            div()
                .id("call-pill-drag-capture")
                .absolute()
                .inset_0()
                .cursor_ns_resize()
                .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                    if !this.dragging {
                        return;
                    }
                    let dy = f32::from(ev.position.y) - this.drag_start_mouse_y;
                    if dy.abs() > 4.0 {
                        this.drag_moved = true;
                    }
                    let vp_h = f32::from(window.viewport_size().height).max(300.0);
                    let max_y = (vp_h - 68.0).max(68.0);
                    this.top_y = (this.drag_start_top_y + dy).clamp(12.0, max_y);
                    cx.notify();
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _ev: &MouseUpEvent, _, cx| {
                        let was_click = this.dragging && !this.drag_moved;
                        this.dragging = false;
                        this.drag_moved = false;
                        if was_click {
                            AppRegistry::cloned(cx).call.update(cx, |c, cx| {
                                if is_group {
                                    if let Some(g) = c.group_call.as_mut() {
                                        g.minimized = false;
                                    }
                                } else if let Some(st) = c.call_state.as_mut() {
                                    st.minimized = false;
                                }
                                cx.emit(AppEvent::SyncActiveCallWindow(c.active_call_snapshot()));
                                cx.notify();
                            });
                            super::active_window::focus_window(cx);
                        }
                        cx.notify();
                    }),
                )
                .child(anchor)
                .into_any_element()
        } else {
            anchor.into_any_element()
        }
    }
}

fn bar_pill_btn(
    id: &'static str,
    ico: IconKind,
    active_off: bool,
    danger: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let pal = dark_palette();
    let (bg, hover_bg, fg) = if danger {
        (pal.stage_danger, pal.stage_danger_hover(), pal.white())
    } else if active_off {
        (
            pal.stage_danger_alpha(0.25),
            pal.stage_danger_alpha(0.36),
            pal.stage_danger_fg(),
        )
    } else {
        (pal.white_alpha(0.14), pal.white_alpha(0.24), pal.white())
    };

    div()
        .id(id)
        .size(px(30.0))
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon(ico, 15.0, fg))
        .into_any_element()
}

fn render_incoming_1v1_bar(
    call: &CallUi,
    lang: Lang,
    hide_names: bool,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let av = render_avatar(&call.avatar, &call.name, 32.0, false, pal, cx);
    let sub = if call.video {
        t(
            lang,
            "Cuộc gọi video đến · Đang đổ chuông…",
            "Incoming video call · Ringing…",
        )
    } else {
        t(
            lang,
            "Cuộc gọi thoại đến · Đang đổ chuông…",
            "Incoming voice call · Ringing…",
        )
    };
    let is_video = call.video;

    let mut controls = div().flex().items_center().gap(px(6.0)).flex_shrink_0();
    if is_video {
        controls = controls.child(bar_pill_btn(
            "callbar-inc-nocam",
            IconKind::CameraOff,
            false,
            false,
            move |_, cx| actions::call::call_accept_opts(is_video, false, true, cx),
        ));
    }
    controls = controls
        .child(
            div()
                .id("callbar-inc-accept")
                .px(px(12.0))
                .py(px(5.0))
                .rounded_full()
                .bg(pal.stage_success_solid())
                .hover(move |s| s.bg(pal.stage_success_hover()))
                .text_color(pal.white())
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .flex()
                .items_center()
                .gap(px(5.0))
                .cursor_pointer()
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::call::call_accept(is_video, cx);
                })
                .child(icon(
                    if is_video {
                        IconKind::Video
                    } else {
                        IconKind::Phone
                    },
                    14.0,
                    pal.white(),
                ))
                .child(t(lang, "Trả lời", "Answer")),
        )
        .child(bar_pill_btn(
            "callbar-inc-decline",
            IconKind::PhoneOff,
            false,
            true,
            move |_, cx| actions::call::call_decline(cx),
        ));

    div()
        .id("call-bar-incoming-1v1")
        .w_full()
        .px(px(14.0))
        .py(px(8.0))
        .bg(pal.stage_card())
        .border_t_1()
        .border_color(pal.stage_accent_alpha(0.35))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .id("callbar-inc-1v1-id")
                .group("callbar-inc-1v1-id")
                .flex()
                .items_center()
                .gap(px(10.0))
                .min_w_0()
                .child(av)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(mask_text_dots(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.white())
                                .truncate()
                                .child(call.name.clone())
                                .into_any_element(),
                            "••••••",
                            hide_names,
                            "callbar-inc-1v1-id",
                            13.5,
                            pal.white(),
                        ))
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.stage_accent_fg())
                                .truncate()
                                .child(sub),
                        ),
                ),
        )
        .child(controls)
        .into_any_element()
}

fn render_incoming_group_bar(
    grp: &GroupUi,
    lang: Lang,
    hide_names: bool,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let av = render_avatar(&grp.avatar, &grp.name, 32.0, true, pal, cx);
    let sub = if grp.video {
        t(
            lang,
            "Cuộc gọi video nhóm đến · Đang đổ chuông…",
            "Incoming group video call · Ringing…",
        )
    } else {
        t(
            lang,
            "Cuộc gọi nhóm đến · Đang đổ chuông…",
            "Incoming group call · Ringing…",
        )
    };

    div()
        .id("call-bar-incoming-grp")
        .w_full()
        .px(px(14.0))
        .py(px(8.0))
        .bg(pal.stage_card())
        .border_t_1()
        .border_color(pal.stage_accent_alpha(0.35))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .id("callbar-inc-grp-id")
                .group("callbar-inc-grp-id")
                .flex()
                .items_center()
                .gap(px(10.0))
                .min_w_0()
                .child(av)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(mask_text_dots(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.white())
                                .truncate()
                                .child(grp.name.clone())
                                .into_any_element(),
                            "••••••",
                            hide_names,
                            "callbar-inc-grp-id",
                            13.5,
                            pal.white(),
                        ))
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.stage_accent_fg())
                                .truncate()
                                .child(sub),
                        ),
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
                        .id("callbar-ginc-accept")
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded_full()
                        .bg(pal.stage_success_solid())
                        .hover(move |s| s.bg(pal.stage_success_hover()))
                        .text_color(pal.white())
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::call_group::group_accept(cx);
                        })
                        .child(icon(IconKind::Video, 14.0, pal.white()))
                        .child(t(lang, "Tham gia", "Join")),
                )
                .child(bar_pill_btn(
                    "callbar-ginc-decline",
                    IconKind::PhoneOff,
                    false,
                    true,
                    move |_, cx| actions::call_group::group_decline(cx),
                )),
        )
        .into_any_element()
}
