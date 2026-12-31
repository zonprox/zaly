//! Main image/video stage, prev/next arrows, and reaction dock for [`LightboxView`].

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, ImageSource, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, ScrollDelta, ScrollEvent, SharedString, div, img, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::preview::clamp_pan;
use zalo_content::reaction::can_send_reaction;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zalo_domain::model::media::MediaFailureKind;
use zaly_state::{AppRegistry, LightboxItem, media_cache};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{failure_kind_of, retry_failed_src};
use crate::design::theme::{Palette, dark_palette};
use crate::design::tokens::{Radius, TypeScale};
use crate::features::chat::reaction::{render_heart_bursts, render_reaction_pills};

use super::lightbox::LightboxView;
use super::lightbox_bars::request_lb_image;
use super::lightbox_video::VideoStageProps;

const WHEEL_FACTOR: f64 = 1.15;

pub(super) struct StageWrapProps<'a> {
    pub item: &'a LightboxItem,
    pub rot: u32,
    pub index: usize,
    pub total: usize,
    pub vw: f32,
    pub vh: f32,
    pub top_bar_h: f32,
    pub strip_h: f32,
    pub media_fs: bool,
    pub lang: Lang,
    pub pal: Palette,
}

struct ImageStageProps<'a> {
    url: &'a str,
    thumb: &'a str,
    rot: u32,
    stage_w: f32,
    stage_h: f32,
    lang: Lang,
}

