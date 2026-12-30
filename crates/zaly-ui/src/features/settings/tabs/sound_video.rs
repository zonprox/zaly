//! Webcam live preview (`FrameHub` `"settings-cam-preview"`), mirror toggle,
//! 6 color filters, and local AI virtual background selector for Settings -> Audio & Calls.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, FontWeight, ImageSource, MouseButton, ObjectFit, SharedString,
    div, img, px,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::call::{VideoEffectsConfig, VideoFilter, VirtualBgMode, VirtualBgPreset};
use zalo_domain::model::settings::ShellSettings;
use zaly_state::{AppRegistry, actions, live_frame, media_cache::MediaCache, media_decode};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::switch::studio_switch;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::super::modal::SettingsModalView;

const SETTINGS_CAM_PREVIEW_SLOT: &str = "settings-cam-preview";

fn filter_label(filter: VideoFilter, lang: Lang) -> &'static str {
    match filter {
        VideoFilter::Natural => t(lang, "Tự nhiên", "Natural"),
        VideoFilter::SoftBright => t(lang, "Sáng mịn", "Soft Bright"),
        VideoFilter::Warm => t(lang, "Ấm áp", "Warm"),
        VideoFilter::Crisp => t(lang, "Sắc nét", "Crisp"),
        VideoFilter::LightSmooth => t(lang, "Mịn nhẹ", "Light Smooth"),
        VideoFilter::Bw => t(lang, "Đen trắng", "Black & White"),
    }
}

fn preset_label(preset: VirtualBgPreset, lang: Lang) -> &'static str {
    match preset {
        VirtualBgPreset::Office => t(lang, "Văn phòng", "Office"),
        VirtualBgPreset::Studio => t(lang, "Studio", "Studio"),
        VirtualBgPreset::Cafe => t(lang, "Quán cà phê", "Cafe"),
        VirtualBgPreset::Abstract => t(lang, "Trừu tượng", "Abstract"),
    }
}

impl SettingsModalView {
    fn ensure_vbg_preset_thumbs(&mut self) {
        if !self.vbg_preset_thumbs.is_empty() {
            return;
        }
        for &preset in VirtualBgPreset::ALL {
            if let Some(bytes) = zaly_assets::backgrounds::preset_bytes(preset.id())
                && let Some(img) = media_decode::decode_bytes_to_render_image_sized(bytes, 160, 0)
            {
                self.vbg_preset_thumbs.push((preset, img));
            }
        }
    }

