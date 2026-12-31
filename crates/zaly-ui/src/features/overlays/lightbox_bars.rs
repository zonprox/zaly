//! Top toolbar, bottom thumbnail filmstrip, and image/zoom helpers for [`LightboxView`].

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, FontWeight, ImageSource, MouseButton, ObjectFit, RenderImage,
    SharedString, Window, div, img, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::preview::file_name_hint;
use zalo_content::text::links::host_of;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::media::MediaFailureKind;
use zaly_state::{AppRegistry, LightboxState, MediaRotation, actions, media_cache, runtime};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::request_image;
use crate::design::theme::{Palette, dark_palette};
use crate::design::tokens::Radius;

use super::lightbox::LightboxView;

pub(super) const ZOOM_MIN: f64 = 0.5;
pub(super) const ZOOM_MAX: f64 = 3.0;
pub(super) const BUTTON_FACTOR: f64 = 1.25;
pub(super) const FILMSTRIP_WINDOW: usize = 15;

pub(super) fn trusted_external_media_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let after_scheme = trimmed.strip_prefix("https://")?;
    let authority = after_scheme
        .split(['/', '?', '#', '\\'])
        .next()
        .unwrap_or("");
    if authority.is_empty() || authority.contains('@') || after_scheme.starts_with('/') {
        return None;
    }
    let host = host_of(trimmed).trim_end_matches('.').to_ascii_lowercase();
    let allowed = matches!(
        host.as_str(),
        "zalo.me"
            | "zdn.vn"
            | "zadn.vn"
            | "zaloapp.com"
            | "zalo.ai"
            | "dlfl.vn"
            | "dlmd.me"
            | "zedcdn.me"
            | "bmcdn.me"
            | "giphy.com"
            | "tenor.com"
            | "tile.openstreetmap.org"
    ) || host.ends_with(".zalo.me")
        || host.ends_with(".zdn.vn")
        || host.ends_with(".zadn.vn")
        || host.ends_with(".zaloapp.com")
        || host.ends_with(".zalo.ai")
        || host.ends_with(".dlfl.vn")
        || host.ends_with(".dlmd.me")
        || host.ends_with(".zedcdn.me")
        || host.ends_with(".bmcdn.me")
        || host.ends_with(".giphy.com")
        || host.ends_with(".tenor.com");
    allowed.then_some(host)
}

pub(super) fn open_trusted_external_media(raw: &str, lang: Lang, cx: &mut App) {
    if trusted_external_media_host(raw).is_some() {
        runtime::open_external(raw.trim());
    } else {
        AppRegistry::cloned(cx).show_toast(
            t(
                lang,
                "Liên kết không thuộc máy chủ media đáng tin cậy",
                "URL is not on a trusted HTTPS media host",
            ),
            true,
            cx,
        );
    }
}

/// Compute sliding-window slice `[start..end)` of up to `window` items centered around `index`.
pub fn filmstrip_window(total: usize, index: usize, window: usize) -> (usize, usize) {
    if total == 0 || window == 0 {
        return (0, 0);
    }
    if total <= window {
        return (0, total);
    }
    let idx = index.min(total - 1);
    let half = window / 2;
    let mut start = idx.saturating_sub(half);
    let mut end = start + window;
    if end > total {
        end = total;
        start = total - window;
    }
    (start, end)
}

pub(super) fn clamp_lb_zoom(next: f64) -> f64 {
    let rounded = (next * 100.0).round() / 100.0;
    rounded.clamp(ZOOM_MIN, ZOOM_MAX)
}

pub(super) fn request_lb_image(
    src: &str,
    width_hint: u32,
    rot: u32,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    request_image(src, width_hint, rot, cx)
}

pub(super) fn lb_tool_btn(
    id: impl Into<gpui::ElementId>,
    tooltip: impl Into<SharedString>,
    kind: IconKind,
    label: Option<&str>,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let pal = dark_palette();
    let tip: SharedString = tooltip.into();
    let mut btn = div()
        .id(id)
        .h(px(34.0))
        .min_w(px(34.0))
        .px(px(if label.is_some() { 10.0 } else { 0.0 }))
        .rounded(px(Radius::SM))
        .bg(pal.stage_surface)
        .border_1()
        .border_color(pal.stage_border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .cursor_pointer()
        .hover(move |s| s.bg(pal.stage_surface_hover))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon(kind, 16.0, pal.white()));

    if let Some(lbl) = label {
        btn = btn.child(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.white())
                .child(lbl.to_string()),
        );
    }
    btn.into_any_element()
}

