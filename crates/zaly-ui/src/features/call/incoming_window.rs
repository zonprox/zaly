//! Standalone transparent GPUI floating window for incoming 1-1 & group calls.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, App, BoxShadow, Context, ElementId, FontWeight, MouseButton,
    SharedString, Subscription, Window, div, linear_color_stop, linear_gradient, point, px,
};
use zalo_domain::i18n::t;
use zaly_state::{AppRegistry, IncomingPopupState, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::palette_from_app;
use crate::design::tokens::call_action_gradients;

pub(super) const POPUP_W: f32 = 348.0;
const CARD_H: f32 = 344.0;
const QR_GAP: f32 = 8.0;
const MAX_QR_ITEMS: usize = 5;

fn qr_popover_height(reply_count: usize) -> f32 {
    let n = reply_count.clamp(1, MAX_QR_ITEMS) as f32;
    58.0 + n * 41.0
}

pub(super) fn incoming_window_height(popup: &IncomingPopupState, cx: &App) -> f32 {
    if popup.is_group {
        return CARD_H;
    }
    let s = AppRegistry::get(cx).settings.read(cx);
    let count = if !s.shell_settings.quick_reply_enabled {
        0
    } else if !s.shell_settings.quick_replies.is_empty() {
        s.shell_settings.quick_replies.len().min(MAX_QR_ITEMS)
    } else {
        popup.quick_replies.len().min(MAX_QR_ITEMS)
    };
    if count > 0 {
        CARD_H + QR_GAP + qr_popover_height(count)
    } else {
        CARD_H
    }
}

/// Check whether the incoming-call floating window is currently open.
pub fn is_open(cx: &App) -> bool {
    AppRegistry::try_get(cx)
        .and_then(|reg| reg.call_windows.lock().ok())
        .is_some_and(|g| g.incoming_window.is_some())
}

/// GPUI view for the transparent floating incoming-call window.
pub struct IncomingCallWindowView {
    popup: IncomingPopupState,
    show_quick_replies: bool,
    qr_closing: bool,
    qr_anim_gen: u64,
    hover_decline: bool,
    hover_qr: bool,
    qr_leave_gen: u64,
    _subs: Vec<Subscription>,
}

impl IncomingCallWindowView {
    pub fn new(popup: IncomingPopupState, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let subs = vec![
            cx.observe(&reg.session, |_, _, cx| cx.notify()),
            cx.observe(&reg.call, |_, _, cx| cx.notify()),
            cx.observe(&reg.settings, |_, _, cx| cx.notify()),
        ];
        Self {
            popup,
            show_quick_replies: false,
            qr_closing: false,
            qr_anim_gen: 0,
            hover_decline: false,
            hover_qr: false,
            qr_leave_gen: 0,
            _subs: subs,
        }
    }

    pub fn set_popup(
        &mut self,
        popup: IncomingPopupState,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.popup != popup {
            let new_call = self.popup.call_id != popup.call_id;
            self.popup = popup;
            if new_call && (self.show_quick_replies || self.qr_closing) {
                self.show_quick_replies = false;
                self.qr_closing = false;
                self.hover_decline = false;
                self.hover_qr = false;
            }
            cx.notify();
        }
    }

    fn current_reply_count(&self, cx: &App) -> usize {
        if self.popup.is_group {
            return 0;
        }
        let s = AppRegistry::get(cx).settings.read(cx);
        if !s.shell_settings.quick_reply_enabled {
            0
        } else if !s.shell_settings.quick_replies.is_empty() {
            s.shell_settings.quick_replies.len().min(MAX_QR_ITEMS)
        } else {
            self.popup.quick_replies.len().min(MAX_QR_ITEMS)
        }
    }

    fn set_quick_replies_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if open {
            if self.show_quick_replies && !self.qr_closing {
                return;
            }
            if self.current_reply_count(cx) == 0 {
                return;
            }
            self.show_quick_replies = true;
            self.qr_closing = false;
            self.qr_anim_gen = self.qr_anim_gen.wrapping_add(1);
            cx.notify();
        } else {
            if !self.show_quick_replies || self.qr_closing {
                return;
            }
            self.qr_closing = true;
            let anim_gen = self.qr_anim_gen.wrapping_add(1);
            self.qr_anim_gen = anim_gen;
            cx.notify();
            cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(165))
                    .await;
                let _ = weak.update_in(cx, |this, _window, cx| {
                    if this.qr_closing && this.qr_anim_gen == anim_gen {
                        this.show_quick_replies = false;
                        this.qr_closing = false;
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    fn on_qr_hover_change(
        &mut self,
        is_decline_btn: bool,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_decline_btn {
            self.hover_decline = hovered;
        } else {
            self.hover_qr = hovered;
        }
        if self.hover_decline || self.hover_qr {
            self.qr_leave_gen = self.qr_leave_gen.wrapping_add(1);
            self.set_quick_replies_open(true, window, cx);
        } else {
            let generation = self.qr_leave_gen.wrapping_add(1);
            self.qr_leave_gen = generation;
            cx.spawn_in(window, async move |weak, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(320))
                    .await;
                let _ = weak.update_in(cx, |this, window, cx| {
                    if this.qr_leave_gen == generation && !this.hover_decline && !this.hover_qr {
                        this.set_quick_replies_open(false, window, cx);
                    }
                });
            })
            .detach();
        }
    }
}

impl Render for IncomingCallWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let (logged_in, app_locked) = {
            let sess = reg.session.read(cx);
            (sess.logged_in, sess.app_locked)
        };
        let (lang, cfg_qr_enabled, cfg_replies, hide_names) = {
            let s = reg.settings.read(cx);
            (
                s.lang(),
                s.shell_settings.quick_reply_enabled,
                s.shell_settings.quick_replies.clone(),
                AntiPeekFlags::from_settings(&s.shell_settings).hide_names,
            )
        };
        let pal = palette_from_app(cx);
        let (card_grad_top, card_grad_bot) = pal.stage_card_grad();
        let action_grads = call_action_gradients();
        if !logged_in || app_locked {
            return div().size_full().bg(gpui::transparent_black()).child(
                div()
                    .w(px(POPUP_W))
                    .h(px(CARD_H))
                    .px(px(20.0))
                    .py(px(24.0))
                    .bg(linear_gradient(
                        162.0,
                        linear_color_stop(card_grad_top, 0.0),
                        linear_color_stop(card_grad_bot, 1.0),
                    ))
                    .border_1()
                    .border_color(pal.stage_accent_alpha(0.36))
                    .rounded(px(20.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.0))
                    .child(icon(IconKind::Lock, 28.0, pal.stage_accent_fg()))
                    .child(
                        div()
                            .text_size(pal.fs(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.white())
                            .child(t(lang, "Ứng dụng đang khoá", "App is locked")),
                    ),
            );
        }
        let p = self.popup.clone();

        let replies: Vec<String> = if p.is_group || !cfg_qr_enabled {
            Vec::new()
        } else if !cfg_replies.is_empty() {
            cfg_replies
        } else {
            p.quick_replies.clone()
        };
        let has_qr = !replies.is_empty();

        let badge_text = if p.is_group {
            if p.video {
                t(lang, "Cuộc gọi video nhóm", "Group video call")
            } else {
                t(lang, "Cuộc gọi nhóm đến", "Incoming group call")
            }
        } else if p.video {
            t(lang, "Cuộc gọi video đến", "Incoming video call")
        } else {
            t(lang, "Cuộc gọi thoại đến", "Incoming voice call")
        };

        let av = render_avatar(&p.avatar, &p.name, 84.0, p.is_group, pal, cx);
        let is_group_close = p.is_group;
        let is_group_accept = p.is_group;
        let is_video_accept = p.video;
        let is_group_decline = p.is_group;

        let top_bar = div()
            .id("inc-win-drag-bar")
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .cursor_grab()
            .on_mouse_down(MouseButton::Left, |_, window, _| {
                window.start_window_move();
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(11.0))
                    .py(px(4.0))
                    .rounded_full()
                    .bg(pal.white_alpha(0.08))
                    .border_1()
                    .border_color(pal.white_alpha(0.12))
                    .child(icon(
                        if p.video {
                            IconKind::Video
                        } else {
                            IconKind::Phone
                        },
                        13.0,
                        pal.stage_accent_fg(),
                    ))
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.stage_accent_fg())
                            .child(badge_text),
                    ),
            )
            .child(
                div()
                    .id("inc-win-close")
                    .size(px(28.0))
                    .rounded_full()
                    .bg(pal.white_alpha(0.07))
                    .border_1()
                    .border_color(pal.white_alpha(0.10))
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if is_group_close {
                            actions::call_group::group_decline(cx);
                        } else {
                            actions::call::call_decline(cx);
                        }
                    })
                    .child(icon(IconKind::Close, 14.0, pal.stage_text)),
            );

        let caller_halo_inner = div()
            .p(px(4.0))
            .rounded_full()
            .bg(pal.stage_accent_alpha(0.24))
            .child(av);
        let caller_halo: gpui::AnyElement = if pal.reduce_motion {
            div()
                .p(px(5.0))
                .rounded_full()
                .bg(pal.stage_accent_alpha(0.14))
                .child(caller_halo_inner)
                .into_any_element()
        } else {
            div()
                .p(px(5.0))
                .rounded_full()
                .bg(pal.stage_accent_alpha(0.14))
                .with_animation(
                    "inc-caller-halo-outer",
                    Animation::new(Duration::from_millis(1450)).repeat(),
                    |el, delta| {
                        let wave = (delta * std::f32::consts::PI).sin();
                        el.opacity(0.76 + 0.24 * wave)
                    },
                )
                .child(caller_halo_inner)
                .into_any_element()
        };

        let caller_block = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
            .py(px(2.0))
            .child(caller_halo)
            .child(
                div()
                    .id("inc-caller-name-wrap")
                    .group("inc-caller-name")
                    .max_w_full()
                    .px(px(6.0))
                    .pt(px(2.0))
                    .flex()
                    .justify_center()
                    .child(mask_text_dots(
                        div()
                            .max_w_full()
                            .text_size(pal.fs(17.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.white())
                            .text_center()
                            .truncate()
                            .child(p.name.clone())
                            .into_any_element(),
                        "••••••",
                        hide_names,
                        "inc-caller-name",
                        17.0,
                        pal.white(),
                    )),
            )
            .child(
                div()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.stage_accent_fg())
                    .text_center()
                    .child(t(lang, "Đang đổ chuông…", "Ringing…")),
            );

        let mut actions_row = div()
            .w_full()
            .flex()
            .items_start()
            .justify_center()
            .gap(px(22.0));

        if p.video && !p.is_group {
            actions_row = actions_row.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .pt(px(2.0))
                    .child(
                        div()
                            .id("inc-btn-nocam")
                            .size(px(50.0))
                            .rounded_full()
                            .bg(pal.white_alpha(0.11))
                            .border_1()
                            .border_color(pal.white_alpha(0.16))
                            .hover(move |s| s.bg(pal.white_alpha(0.22)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::call::call_accept_opts(is_video_accept, false, true, cx);
                            })
                            .child(icon(IconKind::CameraOff, 21.0, pal.stage_text)),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.stage_muted)
                            .whitespace_nowrap()
                            .child(t(lang, "Không mở cam", "No camera")),
                    ),
            );
        }

        let accept_label = if p.is_group {
            t(lang, "Tham gia", "Join")
        } else if p.video {
            t(lang, "Trả lời video", "Answer video")
        } else {
            t(lang, "Trả lời", "Answer")
        };
        let (acc_t, acc_b, acc_ht, acc_hb) = action_grads.accept;
        let (dec_t, dec_b, dec_ht, dec_hb) = action_grads.decline;
        actions_row = actions_row.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("inc-btn-accept")
                        .size(px(54.0))
                        .rounded_full()
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(acc_t, 0.0),
                            linear_color_stop(acc_b, 1.0),
                        ))
                        .shadow(vec![BoxShadow {
                            color: pal.stage_success_alpha(0.42),
                            offset: point(px(0.0), px(6.0)),
                            blur_radius: px(16.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .hover(move |s| {
                            s.bg(linear_gradient(
                                180.0,
                                linear_color_stop(acc_ht, 0.0),
                                linear_color_stop(acc_hb, 1.0),
                            ))
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let reg = AppRegistry::get(cx);
                            let s = reg.session.read(cx);
                            if !s.logged_in || s.app_locked {
                                return;
                            }
                            if is_group_accept {
                                actions::call_group::group_accept(cx);
                            } else {
                                actions::call::call_accept(is_video_accept, cx);
                            }
                        })
                        .child(icon(
                            if p.video {
                                IconKind::Video
                            } else {
                                IconKind::Phone
                            },
                            22.0,
                            pal.white(),
                        )),
                )
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.stage_muted)
                        .whitespace_nowrap()
                        .child(accept_label),
                ),
        );

        let mut decline_col = div()
            .id("inc-reject-wrap")
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0));
        if has_qr {
            decline_col = decline_col
                .on_hover(cx.listener(|this, hovered, window, cx| {
                    this.on_qr_hover_change(true, *hovered, window, cx);
                }))
                .on_mouse_move(cx.listener(|this, _, window, cx| {
                    if !this.hover_decline || !this.show_quick_replies || this.qr_closing {
                        this.on_qr_hover_change(true, true, window, cx);
                    }
                }));
        }
        decline_col = decline_col
            .child(
                div()
                    .id("inc-btn-decline")
                    .size(px(54.0))
                    .rounded_full()
                    .bg(linear_gradient(
                        180.0,
                        linear_color_stop(dec_t, 0.0),
                        linear_color_stop(dec_b, 1.0),
                    ))
                    .shadow(vec![BoxShadow {
                        color: pal.stage_danger_alpha(0.40),
                        offset: point(px(0.0), px(6.0)),
                        blur_radius: px(16.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .hover(move |s| {
                        s.bg(linear_gradient(
                            180.0,
                            linear_color_stop(dec_ht, 0.0),
                            linear_color_stop(dec_hb, 1.0),
                        ))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if is_group_decline {
                            actions::call_group::group_decline(cx);
                        } else {
                            actions::call::call_decline(cx);
                        }
                    })
                    .child(icon(IconKind::PhoneOff, 22.0, pal.white())),
            )
            .child(
                div()
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.stage_muted)
                    .whitespace_nowrap()
                    .child(t(lang, "Từ chối", "Decline")),
            );
        actions_row = actions_row.child(decline_col);

        let card = div()
            .w(px(POPUP_W))
            .h(px(CARD_H))
            .flex_shrink_0()
            .px(px(20.0))
            .pt(px(16.0))
            .pb(px(22.0))
            .bg(linear_gradient(
                162.0,
                linear_color_stop(card_grad_top, 0.0),
                linear_color_stop(card_grad_bot, 1.0),
            ))
            .border_1()
            .border_color(pal.stage_accent_alpha(0.36))
            .rounded(px(20.0))
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0))
            .child(top_bar)
            .child(caller_block)
            .child(actions_row);

        let mut stack = div()
            .size_full()
            .bg(gpui::transparent_black())
            .flex()
            .flex_col()
            .items_start()
            .child(card);

        if has_qr && self.show_quick_replies {
            let mut qr_card = div()
                .w(px(POPUP_W))
                .flex_shrink_0()
                .px(px(10.0))
                .py(px(10.0))
                .rounded(px(14.0))
                .bg(pal.stage_card())
                .border_1()
                .border_color(pal.stage_accent_alpha(0.34))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(3.0))
                        .pb(px(3.0))
                        .child(icon(IconKind::Chat, 12.0, pal.stage_accent_fg()))
                        .child(
                            div()
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.stage_accent_fg())
                                .child(t(
                                    lang,
                                    "Từ chối & gửi tin nhắn nhanh",
                                    "Decline & send quick reply",
                                )),
                        ),
                );

            for (idx, msg) in replies.iter().take(MAX_QR_ITEMS).enumerate() {
                let msg_send = msg.clone();
                let expected_call_id = p.call_id.clone();
                let is_group_qr = p.is_group;
                qr_card = qr_card.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "inc-qr-item-{idx}"
                        ))))
                        .w_full()
                        .h(px(34.0))
                        .flex_shrink_0()
                        .px(px(11.0))
                        .rounded(px(10.0))
                        .bg(pal.white_alpha(0.05))
                        .border_1()
                        .border_color(pal.white_alpha(0.08))
                        .hover(move |s| {
                            s.bg(pal.stage_accent_alpha(0.24))
                                .border_color(pal.stage_accent_alpha(0.45))
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if is_group_qr {
                                return;
                            }
                            let can_reply = {
                                let reg = AppRegistry::get(cx);
                                let s = reg.session.read(cx);
                                !s.app_locked
                                    && s.logged_in
                                    && reg.call.read(cx).call_state.as_ref().is_some_and(|c| {
                                        c.state == "incoming"
                                            && c.call_id.to_string() == expected_call_id
                                            && !c.peer_uid.trim().is_empty()
                                    })
                            };
                            if can_reply {
                                actions::call::call_decline_with_reply(msg_send.clone(), cx);
                            }
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.stage_text)
                                .child(msg.clone()),
                        )
                        .child(icon(IconKind::Send, 13.0, pal.stage_accent_fg())),
                );
            }

            let closing = self.qr_closing;
            let anim_id = ElementId::Name(SharedString::from(format!(
                "inc-qr-anim-{}-{}",
                if closing { "out" } else { "in" },
                self.qr_anim_gen
            )));
            let anim_dur = if closing {
                Duration::from_millis(155)
            } else {
                Duration::from_millis(210)
            };

            let qr_bridge = div()
                .id("inc-qr-panel")
                .w(px(POPUP_W))
                .pt(px(QR_GAP))
                .on_hover(cx.listener(|this, hovered, window, cx| {
                    this.on_qr_hover_change(false, *hovered, window, cx);
                }))
                .on_mouse_move(cx.listener(|this, _, window, cx| {
                    if !this.hover_qr {
                        this.on_qr_hover_change(false, true, window, cx);
                    }
                }))
                .child(if pal.reduce_motion {
                    if closing {
                        div().into_any_element()
                    } else {
                        qr_card.into_any_element()
                    }
                } else {
                    qr_card
                        .with_animation(anim_id, Animation::new(anim_dur), move |el, delta| {
                            let ease = 1.0 - (1.0 - delta).powi(3);
                            let p = if closing { 1.0 - ease } else { ease };
                            el.opacity(p).mt(px(-10.0 * (1.0 - p)))
                        })
                        .into_any_element()
                });

            stack = stack.child(qr_bridge);
        }

        let _ = window;
        stack
    }
}
