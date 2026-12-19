//! Top bar, 1-1 video/voice stage, and group video grid/speaker stage for [`ActiveCallWindowView`].

use gpui::prelude::*;
use gpui::{
    AnyElement, BoxShadow, Context, ElementId, FontWeight, ImageSource, MouseButton, ObjectFit,
    SharedString, Window, WindowControlArea, div, img, point, px,
};
use zalo_domain::i18n::{Lang, t};
use zaly_state::stores::CallUi;
use zaly_state::{ActiveCallSnapshot, AppRegistry, GroupMemberUi, GroupUi};

use crate::design::format::now_ms;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::primitives::title_bar::{ControlSide, render_window_controls_side};
use crate::design::theme::{Palette, palette_from_app};
use crate::design::tokens::{Layout, TypeScale};

use super::dock::status_chip;
use super::layout::{TileRect, fit_aspects_layout, fit_contain, gallery_layout, speaker_layout};
use super::view::ActiveCallWindowView;
use super::{CachedVideoFrame, fmt_elapsed};

impl ActiveCallWindowView {
    pub(super) fn render_top_bar(
        &self,
        lang: Lang,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let now = now_ms();
        let (title, pill_text, is_live, is_group, visible_cnt) = match &self.snap {
            ActiveCallSnapshot::OneToOne(c) => {
                let dur = fmt_elapsed(c.started_ms, now);
                let st = match c.state.as_str() {
                    "calling" => t(lang, "Đang gọi…", "Calling…").to_string(),
                    "connecting" => t(lang, "Đang kết nối…", "Connecting…").to_string(),
                    "connected" => {
                        if dur.is_empty() {
                            t(lang, "Đang gọi", "In call").to_string()
                        } else {
                            format!("{} · {dur}", t(lang, "Đang gọi", "In call"))
                        }
                    }
                    "ended" => t(lang, "Đã kết thúc", "Ended").to_string(),
                    other => other.to_string(),
                };
                (c.name.clone(), st, c.state == "connected", false, 1usize)
            }
            ActiveCallSnapshot::Group(g) => {
                let dur = fmt_elapsed(g.started_ms, now);
                let vis = g
                    .members
                    .iter()
                    .filter(|m| m.me || !matches!(m.call_state, 0 | 4))
                    .count();
                let pill = if !dur.is_empty() {
                    format!("{} · {dur}", t(lang, "Đang gọi", "In call"))
                } else if vis > 0 {
                    if lang.is_en() {
                        if vis == 1 {
                            "1 participant".to_string()
                        } else {
                            format!("{vis} participants")
                        }
                    } else {
                        format!("{vis} người")
                    }
                } else {
                    t(lang, "Đang kết nối…", "Connecting…").to_string()
                };
                (
                    g.name.clone(),
                    pill,
                    g.has_media || g.state == "connected",
                    true,
                    vis,
                )
            }
            ActiveCallSnapshot::None => (String::new(), String::new(), false, false, 0),
        };

        let pal = palette_from_app(cx);
        let is_fs = window.is_fullscreen();
        let left_controls = render_window_controls_side(pal, window, cx, ControlSide::Left, true);
        let right_controls = render_window_controls_side(pal, window, cx, ControlSide::Right, true);
        let left_inset = if cfg!(target_os = "macos") && !is_fs {
            Layout::MAC_TRAFFIC_LIGHT_SAFE_W
        } else if left_controls.is_some() {
            4.0
        } else {
            14.0
        };
        let mut right = div().flex().items_center().gap(px(6.0)).flex_shrink_0();

        if is_group && visible_cnt > 1 {
            let speaker_on = self.speaker_mode;
            right = right.child(
                div()
                    .id("ac-top-layout-toggle")
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded_full()
                    .bg(if speaker_on {
                        pal.accent_alpha(0.38)
                    } else {
                        pal.stage_surface
                    })
                    .border_1()
                    .border_color(if speaker_on {
                        pal.accent_alpha(0.65)
                    } else {
                        pal.stage_border
                    })
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.stage_text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.speaker_mode = !this.speaker_mode;
                        cx.notify();
                    }))
                    .child(if speaker_on {
                        t(lang, "Lưới", "Gallery")
                    } else {
                        t(lang, "Người nói", "Speaker")
                    }),
            );
        }

        if let Some(rc) = right_controls {
            right = right.child(rc);
        }

        div()
            .w_full()
            .h(px(Layout::HEADER_H))
            .pl(px(left_inset))
            .pr(px(if cfg!(target_os = "macos") { 14.0 } else { 4.0 }))
            .bg(pal.stage_glass)
            .border_b_1()
            .border_color(pal.stage_border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(MouseButton::Left, |ev, window, cx| {
                if ev.click_count == 2 {
                    cx.stop_propagation();
                    window.titlebar_double_click();
                } else if cfg!(target_os = "macos") {
                    window.start_window_move();
                }
            })
            .child(
                div()
                    .id("ac-top-title-group")
                    .group("ac-top-title")
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .min_w_0()
                    .when_some(left_controls, |d, lc| d.child(lc))
                    .child(mask_text_dots(
                        div()
                            .text_size(pal.fs(TypeScale::HEADLINE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.stage_text)
                            .truncate()
                            .child(title)
                            .into_any_element(),
                        "••••••",
                        hide_names,
                        "ac-top-title",
                        TypeScale::HEADLINE,
                        pal.stage_text,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(10.0))
                            .py(px(3.0))
                            .rounded_full()
                            .bg(if is_live {
                                pal.green_alpha(0.20)
                            } else {
                                pal.stage_surface
                            })
                            .border_1()
                            .border_color(if is_live {
                                pal.green_alpha(0.45)
                            } else {
                                pal.stage_border
                            })
                            .when(is_live, |el| {
                                el.child(div().size(px(6.0)).rounded_full().bg(pal.stage_success))
                            })
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_live {
                                        pal.stage_success
                                    } else {
                                        pal.stage_muted
                                    })
                                    .child(pill_text),
                            ),
                    ),
            )
            .child(right)
            .into_any_element()
    }

    pub(super) fn render_1v1_stage(
        &self,
        call: &CallUi,
        stage_w: f64,
        stage_h: f64,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let mut stage = div()
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .bg(pal.stage_bg)
            .flex()
            .items_center()
            .justify_center();

        let remote_frame = self.frames.get("1v1-peer");
        if let Some(rf) = remote_frame {
            let bg_img = rf.blur_image.as_ref().unwrap_or(&rf.image).clone();
            stage = stage
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .opacity(0.68)
                        .child(
                            img(ImageSource::Render(bg_img))
                                .size_full()
                                .object_fit(ObjectFit::Cover),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .bg(pal.stage_bg_alpha(0.44)),
                );
            let rect = fit_contain(rf.width as f64, rf.height as f64, stage_w, stage_h);
            stage = stage.child(
                div()
                    .absolute()
                    .left(px(rect.x as f32))
                    .top(px(rect.y as f32))
                    .w(px(rect.w as f32))
                    .h(px(rect.h as f32))
                    .child(
                        img(ImageSource::Render(rf.image.clone()))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        } else {
            let av = render_avatar(&call.avatar, &call.name, 96.0, false, pal, cx);
            let sub = match call.state.as_str() {
                "calling" => t(lang, "Đang đổ chuông…", "Ringing…").to_string(),
                "connecting" => t(lang, "Đang kết nối…", "Connecting…").to_string(),
                "connected" => {
                    let dur = fmt_elapsed(call.started_ms, now_ms());
                    if dur.is_empty() {
                        t(lang, "Đang kết nối âm thanh", "Connected").to_string()
                    } else {
                        dur
                    }
                }
                "ended" => t(lang, "Cuộc gọi đã kết thúc", "Call ended").to_string(),
                other => other.to_string(),
            };
            let halo_color = if call.state == "connected" {
                pal.stage_success_alpha(0.45)
            } else {
                pal.stage_info_alpha(0.45)
            };

            let mut center = div()
                .id("ac-1v1-center")
                .group("ac-1v1-peer")
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.0))
                .child(
                    div()
                        .p(px(6.0))
                        .rounded_full()
                        .border_2()
                        .border_color(halo_color)
                        .child(av),
                )
                .child(mask_text_dots(
                    div()
                        .text_size(pal.fs(20.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.white())
                        .child(call.name.clone())
                        .into_any_element(),
                    "••••••",
                    hide_names,
                    "ac-1v1-peer",
                    20.0,
                    pal.white(),
                ))
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .text_color(pal.stage_accent_fg())
                        .child(sub),
                );

            if call.peer_muted {
                center = center.child(status_chip(
                    t(lang, "Đối phương đang tắt micro", "Peer muted microphone"),
                    pal.stage_bg_alpha(0.85),
                    pal.stage_danger_fg(),
                ));
            }
            if call.video && !call.peer_cam_on && call.state == "connected" {
                center = center.child(status_chip(
                    t(lang, "Đối phương đang tắt camera", "Peer camera is off"),
                    pal.stage_bg_alpha(0.85),
                    pal.stage_muted,
                ));
            }

            stage = stage.child(center);
        }

        if remote_frame.is_some() && call.peer_muted {
            stage = stage.child(
                div()
                    .absolute()
                    .top(px(12.0))
                    .left(px(12.0))
                    .child(status_chip(
                        t(lang, "Đối phương tắt micro", "Peer muted"),
                        pal.stage_bg_alpha(0.80),
                        pal.stage_danger_fg(),
                    )),
            );
        }

        if call.cam_on
            && call.state != "ended"
            && let Some(lf) = self.frames.get("1v1-local")
        {
            let (pw, ph) = if call.is_portrait {
                (104.0_f32, 140.0_f32)
            } else {
                (156.0_f32, 104.0_f32)
            };
            stage = stage.child(
                div()
                    .absolute()
                    .right(px(14.0))
                    .bottom(px(14.0))
                    .w(px(pw))
                    .h(px(ph))
                    .rounded(px(12.0))
                    .overflow_hidden()
                    .bg(pal.stage_card())
                    .border_2()
                    .border_color(pal.white_alpha(0.28))
                    .shadow_lg()
                    .child(
                        img(ImageSource::Render(lf.image.clone()))
                            .size_full()
                            .object_fit(ObjectFit::Cover),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(6.0))
                            .bottom(px(6.0))
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(6.0))
                            .bg(pal.stage_bg_alpha(0.76))
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.stage_text)
                            .child(t(lang, "Bạn", "You")),
                    ),
            );
        }

        if !call.error.is_empty() {
            stage = stage.child(
                div()
                    .absolute()
                    .bottom(px(16.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(status_chip(
                        call.error.as_str(),
                        pal.stage_danger,
                        pal.white(),
                    )),
            );
        }

        stage.into_any_element()
    }

    pub(super) fn render_group_stage(
        &self,
        g: &GroupUi,
        stage_w: f64,
        stage_h: f64,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let visible: Vec<&GroupMemberUi> = g
            .members
            .iter()
            .filter(|m| m.me || !matches!(m.call_state, 0 | 4))
            .collect();

        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let mut stage = div()
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .bg(pal.stage_bg);

        if visible.is_empty() {
            return stage
                .id("ac-grp-empty")
                .group("ac-grp-empty")
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(mask_text_dots(
                    div()
                        .text_size(pal.fs(18.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.white())
                        .child(g.name.clone())
                        .into_any_element(),
                    "••••••",
                    hide_names,
                    "ac-grp-empty",
                    18.0,
                    pal.white(),
                ))
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .text_color(pal.stage_accent_fg())
                        .child(t(
                            lang,
                            "Đang kết nối cuộc gọi nhóm…",
                            "Connecting group call…",
                        )),
                )
                .into_any_element();
        }

        let pad = 10.0;
        let gap = 8.0;
        let gw = (stage_w - pad * 2.0).max(80.0);
        let gh = (stage_h - pad * 2.0).max(80.0);

        let mut member_frames: Vec<(Option<&CachedVideoFrame>, f64)> =
            Vec::with_capacity(visible.len());
        for m in &visible {
            let slot = if m.me {
                "grp-local".to_string()
            } else {
                format!("grp-{}", m.id.parse::<u32>().unwrap_or(0))
            };
            let cf = self.frames.get(&slot).filter(|f| {
                if m.me {
                    g.cam_on || g.sharing_screen
                } else {
                    m.video || f.last_seen.elapsed().as_millis() <= 4000
                }
            });
            let aspect = cf
                .map(|f| f.width as f64 / f.height.max(1) as f64)
                .unwrap_or(16.0 / 9.0);
            member_frames.push((cf, aspect));
        }

        let mut placed: Vec<(usize, TileRect)> = Vec::new();
        if self.speaker_mode && visible.len() > 1 {
            let main_idx = self
                .pinned_member_id
                .as_deref()
                .and_then(|pid| visible.iter().position(|m| m.id == pid))
                .or_else(|| {
                    visible.iter().position(|m| {
                        m.id.parse::<u32>()
                            .map(|s| g.speaking.contains(&s))
                            .unwrap_or(false)
                    })
                })
                .or_else(|| member_frames.iter().position(|(f, _)| f.is_some()))
                .unwrap_or(0);
            let others: Vec<usize> = (0..visible.len()).filter(|&i| i != main_idx).collect();
            let (main_r, strip_r) = speaker_layout(others.len(), gw, gh, gap, 16.0 / 10.0);
            placed.push((
                main_idx,
                TileRect {
                    x: main_r.x + pad,
                    y: main_r.y + pad,
                    w: main_r.w,
                    h: main_r.h,
                },
            ));
            for (k, &idx) in others.iter().enumerate() {
                if let Some(sr) = strip_r.get(k) {
                    placed.push((
                        idx,
                        TileRect {
                            x: sr.x + pad,
                            y: sr.y + pad,
                            w: sr.w,
                            h: sr.h,
                        },
                    ));
                }
            }
        } else if visible.len() <= 2 {
            let aspects: Vec<f64> = member_frames.iter().map(|(_, a)| *a).collect();
            for (i, r) in fit_aspects_layout(&aspects, gw, gh, gap)
                .into_iter()
                .enumerate()
            {
                placed.push((
                    i,
                    TileRect {
                        x: r.x + pad,
                        y: r.y + pad,
                        w: r.w,
                        h: r.h,
                    },
                ));
            }
        } else {
            for (i, r) in gallery_layout(visible.len(), gw, gh, gap, 16.0 / 9.0)
                .into_iter()
                .enumerate()
            {
                placed.push((
                    i,
                    TileRect {
                        x: r.x + pad,
                        y: r.y + pad,
                        w: r.w,
                        h: r.h,
                    },
                ));
            }
        }

        let local_talking = !g.muted
            && AppRegistry::get(cx)
                .call
                .read(cx)
                .is_local_speaking_now(now_ms());
        for (idx, rect) in placed {
            let m = visible[idx];
            let (cf, _) = member_frames[idx];
            let is_speaking = if m.me {
                local_talking
            } else {
                m.id.parse::<u32>()
                    .map(|s| g.speaking.contains(&s))
                    .unwrap_or(false)
            };
            let is_pinned = self.pinned_member_id.as_deref() == Some(m.id.as_str());
            let border_color = if is_speaking {
                pal.stage_success_hover()
            } else if is_pinned {
                pal.stage_info()
            } else {
                pal.stage_border
            };

            let mid_click = m.id.clone();
            let mid_key = m.id.clone();

            let mut tile = div()
                .id(ElementId::Name(SharedString::from(format!(
                    "grp-tile-{mid_key}"
                ))))
                .group(SharedString::from(format!("grp-tile-hover-{mid_key}")))
                .absolute()
                .left(px(rect.x as f32))
                .top(px(rect.y as f32))
                .w(px(rect.w as f32))
                .h(px(rect.h as f32))
                .rounded(px(12.0))
                .overflow_hidden()
                .bg(pal.stage_card())
                .border_2()
                .border_color(border_color)
                .when(is_speaking, |el| {
                    el.shadow(vec![BoxShadow {
                        color: pal.stage_success_alpha(0.62),
                        offset: point(px(0.0), px(0.0)),
                        blur_radius: px(18.0),
                        spread_radius: px(2.0),
                        inset: false,
                    }])
                })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.pinned_member_id.as_deref() == Some(mid_click.as_str()) {
                        this.pinned_member_id = None;
                    } else {
                        this.pinned_member_id = Some(mid_click.clone());
                        this.speaker_mode = true;
                    }
                    cx.notify();
                }));

            if let Some(frame) = cf {
                if let Some(bg_blur) = frame.blur_image.as_ref() {
                    tile = tile
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .opacity(0.62)
                                .child(
                                    img(ImageSource::Render(bg_blur.clone()))
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                ),
                        )
                        .child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .bottom_0()
                                .bg(pal.stage_bg_alpha(0.42)),
                        );
                }
                tile = tile.child(
                    img(ImageSource::Render(frame.image.clone()))
                        .size_full()
                        .object_fit(ObjectFit::Contain),
                );
            } else {
                let av_sz = (rect.w.min(rect.h) * 0.34).clamp(40.0, 84.0) as f32;
                let av = render_avatar(&m.avatar, &m.name, av_sz, false, pal, cx);
                let calling_sub = if m.call_state == 1 && !m.me {
                    Some(t(lang, "Đang gọi…", "Calling…"))
                } else {
                    None
                };
                tile = tile.child(
                    div()
                        .size_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(av)
                        .when_some(calling_sub, |el, txt| {
                            el.child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.stage_accent_fg())
                                    .child(txt),
                            )
                        }),
                );
            }

            let label = if m.me {
                format!("{} ({})", m.name, t(lang, "Bạn", "You"))
            } else {
                m.name.clone()
            };
            let tile_hover_grp = format!("grp-tile-hover-{mid_key}");
            tile = tile.child(
                div()
                    .absolute()
                    .left(px(8.0))
                    .bottom(px(8.0))
                    .max_w(px((rect.w - 16.0).max(40.0) as f32))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(8.0))
                    .bg(pal.stage_bg_alpha(0.78))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when(m.muted, |el| {
                        el.child(icon(IconKind::MicOff, 11.0, pal.stage_danger_fg()))
                    })
                    .when(is_speaking, |el| {
                        el.child(div().size(px(6.0)).rounded_full().bg(pal.stage_success))
                    })
                    .child(mask_text_dots(
                        div()
                            .truncate()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.stage_text)
                            .child(label)
                            .into_any_element(),
                        "••••••",
                        hide_names && !m.me,
                        &tile_hover_grp,
                        12.0,
                        pal.stage_text,
                    )),
            );

            stage = stage.child(tile);
        }

        if !g.error.is_empty() {
            stage = stage.child(
                div()
                    .absolute()
                    .bottom(px(16.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(status_chip(g.error.as_str(), pal.stage_danger, pal.white())),
            );
        }

        stage.into_any_element()
    }
}
