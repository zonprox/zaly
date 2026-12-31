//! Video playback canvas and seek/volume/fullscreen control bar for [`LightboxView`].

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, ImageSource, MouseButton, ObjectFit, SharedString, div, img,
    px, relative,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::preview::file_name_hint;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::media::MediaFailureKind;
use zaly_state::actions;
use zaly_state::video_player::{
    VIDEO_CORRUPT_OR_EMPTY_ERR, VIDEO_UNSUPPORTED_CODEC_ERR, fmt_video_time,
};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::failure_kind_of;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::lightbox::LightboxView;
use super::lightbox_bars::{
    open_trusted_external_media, request_lb_image, trusted_external_media_host,
};

pub(super) struct VideoStageProps<'a> {
    pub url: &'a str,
    pub thumb: &'a str,
    pub vw: f32,
    pub vh: f32,
    pub top_bar_h: f32,
    pub strip_h: f32,
    pub media_fs: bool,
    pub lang: Lang,
    pub pal: Palette,
}

impl LightboxView {
    pub(super) fn render_video_stage(
        &self,
        props: VideoStageProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let VideoStageProps {
            url,
            thumb,
            vw,
            vh,
            top_bar_h,
            strip_h,
            media_fs,
            lang,
            pal,
        } = props;
        let snap = self.video_player.snapshot();
        let poster_img = if snap.frame.is_none() && !thumb.is_empty() {
            request_lb_image(thumb, 960, 0, cx)
        } else {
            None
        };
        let avail_w = if media_fs {
            (vw - 16.0).max(360.0)
        } else {
            (vw - 88.0).max(360.0)
        };
        let avail_h = if media_fs {
            (vh - 68.0).max(240.0)
        } else {
            (vh - top_bar_h - strip_h - 76.0).max(260.0)
        };
        let (vid_w, vid_h) = if snap.width > 0 && snap.height > 0 {
            let fw = snap.width as f32;
            let fh = snap.height as f32;
            let scale = (avail_w / fw).min(avail_h / fh);
            (
                (fw * scale).round().clamp(220.0, avail_w),
                (fh * scale).round().clamp(220.0, avail_h),
            )
        } else {
            (avail_w, avail_h)
        };
        let progress = if snap.duration > 0.0 {
            (snap.position / snap.duration).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let view_toggle = cx.entity().clone();
        let view_btn_play = cx.entity().clone();
        let view_mute = cx.entity().clone();
        let view_fs = cx.entity().clone();
        let view_seek_back = cx.entity().clone();
        let view_seek_fwd = cx.entity().clone();
        let url_browser = url.to_string();
        let url_sys = url.to_string();
        let cur_pos = snap.position;
        let total_dur = snap.duration;

        let display_frame = snap.frame.or(poster_img);
        let is_expired_video = snap
            .error
            .as_deref()
            .is_some_and(|e| MediaFailureKind::from_error_str(e) == MediaFailureKind::Expired)
            || (snap.error.is_none()
                && display_frame.is_none()
                && !snap.loading
                && failure_kind_of(url, 0, 0, cx) == Some(MediaFailureKind::Expired));
        let zoom_val = self.zoom;
        let pan_x = self.pan_x;
        let pan_y = self.pan_y;
        let vid_radius = if media_fs || zoom_val > 1.01 {
            Radius::NONE
        } else {
            Radius::LG
        };
        let frame_w = (vid_w * zoom_val as f32).max(1.0);
        let frame_h = (vid_h * zoom_val as f32).max(1.0);
        let mut canvas = div()
            .id("lb-video-canvas")
            .relative()
            .w(px(vid_w))
            .h(px(vid_h))
            .rounded(px(vid_radius))
            .overflow_hidden()
            .bg(pal.stage_bg)
            .border_1()
            .border_color(pal.white_alpha(if media_fs { 0.0 } else { 0.14 }))
            .flex()
            .items_center()
            .justify_center()
            .when(!is_expired_video, |d| {
                d.cursor_pointer().on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    view_toggle.update(cx, |this, cx| {
                        if this.zoom <= 1.01 {
                            this.video_player.toggle_play();
                            cx.notify();
                        }
                    });
                })
            });