pub(super) struct TopBarProps<'a> {
    pub url: &'a str,
    pub is_video: bool,
    pub rot: u32,
    pub index: usize,
    pub total: usize,
    pub top_bar_h: f32,
    pub lang: Lang,
}

impl LightboxView {
    pub(super) fn render_top_bar(&self, props: TopBarProps<'_>, cx: &Context<Self>) -> AnyElement {
        let TopBarProps {
            url,
            is_video,
            rot,
            index,
            total,
            top_bar_h,
            lang,
        } = props;
        let pal = dark_palette();
        let multi = total > 1;
        let zoom_val = self.zoom;
        let zoom_pct = (zoom_val * 100.0).round() as i32;

        let mut tools = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        {
            let view_zo = cx.entity().clone();
            tools = tools.child(lb_tool_btn(
                "lb-zoom-out",
                t(lang, "Thu nhỏ (-)", "Zoom Out (-)"),
                IconKind::ZoomOut,
                None,
                move |_, cx| {
                    view_zo.update(cx, |this, cx| this.zoom_by(1.0 / BUTTON_FACTOR, cx));
                },
            ));

            let view_zr = cx.entity().clone();
            let pct_label = format!("{zoom_pct}%");
            tools = tools.child(
                div()
                    .id("lb-zoom-reset")
                    .h(px(34.0))
                    .px(px(10.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.white_alpha(if (zoom_val - 1.0).abs() > 0.01 {
                        0.16
                    } else {
                        0.09
                    }))
                    .border_1()
                    .border_color(pal.stage_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.white())
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.white_alpha(0.22)))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Đặt lại 100% (0)", "Reset 100% (0)"))
                            .build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_zr.update(cx, |this, cx| this.reset_zoom(cx));
                    })
                    .child(pct_label),
            );

            let view_zi = cx.entity().clone();
            tools = tools.child(lb_tool_btn(
                "lb-zoom-in",
                t(lang, "Phóng to (+)", "Zoom in (+)"),
                IconKind::ZoomIn,
                None,
                move |_, cx| {
                    view_zi.update(cx, |this, cx| this.zoom_by(BUTTON_FACTOR, cx));
                },
            ));
        }

        if !is_video {
            let (ocr_enabled, auto_detect, has_text_hint, ocr_open) = {
                let s = AppRegistry::get(cx).settings.read(cx);
                (
                    s.shell_settings.ocr_enabled,
                    s.shell_settings.ocr_auto_detect_lightbox,
                    s.lightbox_text_hints.get(url).copied().unwrap_or(false),
                    s.ocr_overlay_open,
                )
            };
            if ocr_enabled {
                let ocr_blocked = actions::ocr::is_hd_ocr_blocked(
                    cx.global::<media_cache::MediaCache>(),
                    url,
                    rot,
                );
                let highlighted =
                    ocr_blocked.is_none() && (ocr_open || (auto_detect && has_text_hint));
                let url_ocr = url.to_string();
                let lbl = t(lang, "Đọc chữ", "Read text");
                let tip = match ocr_blocked {
                    Some(MediaFailureKind::Expired) => t(
                        lang,
                        "OCR bị khóa — ảnh gốc đã hết hạn (chỉ xem trước)",
                        "OCR disabled — original expired (preview only)",
                    ),
                    Some(MediaFailureKind::Transient) => t(
                        lang,
                        "OCR bị khóa — chưa tải được bản gốc HD",
                        "OCR disabled — HD original unavailable",
                    ),
                    None if auto_detect && has_text_hint => t(
                        lang,
                        "Phát hiện chữ trong ảnh — nhấn để trích xuất (OCR)",
                        "Text detected in image — click to extract (OCR)",
                    ),
                    None => t(
                        lang,
                        "Nhận diện chữ từ ảnh cục bộ (OCR)",
                        "Extract text from image locally (OCR)",
                    ),
                };
                tools = tools.child(
                    div()
                        .id("lb-ocr-btn")
                        .h(px(34.0))
                        .px(px(10.0))
                        .rounded(px(Radius::SM))
                        .bg(if highlighted {
                            pal.accent
                        } else {
                            pal.stage_surface
                        })
                        .border_1()
                        .border_color(if highlighted {
                            pal.accent
                        } else {
                            pal.stage_border
                        })
                        .opacity(if ocr_blocked.is_some() { 0.48 } else { 1.0 })
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .when(ocr_blocked.is_none(), |d| {
                            d.cursor_pointer()
                                .hover(move |s| {
                                    s.bg(if highlighted {
                                        pal.accent2
                                    } else {
                                        pal.stage_surface_hover
                                    })
                                })
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    if ocr_open {
                                        actions::ocr::close_ocr_overlay(cx);
                                    } else {
                                        actions::ocr::run_ocr_for_url(url_ocr.clone(), cx);
                                    }
                                })
                        })
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .child(icon(
                            IconKind::Sparkles,
                            15.0,
                            if highlighted {
                                pal.accent_ink
                            } else if ocr_blocked.is_some() {
                                pal.stage_muted
                            } else {
                                pal.white()
                            },
                        ))
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if highlighted {
                                    pal.accent_ink
                                } else if ocr_blocked.is_some() {
                                    pal.stage_muted
                                } else {
                                    pal.white()
                                })
                                .child(lbl),
                        ),
                );
            }

            let view_rot = cx.entity().clone();
            tools = tools.child(lb_tool_btn(
                "lb-rotate",
                t(lang, "Xoay 90° (R)", "Rotate 90° (R)"),
                IconKind::RotateCw,
                None,
                move |_, cx| {
                    view_rot.update(cx, |this, cx| this.rotate_current(cx));
                },
            ));

            let url_copy = url.to_string();
            tools = tools.child(lb_tool_btn(
                "lb-copy-img",
                t(lang, "Sao chép hình ảnh (Ctrl+C)", "Copy image (Ctrl+C)"),
                IconKind::Copy,
                None,
                move |_, cx| {
                    actions::media::copy_image_url_now(url_copy.clone(), cx);
                },
            ));
        }

        let url_cloud = url.to_string();
        let kind_hint = if is_video { "video" } else { "image" };
        tools = tools.child(lb_tool_btn(
            "lb-save-cloud",
            t(lang, "Lưu vào My Documents", "Save to My Documents"),
            IconKind::Cloud,
            None,
            move |_, cx| {
                let name = file_name_hint(kind_hint, "", &url_cloud);
                actions::media::save_url_to_cloud_now(url_cloud.clone(), name, is_video, cx);
            },
        ));

        let url_dl = url.to_string();
        tools = tools.child(lb_tool_btn(
            "lb-download",
            t(lang, "Tải về máy", "Download"),
            IconKind::Download,
            None,
            move |_, cx| {
                let name = file_name_hint(kind_hint, "", &url_dl);
                actions::media::download_msg_media(url_dl.clone(), name, cx);
            },
        ));

        if let Some(ext_host) = trusted_external_media_host(url) {
            let url_ext = url.to_string();
            let tip_ext = format!(
                "{} ({ext_host})",
                t(lang, "Mở bằng ứng dụng ngoài", "Open externally")
            );
            tools = tools.child(lb_tool_btn(
                "lb-open-ext",
                tip_ext,
                IconKind::ExternalLink,
                None,
                move |_, cx| {
                    open_trusted_external_media(&url_ext, lang, cx);
                },
            ));
        }

        let view_fs = cx.entity().clone();
        tools = tools.child(lb_tool_btn(
            "lb-fullscreen-btn",
            if self.media_fullscreen {
                t(
                    lang,
                    "Thoát toàn màn hình (F / F11)",
                    "Exit fullscreen (F / F11)",
                )
            } else {
                t(lang, "Toàn màn hình (F / F11)", "Fullscreen (F / F11)")
            },
            if self.media_fullscreen {
                IconKind::Minimize
            } else {
                IconKind::Maximize
            },
            None,
            move |window, cx| {
                view_fs.update(cx, |this, cx| this.toggle_media_fullscreen(window, cx));
            },
        ));

        let view_close = cx.entity().clone();
        tools = tools.child(lb_tool_btn(
            "lb-close",
            t(lang, "Đóng (Esc)", "Close (Esc)"),
            IconKind::Close,
            None,
            move |_, cx| {
                view_close.update(cx, |this, cx| this.close(cx));
            },
        ));

        let counter_text = if multi {
            format!("{} / {}", index + 1, total)
        } else {
            String::new()
        };

        div()
            .id("lb-top-bar")
            .w_full()
            .h(px(top_bar_h))
            .px(px(18.0))
            .flex()
            .items_center()
            .justify_between()
            .bg(pal.black_alpha(0.36))
            .border_b_1()
            .border_color(pal.white_alpha(0.08))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(pal.fs(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.stage_text)
                            .child(counter_text),
                    )
                    .when(rot != 0, |el| {
                        el.child(
                            div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded_full()
                                .bg(pal.white_alpha(0.12))
                                .text_size(pal.fs(11.0))
                                .text_color(pal.stage_muted)
                                .child(format!("{rot}°")),
                        )
                    }),
            )
            .child(tools)
            .into_any_element()
    }

    pub(super) fn render_filmstrip(
        &self,
        state: &LightboxState,
        media_rot: &MediaRotation,
        index: usize,
        total: usize,
        strip_h: f32,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (win_start, win_end) = filmstrip_window(total, index, FILMSTRIP_WINDOW);
        let hidden_left = win_start;
        let hidden_right = total.saturating_sub(win_end);

        let mut strip_row = div()
            .id("lb-strip-row")
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .px(px(14.0))
            .py(px(10.0))
            .overflow_x_scroll();

        if hidden_left > 0 {
            let view_ml = cx.entity().clone();
            let jump = -((FILMSTRIP_WINDOW as i64 / 2).max(1));
            strip_row = strip_row.child(
                div()
                    .id("lb-strip-left")
                    .h(px(54.0))
                    .px(px(10.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.stage_surface)
                    .border_1()
                    .border_color(pal.stage_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.stage_text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_ml.update(cx, |this, cx| this.step(jump, cx));
                    })
                    .child(format!("‹ +{hidden_left}")),
            );
        }

        for (i, it) in state.items.iter().enumerate().take(win_end).skip(win_start) {
            let active = i == index;
            let thumb_rot = if it.video { 0 } else { media_rot.get(&it.url) };
            let thumb_src = if !it.thumb.is_empty() {
                it.thumb.as_str()
            } else if !it.video {
                it.url.as_str()
            } else {
                ""
            };
            let thumb_img = if !thumb_src.is_empty() {
                request_lb_image(thumb_src, 160, thumb_rot, cx)
            } else {
                None
            };
            let view_t = cx.entity().clone();
            let mut cell = div()
                .id(SharedString::from(format!("lb-thumb-{i}")))
                .relative()
                .size(px(56.0))
                .flex_shrink_0()
                .rounded(px(Radius::SM))
                .overflow_hidden()
                .bg(pal.white_alpha(0.08))
                .border_2()
                .border_color(if active { pal.accent } else { pal.stage_border })
                .opacity(if active { 1.0 } else { 0.68 })
                .cursor_pointer()
                .hover(|s| s.opacity(1.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view_t.update(cx, |this, cx| this.jump_to_index(i, cx));
                })
                .flex()
                .items_center()
                .justify_center();

            if let Some(arc_t) = thumb_img {
                cell = cell.child(
                    img(ImageSource::Render(arc_t))
                        .size(px(56.0))
                        .object_fit(ObjectFit::Cover),
                );
            } else {
                cell = cell.child(icon(
                    if it.video {
                        IconKind::Play
                    } else {
                        IconKind::Image
                    },
                    18.0,
                    pal.stage_muted,
                ));
            }

            if it.video {
                cell = cell.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(24.0))
                                .rounded_full()
                                .bg(pal.black_alpha(0.64))
                                .border_1()
                                .border_color(pal.white_alpha(0.82))
                                .flex()
                                .items_center()
                                .justify_center()
                                .pl(px(1.5))
                                .child(icon(IconKind::Play, 11.0, pal.white())),
                        ),
                );
            }

            strip_row = strip_row.child(cell);
        }

        if hidden_right > 0 {
            let view_mr = cx.entity().clone();
            let jump = (FILMSTRIP_WINDOW as i64 / 2).max(1);
            strip_row = strip_row.child(
                div()
                    .id("lb-strip-right")
                    .h(px(54.0))
                    .px(px(10.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.stage_surface)
                    .border_1()
                    .border_color(pal.stage_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.stage_text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_mr.update(cx, |this, cx| this.step(jump, cx));
                    })
                    .child(format!("+{hidden_right} ›")),
            );
        }

        div()
            .id("lb-strip-wrap")
            .w_full()
            .h(px(strip_h))
            .bg(pal.black_alpha(0.42))
            .border_t_1()
            .border_color(pal.white_alpha(0.08))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(strip_row)
            .into_any_element()
    }
}