impl LightboxView {
    pub(super) fn render_stage_wrap(
        &self,
        props: StageWrapProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let StageWrapProps {
            item,
            rot,
            index,
            total,
            vw,
            vh,
            top_bar_h,
            strip_h,
            media_fs,
            lang,
            pal,
        } = props;
        let is_video = item.video;
        let multi = total > 1;
        let stage_w = if media_fs {
            vw
        } else {
            (vw - 128.0).max(320.0)
        };
        let stage_h = if media_fs {
            vh
        } else {
            (vh - top_bar_h - strip_h - 24.0).max(240.0)
        };

        let stage_inner = if is_video {
            self.render_video_stage(
                VideoStageProps {
                    url: &item.url,
                    thumb: &item.thumb,
                    vw,
                    vh,
                    top_bar_h,
                    strip_h,
                    media_fs,
                    lang,
                    pal,
                },
                cx,
            )
        } else {
            self.render_image_stage(
                ImageStageProps {
                    url: &item.url,
                    thumb: &item.thumb,
                    rot,
                    stage_w,
                    stage_h,
                    lang,
                },
                cx,
            )
        };

        let stage = div()
            .id("lb-stage")
            .relative()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .on_scroll(cx.listener(move |this, ev: &ScrollEvent, _window, cx| {
                cx.stop_propagation();
                let dy = match ev.delta {
                    ScrollDelta::Lines(p) => p.y as f64,
                    ScrollDelta::Pixels(p) => f32::from(p.y) as f64,
                };
                if dy.abs() < f64::EPSILON {
                    return;
                }
                let factor = if dy > 0.0 {
                    WHEEL_FACTOR
                } else {
                    1.0 / WHEEL_FACTOR
                };
                this.zoom_by(factor, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, ev: &MouseDownEvent, _window, cx| {
                    cx.stop_propagation();
                    this.did_pan_drag = false;
                    if ev.click_count >= 2 {
                        if this.zoom > 1.05 {
                            this.reset_zoom(cx);
                        } else {
                            this.zoom = 2.0;
                            cx.notify();
                        }
                        return;
                    }
                    if this.zoom > 1.01 {
                        let mx = f32::from(ev.position.x) as f64;
                        let my = f32::from(ev.position.y) as f64;
                        this.pan_drag = Some((mx, my, this.pan_x, this.pan_y));
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                let Some((sx, sy, tx0, ty0)) = this.pan_drag else {
                    return;
                };
                if ev.pressed_button != Some(MouseButton::Left) {
                    this.pan_drag = None;
                    cx.notify();
                    return;
                }
                let mx = f32::from(ev.position.x) as f64;
                let my = f32::from(ev.position.y) as f64;
                if (mx - sx).hypot(my - sy) > 4.0 {
                    this.did_pan_drag = true;
                }
                this.pan_x = clamp_pan(tx0 + (mx - sx));
                this.pan_y = clamp_pan(ty0 + (my - sy));
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    if this.pan_drag.is_some() {
                        this.pan_drag = None;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _ev: &MouseUpEvent, _window, cx| {
                    if this.pan_drag.is_some() {
                        this.pan_drag = None;
                        cx.notify();
                    }
                }),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                if this.did_pan_drag {
                    this.did_pan_drag = false;
                    return;
                }
                if this.media_fullscreen {
                    this.exit_media_fullscreen(window, cx);
                } else {
                    this.close(cx);
                }
            }))
            .child(stage_inner);

        let mut stage_wrap = div()
            .relative()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .flex()
            .items_center()
            .justify_center()
            .child(stage);

        if multi && !media_fs {
            let stage_pal = dark_palette();
            let can_prev = index > 0;
            let can_next = index + 1 < total;
            let view_prev = cx.entity().clone();
            let view_next = cx.entity().clone();

            stage_wrap = stage_wrap
                .child(
                    div()
                        .id("lb-prev")
                        .absolute()
                        .left(px(16.0))
                        .size(px(42.0))
                        .rounded_full()
                        .bg(stage_pal.black_alpha(if can_prev { 0.56 } else { 0.22 }))
                        .border_1()
                        .border_color(stage_pal.white_alpha(if can_prev { 0.20 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_prev, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.bg(stage_pal.white_alpha(0.22)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    view_prev.update(cx, |this, cx| this.step(-1, cx));
                                })
                        })
                        .opacity(if can_prev { 1.0 } else { 0.35 })
                        .child(icon(IconKind::ChevronLeft, 22.0, stage_pal.white())),
                )
                .child(
                    div()
                        .id("lb-next")
                        .absolute()
                        .right(px(16.0))
                        .size(px(42.0))
                        .rounded_full()
                        .bg(stage_pal.black_alpha(if can_next { 0.56 } else { 0.22 }))
                        .border_1()
                        .border_color(stage_pal.white_alpha(if can_next { 0.20 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(can_next, |el| {
                            el.cursor_pointer()
                                .hover(move |s| s.bg(stage_pal.white_alpha(0.22)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    view_next.update(cx, |this, cx| this.step(1, cx));
                                })
                        })
                        .opacity(if can_next { 1.0 } else { 0.35 })
                        .child(icon(IconKind::ChevronRight, 22.0, stage_pal.white())),
                );
        }

        if !media_fs && let Some(dock) = self.render_reaction_dock(item, lang, cx) {
            stage_wrap = stage_wrap.child(
                div()
                    .absolute()
                    .right(px(20.0))
                    .bottom(px(14.0))
                    .child(dock),
            );
        }

        stage_wrap.into_any_element()
    }

    fn render_image_stage(&self, props: ImageStageProps<'_>, cx: &mut Context<Self>) -> AnyElement {
        let ImageStageProps {
            url,
            thumb,
            rot,
            stage_w,
            stage_h,
            lang,
        } = props;
        let zoom_val = self.zoom;
        let pan_x = self.pan_x;
        let pan_y = self.pan_y;

        let hd_url = if !url.trim().is_empty() { url } else { thumb };
        let loaded_orig = request_lb_image(hd_url, 0, rot, cx);
        let (display_img, loading_hd, preview_only, hd_fail) = if let Some(img) = loaded_orig {
            (Some(img), false, false, None)
        } else {
            let hd_fail = failure_kind_of(hd_url, 0, rot, cx);
            let mc = cx.global::<media_cache::MediaCache>();
            let has_thumb = !thumb.is_empty() && thumb != url;
            let mut preview = None;
            for w in [960u32, 512, 480, 240, 160, 128, 96] {
                preview = mc.get_cached(url, w, rot).or_else(|| {
                    if has_thumb {
                        mc.get_cached(thumb, w, rot)
                    } else {
                        None
                    }
                });
                if preview.is_some() {
                    break;
                }
            }
            let preview_only = preview.is_some() && hd_fail.is_some();
            let loading_hd = preview.is_some() && hd_fail.is_none();
            (preview, loading_hd, preview_only, hd_fail)
        };

        if let Some(arc_img) = display_img {
            let sz = arc_img.size(0);
            let nat_w = (sz.width.0 as f32).max(1.0);
            let nat_h = (sz.height.0 as f32).max(1.0);
            let fit_scale = (stage_w / nat_w).min(stage_h / nat_h);
            let fit_w = (nat_w * fit_scale * zoom_val as f32).max(1.0);
            let fit_h = (nat_h * fit_scale * zoom_val as f32).max(1.0);
            let img_radius = if zoom_val <= 1.01 {
                Radius::MD
            } else {
                Radius::NONE
            };
            let stage_pal = dark_palette();
            let retry_hd = hd_url.to_string();
            div()
                .relative()
                .w(px(stage_w))
                .h(px(stage_h))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id("lb-photo-frame")
                        .relative()
                        .left(px(pan_x as f32))
                        .top(px(pan_y as f32))
                        .w(px(fit_w))
                        .h(px(fit_h))
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.did_pan_drag = false;
                        }))
                        .child(
                            img(ImageSource::Render(arc_img))
                                .w(px(fit_w))
                                .h(px(fit_h))
                                .rounded(px(img_radius))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .when(loading_hd, |el| {
                    el.child(
                        div()
                            .id("lb-loading-hd-badge")
                            .absolute()
                            .bottom(px(12.0))
                            .right(px(14.0))
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(stage_pal.stage_bg_alpha(0.78))
                            .border_1()
                            .border_color(stage_pal.stage_border)
                            .text_size(stage_pal.fs(TypeScale::CALLOUT))
                            .text_color(stage_pal.stage_text)
                            .child(t(lang, "Đang tải bản gốc HD…", "Loading HD original…")),
                    )
                })
                .when(preview_only, |el| {
                    el.child(
                        div()
                            .id("lb-preview-only-badge")
                            .absolute()
                            .bottom(px(12.0))
                            .right(px(14.0))
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded_full()
                            .bg(stage_pal.stage_bg_alpha(0.86))
                            .border_1()
                            .border_color(stage_pal.amber_alpha(0.45))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .text_size(stage_pal.fs(TypeScale::CALLOUT))
                            .text_color(stage_pal.amber_fg)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(|_, _, cx| cx.stop_propagation())
                            .child(t(
                                lang,
                                "Chỉ xem trước (bản gốc lỗi/hết hạn)",
                                "Preview only (original unavailable)",
                            ))
                            .when(hd_fail == Some(MediaFailureKind::Transient), |pill| {
                                let u = retry_hd.clone();
                                pill.child(
                                    div()
                                        .id("lb-hd-preview-retry")
                                        .px(px(8.0))
                                        .py(px(2.0))
                                        .rounded_full()
                                        .bg(stage_pal.stage_surface)
                                        .border_1()
                                        .border_color(stage_pal.stage_border)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(stage_pal.fs(TypeScale::CAPTION))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(stage_pal.stage_text)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(stage_pal.stage_surface_hover))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            retry_failed_src(&u, cx);
                                            window.refresh();
                                        })
                                        .child(icon(IconKind::RotateCw, 11.0, stage_pal.stage_text))
                                        .child(t(lang, "Tải lại", "Retry")),
                                )
                            }),
                    )
                })
                .into_any_element()
        } else if hd_fail == Some(MediaFailureKind::Expired) {
            let stage_pal = dark_palette();
            div()
                .id("lb-photo-expired")
                .w(px(300.0))
                .h(px(200.0))
                .rounded(px(Radius::PANEL))
                .bg(stage_pal.white_alpha(0.06))
                .border_1()
                .border_color(stage_pal.amber_alpha(0.35))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(icon(IconKind::Image, 32.0, stage_pal.stage_muted))
                .child(
                    div()
                        .text_size(stage_pal.fs(TypeScale::CALLOUT))
                        .text_color(stage_pal.stage_text)
                        .child(t(
                            lang,
                            "Ảnh đã hết hạn trên máy chủ",
                            "Photo has expired on server",
                        )),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(3.0))
                        .rounded(px(Radius::SM))
                        .bg(stage_pal.amber_alpha(0.18))
                        .border_1()
                        .border_color(stage_pal.amber_alpha(0.36))
                        .text_size(stage_pal.fs(TypeScale::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(stage_pal.amber_fg)
                        .child(t(lang, "Đã hết hạn", "Expired")),
                )
                .into_any_element()
        } else if hd_fail == Some(MediaFailureKind::Transient) {
            let stage_pal = dark_palette();
            let retry_u = hd_url.to_string();
            div()
                .id("lb-photo-transient")
                .w(px(300.0))
                .h(px(200.0))
                .rounded(px(Radius::PANEL))
                .bg(stage_pal.white_alpha(0.06))
                .border_1()
                .border_color(stage_pal.white_alpha(0.12))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(icon(IconKind::Image, 30.0, stage_pal.stage_muted))
                .child(
                    div()
                        .text_size(stage_pal.fs(TypeScale::CALLOUT))
                        .text_color(stage_pal.stage_text)
                        .child(t(
                            lang,
                            "Không thể tải ảnh (lỗi tạm thời)",
                            "Failed to load photo (temporary error)",
                        )),
                )
                .child(
                    div()
                        .id("lb-img-retry")
                        .px(px(14.0))
                        .py(px(6.0))
                        .rounded_full()
                        .bg(stage_pal.stage_surface)
                        .border_1()
                        .border_color(stage_pal.stage_border)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(stage_pal.fs(TypeScale::CALLOUT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(stage_pal.stage_text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(stage_pal.stage_surface_hover))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            retry_failed_src(&retry_u, cx);
                            window.refresh();
                        })
                        .child(icon(IconKind::RotateCw, 13.0, stage_pal.stage_text))
                        .child(t(lang, "Tải lại", "Retry")),
                )
                .into_any_element()
        } else {
            let stage_pal = dark_palette();
            div()
                .w(px(280.0))
                .h(px(190.0))
                .rounded(px(Radius::PANEL))
                .bg(stage_pal.white_alpha(0.06))
                .border_1()
                .border_color(stage_pal.white_alpha(0.12))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(icon(IconKind::Image, 30.0, stage_pal.stage_muted))
                .child(
                    div()
                        .text_size(stage_pal.fs(TypeScale::CALLOUT))
                        .text_color(stage_pal.stage_muted)
                        .child(t(lang, "Đang tải ảnh…", "Loading photo…")),
                )
                .into_any_element()
        }
    }

    fn render_reaction_dock(
        &self,
        item: &LightboxItem,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let matched_msg: Option<(usize, domain::Message)> = {
            let chat = AppRegistry::get(cx).chat.read(cx);
            let mut found = None;
            if !item.msg_id.is_empty() || !item.cli_id.is_empty() {
                found = chat
                    .messages
                    .iter()
                    .enumerate()
                    .find(|(_, msg)| {
                        (!item.msg_id.is_empty() && msg.id == item.msg_id)
                            || (!item.cli_id.is_empty() && msg.cli_id == item.cli_id)
                    })
                    .map(|(i, msg)| (i, msg.clone()));
            }
            if found.is_none() {
                found = chat
                    .messages
                    .iter()
                    .enumerate()
                    .rev()
                    .find(|(_, msg)| {
                        msg.attachment.as_ref().is_some_and(|a| {
                            (!item.url.is_empty()
                                && (a.url == item.url || a.href == item.url || a.thumb == item.url))
                                || (!item.thumb.is_empty()
                                    && (a.thumb == item.thumb || a.url == item.thumb))
                        })
                    })
                    .map(|(i, msg)| (i, msg.clone()));
            }
            found
        };

        let (msg_idx, msg) = matched_msg?;
        let lb_pal = dark_palette();
        let can_react = can_send_reaction(&msg);
        let pills_opt = render_reaction_pills(msg_idx, &msg, true, lb_pal, cx);
        let bursts_opt = render_heart_bursts(&msg, lb_pal, cx);

        if pills_opt.is_none() && !can_react {
            return None;
        }

        let mut rx_dock = div()
            .id("lb-react-dock")
            .relative()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded_full()
            .bg(lb_pal.stage_bg_alpha(0.78))
            .border_1()
            .border_color(lb_pal.white_alpha(0.16))
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation());

        if let Some((pills_el, _)) = pills_opt {
            rx_dock = rx_dock.child(pills_el);
        }
        if can_react {
            rx_dock = rx_dock.child(
                div()
                    .id(SharedString::from(format!("lb-react-more-{msg_idx}")))
                    .size(px(26.0))
                    .rounded_full()
                    .bg(lb_pal.stage_surface)
                    .border_1()
                    .border_color(lb_pal.white_alpha(0.16))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(lb_pal.white_alpha(0.22)))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Chọn cảm xúc", "Choose Reaction")).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                        cx.stop_propagation();
                        let x = f32::from(ev.position.x) as f64;
                        let y = f32::from(ev.position.y) as f64;
                        let same =
                            crate::features::overlays::menus::is_quick_react_open_for(msg_idx, cx);
                        if same {
                            crate::features::overlays::menus::close_active_popovers(cx);
                        } else {
                            crate::features::overlays::menus::open_quick_react_menu(
                                msg_idx,
                                (x, y),
                                cx,
                            );
                        }
                    })
                    .child(icon(IconKind::Smile, 14.5, lb_pal.stage_text)),
            );
        }
        if let Some(bursts) = bursts_opt {
            rx_dock = rx_dock.child(bursts);
        }

        Some(rx_dock.into_any_element())
    }
}