        let err_open_url = url.to_string();
        if let Some(arc_img) = display_frame {
            canvas = canvas.child(
                div()
                    .relative()
                    .left(px(pan_x as f32))
                    .top(px(pan_y as f32))
                    .w(px(frame_w))
                    .h(px(frame_h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(ImageSource::Render(arc_img))
                            .w(px(frame_w))
                            .h(px(frame_h))
                            .rounded(px(vid_radius))
                            .object_fit(ObjectFit::Contain),
                    ),
            );
        } else if snap.error.is_none() {
            canvas = canvas.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(IconKind::Video, 36.0, pal.accent_fg))
                    .child(
                        div()
                            .text_size(pal.fs(13.0))
                            .text_color(pal.stage_muted)
                            .child(if snap.loading {
                                t(lang, "Đang tải video…", "Loading video…")
                            } else {
                                t(lang, "Video đính kèm", "Video attachment")
                            }),
                    ),
            );
        }

        if let Some(err) = snap.error.as_ref() {
            if MediaFailureKind::from_error_str(err) == MediaFailureKind::Expired {
                canvas = canvas.child(
                    div()
                        .id("lb-video-expired")
                        .max_w(px(400.0))
                        .px(px(20.0))
                        .py(px(16.0))
                        .rounded(px(Radius::PANEL))
                        .bg(pal.stage_bg_alpha(0.92))
                        .border_1()
                        .border_color(pal.amber_alpha(0.42))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.0))
                        .child(icon(IconKind::Video, 30.0, pal.stage_muted))
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .text_color(pal.stage_text)
                                .text_center()
                                .child(t(
                                    lang,
                                    "Video đã hết hạn trên máy chủ",
                                    "Video has expired on server",
                                )),
                        )
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(3.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.amber_alpha(0.18))
                                .border_1()
                                .border_color(pal.amber_alpha(0.36))
                                .text_size(pal.fs(TypeScale::CAPTION))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.amber_fg)
                                .child(t(lang, "Đã hết hạn", "Expired")),
                        ),
                );
            } else {
                let err_text = format_lightbox_video_error(err, lang);
                let open_u = err_open_url.clone();
                let reload_u = err_open_url;
                let view_reload = cx.entity().clone();
                canvas = canvas.child(
                    div()
                        .max_w(px(420.0))
                        .px(px(20.0))
                        .py(px(16.0))
                        .rounded(px(Radius::PANEL))
                        .bg(pal.stage_bg_alpha(0.92))
                        .border_1()
                        .border_color(pal.danger_alpha(0.42))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(12.0))
                        .child(icon(IconKind::Video, 30.0, pal.stage_danger_fg()))
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .text_color(pal.stage_text)
                                .text_center()
                                .child(err_text),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("lb-video-err-reload")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded_full()
                                        .bg(pal.stage_surface)
                                        .border_1()
                                        .border_color(pal.stage_border)
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.stage_text)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.stage_surface_hover))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            let u = reload_u.clone();
                                            view_reload.update(cx, |this, cx| {
                                                this.reload_current_video(u, cx);
                                            });
                                        })
                                        .child(icon(IconKind::RotateCw, 13.0, pal.stage_text))
                                        .child(t(lang, "Tải lại", "Reload")),
                                )
                                .child(
                                    div()
                                        .id("lb-video-err-open-sys")
                                        .px(px(14.0))
                                        .py(px(7.0))
                                        .rounded_full()
                                        .bg(pal.accent)
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent_ink)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.accent2))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            let fname = file_name_hint("video", "", &open_u);
                                            actions::media::view_outside(
                                                open_u.clone(),
                                                true,
                                                fname,
                                                cx,
                                            );
                                        })
                                        .child(t(
                                            lang,
                                            "Mở bằng trình phát hệ thống",
                                            "Open in system player",
                                        )),
                                ),
                        ),
                );
            }
        } else if snap.loading {
            canvas = canvas.child(
                div()
                    .absolute()
                    .px(px(14.0))
                    .py(px(7.0))
                    .rounded_full()
                    .bg(pal.stage_bg_alpha(0.78))
                    .border_1()
                    .border_color(pal.white_alpha(0.16))
                    .text_size(pal.fs(12.0))
                    .text_color(pal.stage_text)
                    .child(t(lang, "Đang tải & giải mã video…", "Buffering video…")),
            );
        } else if !snap.playing && !is_expired_video {
            canvas = canvas.child(
                div()
                    .absolute()
                    .size(px(64.0))
                    .rounded_full()
                    .bg(pal.black_alpha(0.62))
                    .border_2()
                    .border_color(pal.white_alpha(0.82))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if snap.ended {
                            IconKind::Refresh
                        } else {
                            IconKind::Play
                        },
                        28.0,
                        pal.white(),
                    )),
            );
        }

        let bar_w = if media_fs {
            (avail_w * 0.92).clamp(420.0, 980.0)
        } else {
            avail_w.clamp(420.0, 860.0).min(avail_w)
        };
        let mut hit_row = div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .flex()
            .items_center();
        for step_i in 0..24usize {
            let view_sk = cx.entity().clone();
            let frac = (step_i as f64 + 0.5) / 24.0;
            hit_row = hit_row.child(
                div()
                    .id(SharedString::from(format!("lb-vseek-{step_i}")))
                    .flex_1()
                    .h_full()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if total_dur > 0.0 {
                            view_sk.update(cx, |this, cx| {
                                this.video_player.seek(total_dur * frac);
                                cx.notify();
                            });
                        }
                    }),
            );
        }
        let seek_segments = div()
            .flex_1()
            .h(px(22.0))
            .flex()
            .items_center()
            .relative()
            .child(
                div()
                    .w_full()
                    .h(px(5.0))
                    .rounded_full()
                    .bg(pal.white_alpha(0.22))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(progress))
                            .rounded_full()
                            .bg(pal.accent),
                    ),
            )
            .child(hit_row);

        let time_txt = if total_dur > 0.0 {
            format!(
                "{} / {}",
                fmt_video_time(cur_pos),
                fmt_video_time(total_dur)
            )
        } else {
            fmt_video_time(cur_pos)
        };

        let ctrl_bar = div()
            .id("lb-video-ctrl-bar")
            .w(px(bar_w))
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(Radius::LG))
            .bg(pal.stage_bg_alpha(0.88))
            .border_1()
            .border_color(pal.stage_border)
            .flex()
            .items_center()
            .gap(px(8.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("lb-vplay-btn")
                    .size(px(32.0))
                    .rounded_full()
                    .bg(if is_expired_video {
                        pal.stage_surface
                    } else {
                        pal.accent
                    })
                    .opacity(if is_expired_video { 0.42 } else { 1.0 })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(!is_expired_video, |d| {
                        d.cursor_pointer()
                            .hover(move |s| s.bg(pal.accent2))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                view_btn_play.update(cx, |this, cx| {
                                    this.video_player.toggle_play();
                                    cx.notify();
                                });
                            })
                    })
                    .child(icon(
                        if snap.playing {
                            IconKind::Pause
                        } else if snap.ended {
                            IconKind::Refresh
                        } else {
                            IconKind::Play
                        },
                        15.0,
                        if is_expired_video {
                            pal.stage_muted
                        } else {
                            pal.accent_ink
                        },
                    )),
            )
            .child(
                div()
                    .id("lb-vback-5s")
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.white_alpha(0.08))
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.stage_text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.white_alpha(0.16)))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_seek_back.update(cx, |this, cx| {
                            this.video_player.seek((cur_pos - 5.0).max(0.0));
                            cx.notify();
                        });
                    })
                    .child("-5s"),
            )
            .child(
                div()
                    .id("lb-vfwd-5s")
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.white_alpha(0.08))
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.stage_text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.white_alpha(0.16)))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_seek_fwd.update(cx, |this, cx| {
                            this.video_player.seek(cur_pos + 5.0);
                            cx.notify();
                        });
                    })
                    .child("+5s"),
            )
            .child(seek_segments)
            .child(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.stage_muted)
                    .whitespace_nowrap()
                    .child(time_txt),
            )
            .child(
                div()
                    .id("lb-vmute-btn")
                    .size(px(30.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.white_alpha(0.08))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_mute.update(cx, |this, cx| {
                            this.video_player.toggle_mute();
                            cx.notify();
                        });
                    })
                    .child(icon(
                        if snap.muted {
                            IconKind::VolumeOff
                        } else {
                            IconKind::Volume
                        },
                        15.0,
                        pal.stage_text,
                    )),
            )
            .child(
                div()
                    .id("lb-vfullscreen-btn")
                    .size(px(30.0))
                    .rounded(px(Radius::SM))
                    .bg(if media_fs {
                        pal.accent_soft
                    } else {
                        pal.white_alpha(0.08)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .tooltip(move |window, cx| {
                        Tooltip::new(if media_fs {
                            t(lang, "Thu nhỏ video (F / Esc)", "Exit Fullscreen (F / Esc)")
                        } else {
                            t(lang, "Phóng to toàn màn hình (F)", "Fullscreen (F)")
                        })
                        .build(window, cx)
                    })
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        view_fs.update(cx, |this, cx| {
                            this.toggle_media_fullscreen(window, cx);
                        });
                    })
                    .child(icon(
                        if media_fs {
                            IconKind::Minimize
                        } else {
                            IconKind::Maximize
                        },
                        15.0,
                        pal.stage_text,
                    )),
            )
            .child(
                div()
                    .id("lb-video-open-sys")
                    .size(px(30.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.white_alpha(0.08))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let name = file_name_hint("video", "", &url_sys);
                        actions::media::download_msg_media(url_sys.clone(), name, cx);
                    })
                    .child(icon(IconKind::Download, 14.0, pal.stage_text)),
            )
            .when_some(trusted_external_media_host(&url_browser), |el, ext_host| {
                let tip_ext = format!(
                    "{} ({ext_host})",
                    t(lang, "Mở bằng ứng dụng ngoài", "Open externally")
                );
                el.child(
                    div()
                        .id("lb-video-open-ext")
                        .size(px(30.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.white_alpha(0.08))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.stage_surface_hover))
                        .tooltip(move |window, cx| Tooltip::new(tip_ext.clone()).build(window, cx))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            open_trusted_external_media(&url_browser, lang, cx);
                        })
                        .child(icon(IconKind::ExternalLink, 14.0, pal.stage_text)),
                )
            });

        div()
            .id("lb-video-stage")
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_between()
            .pb(px(4.0))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(canvas),
            )
            .child(
                div()
                    .id("lb-video-ctrl-wrap")
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(ctrl_bar),
            )
            .into_any_element()
    }
}