    pub(super) fn render_sound_video_section(
        &mut self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_vbg_preset_thumbs();

        let (preview_active, downloading, dl_progress, dl_error) = {
            let s = AppRegistry::get(cx).settings.read(cx);
            (
                s.cam_preview_active,
                s.vbg_model_downloading,
                s.vbg_model_progress,
                s.vbg_model_error.clone(),
            )
        };

        if preview_active && !downloading {
            if let Some(frame) = live_frame(cx, SETTINGS_CAM_PREVIEW_SLOT) {
                let need_decode = self
                    .cam_preview_frame
                    .as_ref()
                    .is_none_or(|(seq, _)| *seq != frame.seq);
                if need_decode {
                    let next_img = frame
                        .rgb
                        .as_ref()
                        .and_then(|rgb| {
                            media_decode::render_image_from_rgb24(frame.width, frame.height, rgb)
                        })
                        .or_else(|| {
                            (!frame.jpeg.is_empty())
                                .then(|| media_decode::decode_bytes_to_render_image(&frame.jpeg, 0))
                                .flatten()
                        });
                    if let Some(img) = next_img
                        && let Some((_, old)) = self.cam_preview_frame.replace((frame.seq, img))
                    {
                        MediaCache::enqueue_external_drops_on_app(cx, vec![old]);
                    }
                }
            }
        } else if let Some((_, old)) = self.cam_preview_frame.take() {
            MediaCache::enqueue_external_drops_on_app(cx, vec![old]);
        }

        let preview_img = self
            .cam_preview_frame
            .as_ref()
            .map(|(_, im)| Arc::clone(im));
        let vfx = cfg.video_effects_config();

        let preview_box = if downloading {
            div()
                .w_full()
                .h(px(160.0))
                .rounded(px(Radius::MD))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.accent_border())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .px(px(12.0))
                .child(icon(IconKind::CameraOff, 24.0, pal.accent_fg))
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .text_center()
                        .child(t(
                            lang,
                            "Đang tải mô hình nền ảo — camera tạm tắt…",
                            "Loading virtual background model — camera paused…",
                        )),
                )
        } else if preview_active {
            if let Some(arc_img) = preview_img {
                div()
                    .w_full()
                    .h(px(210.0))
                    .rounded(px(Radius::MD))
                    .bg(pal.black_alpha(0.88))
                    .border_1()
                    .border_color(pal.border_strong)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(ImageSource::Render(arc_img))
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
            } else {
                div()
                    .w_full()
                    .h(px(210.0))
                    .rounded(px(Radius::MD))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(icon(IconKind::Camera, 24.0, pal.accent_fg))
                    .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Đang khởi động camera…",
                        "Starting camera preview…",
                    )))
            }
        } else {
            div()
                .w_full()
                .h(px(160.0))
                .rounded(px(Radius::MD))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .child(icon(IconKind::Camera, 24.0, pal.muted))
                .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                    lang,
                    "Bấm \"Bật xem trước\" để kiểm tra camera và hiệu ứng",
                    "Click \"Start Preview\" to check your camera and effects",
                )))
        };

        let mut filters_row = div().w_full().flex().flex_wrap().gap(px(6.0));
        for &flt in VideoFilter::ALL {
            let selected = vfx.filter == flt;
            let mut next_cfg = vfx.clone();
            next_cfg.filter = flt;
            filters_row = filters_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "set-vflt-{}",
                        flt.id()
                    ))))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded_full()
                    .bg(if selected {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if selected { pal.accent } else { pal.border })
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if selected { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::call_devices::set_video_effects(next_cfg.clone(), cx);
                    })
                    .child(filter_label(flt, lang)),
            );
        }

        let mut vbg_modes_row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0));
        for (id, mode, lbl) in [
            ("none", VirtualBgMode::None, t(lang, "Không", "None")),
            (
                "blur_light",
                VirtualBgMode::BlurLight,
                t(lang, "Mờ nhẹ", "Light Blur"),
            ),
            (
                "blur_strong",
                VirtualBgMode::BlurStrong,
                t(lang, "Mờ mạnh", "Strong Blur"),
            ),
        ] {
            let selected = vfx.virtual_bg == mode;
            let mut next_cfg = vfx.clone();
            next_cfg.virtual_bg = mode;
            vbg_modes_row = vbg_modes_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("set-vbg-{id}"))))
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(Radius::SM))
                    .bg(if selected {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if selected { pal.accent } else { pal.border })
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if selected { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::call_devices::set_video_effects(next_cfg.clone(), cx);
                    })
                    .child(lbl),
            );
        }

        let custom_selected = vfx.virtual_bg == VirtualBgMode::Custom;
        vbg_modes_row = vbg_modes_row.child(
            div()
                .id("set-vbg-custom-pick")
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(Radius::SM))
                .bg(if custom_selected {
                    pal.accent_soft
                } else {
                    pal.surface2
                })
                .border_1()
                .border_color(if custom_selected {
                    pal.accent
                } else {
                    pal.border
                })
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_size(pal.fs(TypeScale::CALLOUT))
                .font_weight(if custom_selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if custom_selected {
                    pal.accent_fg
                } else {
                    pal.text2
                })
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                    actions::call_devices::pick_and_import_vbg_image(cx);
                })
                .child(icon(
                    IconKind::Image,
                    12.0,
                    if custom_selected {
                        pal.accent_fg
                    } else {
                        pal.muted
                    },
                ))
                .child(t(lang, "Chọn ảnh…", "Choose Image…")),
        );

        let mut preset_thumbs_row = div().w_full().flex().flex_wrap().gap(px(8.0));
        for &(preset, ref thumb_img) in &self.vbg_preset_thumbs {
            let selected = vfx.virtual_bg == VirtualBgMode::Preset(preset);
            let mut next_cfg = vfx.clone();
            next_cfg.virtual_bg = VirtualBgMode::Preset(preset);
            let thumb = Arc::clone(thumb_img);
            preset_thumbs_row = preset_thumbs_row.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "set-vbg-preset-{}",
                        preset.id()
                    ))))
                    .w(px(96.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::call_devices::set_video_effects(next_cfg.clone(), cx);
                    })
                    .child(
                        div()
                            .w(px(96.0))
                            .h(px(56.0))
                            .rounded(px(Radius::SM))
                            .overflow_hidden()
                            .border_2()
                            .border_color(if selected { pal.accent } else { pal.border })
                            .child(
                                img(ImageSource::Render(thumb))
                                    .size_full()
                                    .object_fit(ObjectFit::Cover),
                            ),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .font_weight(if selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if selected { pal.accent_fg } else { pal.muted })
                            .text_center()
                            .truncate()
                            .child(preset_label(preset, lang)),
                    ),
            );
        }

        let mirror_cfg = VideoEffectsConfig {
            mirror: !vfx.mirror,
            ..vfx
        };

        div()
            .w_full()
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(IconKind::Video, 14.0, pal.accent_fg))
                            .child(
                                div()
                                    .text_size(pal.fs(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Xem trước camera & Nền ảo",
                                        "Camera Preview & Virtual Background",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .id("set-cam-preview-toggle")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(Radius::SM))
                            .bg(if downloading {
                                pal.surface2
                            } else if preview_active {
                                pal.danger_alpha(0.16)
                            } else {
                                pal.accent_soft
                            })
                            .border_1()
                            .border_color(if downloading {
                                pal.border
                            } else if preview_active {
                                pal.danger_alpha(0.45)
                            } else {
                                pal.accent_border()
                            })
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if downloading {
                                pal.muted
                            } else if preview_active {
                                pal.danger_fg
                            } else {
                                pal.accent_fg
                            })
                            .when(downloading, |d| d.opacity(0.6).cursor_default())
                            .when(!downloading, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if preview_active {
                                            actions::call_devices::stop_camera_preview(cx);
                                        } else {
                                            actions::call_devices::start_camera_preview(cx);
                                        }
                                    })
                            })
                            .child(icon(
                                if downloading || preview_active {
                                    IconKind::CameraOff
                                } else {
                                    IconKind::Camera
                                },
                                12.5,
                                if downloading {
                                    pal.muted
                                } else if preview_active {
                                    pal.danger_fg
                                } else {
                                    pal.accent_fg
                                },
                            ))
                            .child(if downloading {
                                t(lang, "Đang tải mô hình…", "Loading model…")
                            } else if preview_active {
                                t(lang, "Tắt xem trước", "Stop Preview")
                            } else {
                                t(lang, "Bật xem trước", "Start Preview")
                            }),
                    ),
            )
            .child(preview_box)
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::BODY))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .child(t(lang, "Lật gương hình ảnh camera", "Mirror Camera Preview")),
                    )
                    .child(studio_switch(
                        ElementId::Name(SharedString::from("set-cam-mirror-sw")),
                        cfg.video_mirror,
                        false,
                        pal,
                        move |_, _, cx| {
                            actions::call_devices::set_video_effects(mirror_cfg.clone(), cx);
                        },
                    )),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.muted)
                            .child(t(lang, "Bộ lọc màu", "Color Filter")),
                    )
                    .child(filters_row),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(8.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.muted)
                            .child(t(lang, "Nền ảo (AI cục bộ)", "Virtual Background (Local AI)")),
                    )
                    .when(downloading, |d| {
                        d.child(
                            div()
                                .w_full()
                                .p(px(8.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent_border())
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .text_size(pal.fs(TypeScale::CALLOUT))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent_fg)
                                        .child(if lang.is_en() {
                                            format!(
                                                "Downloading background segmentation model… {dl_progress}%"
                                            )
                                        } else {
                                            format!(
                                                "Đang tải mô hình tách nền (~451 KB)… {dl_progress}%"
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(5.0))
                                        .rounded_full()
                                        .bg(pal.surface2)
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(
                                                    (dl_progress as f32 / 100.0).clamp(0.0, 1.0),
                                                ))
                                                .rounded_full()
                                                .bg(pal.accent),
                                        ),
                                ),
                        )
                    })
                    .when(!downloading && !dl_error.is_empty(), |d| {
                        d.child(
                            div()
                                .w_full()
                                .p(px(8.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.danger_alpha(0.12))
                                .border_1()
                                .border_color(pal.danger_alpha(0.35))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(pal.fs(TypeScale::CALLOUT))
                                        .text_color(pal.danger_fg)
                                        .child(dl_error),
                                )
                                .child(
                                    div()
                                        .id("set-vbg-retry-dl")
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(Radius::MENU_ITEM))
                                        .bg(pal.surface2)
                                        .border_1()
                                        .border_color(pal.border)
                                        .text_size(pal.fs(TypeScale::CALLOUT))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text)
                                        .cursor_pointer()
                                        .on_click(|_, _, cx| {
                                            cx.stop_propagation();
                                            actions::call_devices::ensure_selfie_seg_model(cx);
                                        })
                                        .child(t(lang, "Thử lại", "Retry")),
                                ),
                        )
                    })
                    .child(vbg_modes_row)
                    .child(preset_thumbs_row),
            )
            .into_any_element()
    }
}