/// Translate internal video player error sentinel codes into localized user-facing copy.
pub fn format_lightbox_video_error(err: &str, lang: Lang) -> String {
    if err == VIDEO_UNSUPPORTED_CODEC_ERR {
        t(
            lang,
            "Định dạng video này chưa hỗ trợ phát trực tiếp trong ứng dụng",
            "This video format cannot be played inline yet",
        )
        .to_string()
    } else if err == VIDEO_CORRUPT_OR_EMPTY_ERR {
        t(
            lang,
            "Tệp video bị hỏng hoặc trống. Nhấn Tải lại để thử lại.",
            "Video file is corrupted or empty. Click Reload to try again.",
        )
        .to_string()
    } else {
        err.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::format_lightbox_video_error;
    use zalo_domain::i18n::Lang;
    use zaly_state::video_player::{VIDEO_CORRUPT_OR_EMPTY_ERR, VIDEO_UNSUPPORTED_CODEC_ERR};

    #[test]
    fn video_error_sentinels_translate_to_bilingual_copy() {
        let vi_corrupt = format_lightbox_video_error(VIDEO_CORRUPT_OR_EMPTY_ERR, Lang::Vi);
        let en_corrupt = format_lightbox_video_error(VIDEO_CORRUPT_OR_EMPTY_ERR, Lang::En);
        assert!(!vi_corrupt.contains(VIDEO_CORRUPT_OR_EMPTY_ERR));
        assert!(!en_corrupt.contains(VIDEO_CORRUPT_OR_EMPTY_ERR));
        assert!(en_corrupt.contains("Reload"));

        let en_codec = format_lightbox_video_error(VIDEO_UNSUPPORTED_CODEC_ERR, Lang::En);
        assert!(!en_codec.contains(VIDEO_UNSUPPORTED_CODEC_ERR));
    }
}
