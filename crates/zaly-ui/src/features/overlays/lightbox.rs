//! Pure GPUI fullscreen lightbox for image viewing and inline video playback.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, Context, FocusHandle, Focusable, KeyDownEvent, MouseButton, MouseUpEvent, Subscription,
    Window, div, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::preview::{add_deg, file_name_hint, pan_reset_at_neutral};
use zalo_domain::i18n::t;
use zaly_state::video_player::{VIDEO_CORRUPT_OR_EMPTY_ERR, VideoPlayer};
use zaly_state::{AppRegistry, LightboxState, actions, media_cache};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::palette_of;

use super::lightbox_bars::{
    FILMSTRIP_WINDOW, TopBarProps, clamp_lb_zoom, filmstrip_window, request_lb_image,
};
use super::lightbox_stage::StageWrapProps;

const BUTTON_FACTOR: f64 = 1.25;

/// Standalone GPUI view rendering the window-wide Lightbox.
pub struct LightboxView {
    focus_handle: FocusHandle,
    pub(super) zoom: f64,
    pub(super) pan_x: f64,
    pub(super) pan_y: f64,
    pub(super) pan_drag: Option<(f64, f64, f64, f64)>,
    pub(super) did_pan_drag: bool,
    last_slide_key: String,
    was_open: bool,
    pub(super) video_player: VideoPlayer,
    video_url: String,
    video_tick_running: bool,
    pub(super) retried_corrupt_cache: bool,
    pub(super) media_fullscreen: bool,
    pub(super) embedded_window: bool,
    extra_right_w: f32,
    extra_bottom_h: f32,
    _subs: Vec<Subscription>,
}

impl Focusable for LightboxView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl LightboxView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self::new_inner(false, cx)
    }

    pub fn new_embedded(cx: &mut Context<Self>) -> Self {
        Self::new_inner(true, cx)
    }

    fn new_inner(embedded_window: bool, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let focus_handle = cx.focus_handle();
        let sub_ov = cx.observe(&reg.overlay, |this, overlay, cx| {
            let open = overlay.read(cx).lightbox.is_some();
            if !open {
                let was = this.was_open;
                this.was_open = false;
                this.zoom = 1.0;
                this.pan_x = 0.0;
                this.pan_y = 0.0;
                this.pan_drag = None;
                this.did_pan_drag = false;
                this.last_slide_key.clear();
                this.retried_corrupt_cache = false;
                this.media_fullscreen = false;
                this.stop_video(cx);
                if was {
                    AppRegistry::cloned(cx).trim_after_media_viewer_close(cx);
                }
            }
            cx.notify();
        });
        let sub_chat = cx.observe(&reg.chat, |_, _, cx| {
            if AppRegistry::get(cx).overlay.read(cx).lightbox.is_some() {
                cx.notify();
            }
        });
        let sub_settings = cx.observe(&reg.settings, |_, _, cx| {
            if AppRegistry::get(cx).overlay.read(cx).lightbox.is_some() {
                cx.notify();
            }
        });
        Self {
            focus_handle,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            pan_drag: None,
            did_pan_drag: false,
            last_slide_key: String::new(),
            was_open: false,
            video_player: reg.new_video_player(),
            video_url: String::new(),
            video_tick_running: false,
            retried_corrupt_cache: false,
            media_fullscreen: false,
            embedded_window,
            extra_right_w: 0.0,
            extra_bottom_h: 0.0,
            _subs: vec![sub_ov, sub_chat, sub_settings],
        }
    }

    /// Reserve viewport margins occupied by sibling panels inside the standalone Media Viewer window.
    pub fn set_extra_insets(&mut self, right_w: f32, bottom_h: f32) {
        self.extra_right_w = right_w.max(0.0);
        self.extra_bottom_h = bottom_h.max(0.0);
    }

    pub(super) fn toggle_media_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.media_fullscreen = !self.media_fullscreen;
        if self.media_fullscreen != window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    pub(super) fn exit_media_fullscreen(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.media_fullscreen = false;
        if window.is_fullscreen() {
            window.toggle_fullscreen();
        }
        cx.notify();
    }

    pub(super) fn should_auto_retry_corrupt_video(&self, err: Option<&str>) -> bool {
        should_auto_retry_corrupt_video_state(err, self.retried_corrupt_cache)
    }

    pub(super) fn maybe_self_heal_corrupt_video(
        &mut self,
        url: &str,
        err: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if !url.trim().is_empty()
            && self.video_url == url
            && self.should_auto_retry_corrupt_video(err)
        {
            self.retried_corrupt_cache = true;
            self.begin_video_download(url.to_string(), true, cx);
        }
    }

    fn stop_video(&mut self, cx: &mut Context<Self>) {
        self.video_player.stop();
        let stale = self.video_player.take_stale_frames();
        if !stale.is_empty() {
            media_cache::MediaCache::enqueue_external_drops_on_app(cx, stale);
        }
        self.video_url.clear();
    }

    fn start_video_for_url(&mut self, url: String, cx: &mut Context<Self>) {
        self.begin_video_download(url, false, cx);
    }

    pub(super) fn reload_current_video(&mut self, url: String, cx: &mut Context<Self>) {
        self.retried_corrupt_cache = true;
        self.begin_video_download(url, true, cx);
    }

    fn begin_video_download(&mut self, url: String, force_reload: bool, cx: &mut Context<Self>) {
        self.stop_video(cx);
        AppRegistry::get(cx).sync_video_player_cache_dirs(&mut self.video_player);
        self.video_url = url.clone();
        if url.trim().is_empty() {
            return;
        }
        self.video_player.set_loading(true);
        self.ensure_video_tick(cx);

        let hint = file_name_hint("video", "", &url);
        let url_check = url.clone();
        let this = cx.weak_entity();
        let on_done =
            move |local_res: Result<std::path::PathBuf, String>, cx: &mut App| match local_res {
                Ok(path) => {
                    let path_bg = path.clone();
                    let this_probe = this.clone();
                    let url_probe = url_check.clone();
                    cx.spawn(async move |cx: &mut gpui::AsyncApp| {
                        let probe = cx
                            .background_executor()
                            .spawn(async move { zaly_state::video_player::probe_video(&path_bg) })
                            .await;
                        let _ = this_probe.update(cx, |view, cx| {
                            if view.video_url != url_probe {
                                return;
                            }
                            view.video_player.open_file_with_probe(path, probe, 0.0);
                            let err_now = view.video_player.snapshot().error;
                            view.maybe_self_heal_corrupt_video(&url_probe, err_now.as_deref(), cx);
                            view.ensure_video_tick(cx);
                            cx.notify();
                        });
                    })
                    .detach();
                }
                Err(err) => {
                    let _ = this.update(cx, |view, cx| {
                        if view.video_url != url_check {
                            return;
                        }
                        view.video_player.set_error(err);
                        cx.notify();
                    });
                }
            };
        if force_reload {
            actions::media::reload_lightbox_video(url, hint, on_done, cx);
        } else {
            actions::media::download_lightbox_video(url, hint, on_done, cx);
        }
    }

    fn ensure_video_tick(&mut self, cx: &mut Context<Self>) {
        if self.video_tick_running {
            return;
        }
        self.video_tick_running = true;
        cx.spawn(async move |this, cx| {
            let mut last_seq = 0u64;
            let mut last_err: Option<String> = None;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        if view.video_url.is_empty() {
                            view.video_tick_running = false;
                            return false;
                        }
                        let snap = view.video_player.snapshot();
                        if snap.error != last_err {
                            last_err = snap.error.clone();
                            let active_u = view.video_url.clone();
                            view.maybe_self_heal_corrupt_video(
                                &active_u,
                                snap.error.as_deref(),
                                cx,
                            );
                            cx.notify();
                        } else if snap.frame_seq != last_seq || snap.playing || snap.loading {
                            last_seq = snap.frame_seq;
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn close(&mut self, cx: &mut Context<Self>) {
        self.stop_video(cx);
        self.media_fullscreen = false;
        self.zoom = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.pan_drag = None;
        self.did_pan_drag = false;
        self.retried_corrupt_cache = false;
        self.was_open = false;
        if AppRegistry::get(cx).settings.read(cx).ocr_overlay_open {
            actions::ocr::close_ocr_overlay(cx);
        }
        actions::media::close_media_lightbox(cx);
        AppRegistry::cloned(cx).trim_after_media_viewer_close(cx);
    }

    pub(super) fn step(&mut self, delta: i64, cx: &mut Context<Self>) {
        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
            let Some(lb) = o.lightbox.as_mut() else {
                return;
            };
            if lb.items.is_empty() {
                return;
            }
            let next = lb.clamp_index((lb.index as i64 + delta).max(0) as usize);
            if next != lb.index {
                lb.index = next;
                o.close_popovers();
                o.bump_lightbox_gen();
                cx.notify();
            }
        });
    }

    pub(super) fn jump_to_index(&mut self, target: usize, cx: &mut Context<Self>) {
        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
            let Some(lb) = o.lightbox.as_mut() else {
                return;
            };
            if target < lb.items.len() && target != lb.index {
                lb.index = target;
                o.close_popovers();
                o.bump_lightbox_gen();
                cx.notify();
            }
        });
    }

    pub(super) fn zoom_by(&mut self, factor: f64, cx: &mut Context<Self>) {
        let next = clamp_lb_zoom(self.zoom * factor);
        self.zoom = next;
        if pan_reset_at_neutral(next) {
            self.pan_x = 0.0;
            self.pan_y = 0.0;
        }
        cx.notify();
    }

    pub(super) fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.pan_drag = None;
        cx.notify();
    }

    pub(super) fn rotate_current(&mut self, cx: &mut Context<Self>) {
        let (url, cur_rot) = {
            let ov = AppRegistry::get(cx).overlay.read(cx);
            let Some(item) = ov.lightbox.as_ref().and_then(|lb| lb.current()) else {
                return;
            };
            if item.video || item.url.is_empty() {
                return;
            }
            let rot = ov.media_rot_of(&item.url);
            (item.url.clone(), rot)
        };
        let next_rot = add_deg(cur_rot, 1);
        actions::media::set_media_rot(url, next_rot, cx);
    }

    fn prefetch_neighbors(&self, state: &LightboxState, cx: &mut App) {
        let len = state.items.len();
        let cur_i = state.index;
        let media_rot = AppRegistry::get(cx).overlay.read(cx).media_rot.clone();

        if let Some(next_it) = state.items.get(cur_i.saturating_add(1)) {
            if !next_it.video && !next_it.url.is_empty() {
                let rot = media_rot.get(&next_it.url);
                let _ = request_lb_image(&next_it.url, 0, rot, cx);
            } else if next_it.video && !next_it.thumb.is_empty() {
                let _ = request_lb_image(&next_it.thumb, 640, 0, cx);
            }
        }
        let (ws, we) = filmstrip_window(len, cur_i, FILMSTRIP_WINDOW);
        for extra_i in [we, we.saturating_add(1), ws.saturating_sub(1)] {
            if extra_i < len && (extra_i < ws || extra_i >= we) {
                let it = &state.items[extra_i];
                let tsrc = if !it.thumb.is_empty() {
                    &it.thumb
                } else if !it.video {
                    &it.url
                } else {
                    ""
                };
                if !tsrc.is_empty() {
                    let rot = if it.video { 0 } else { media_rot.get(&it.url) };
                    let _ = request_lb_image(tsrc, 160, rot, cx);
                }
            }
        }
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let mods = &ev.keystroke.modifiers;
        let ch = ev.keystroke.key_char.as_deref().unwrap_or("");
        match key {
            "escape" => {
                cx.stop_propagation();
                if AppRegistry::get(cx).settings.read(cx).ocr_overlay_open {
                    actions::ocr::close_ocr_overlay(cx);
                    cx.notify();
                } else if self.media_fullscreen {
                    self.exit_media_fullscreen(window, cx);
                } else {
                    self.close(cx);
                }
            }
            "f11" if !mods.alt => {
                cx.stop_propagation();
                self.toggle_media_fullscreen(window, cx);
            }
            "f" | "F"
                if (mods.control && mods.platform)
                    || (!mods.control && !mods.platform && !mods.alt) =>
            {
                cx.stop_propagation();
                self.toggle_media_fullscreen(window, cx);
            }
            "space" => {
                if !self.video_url.is_empty() {
                    cx.stop_propagation();
                    self.video_player.toggle_play();
                    cx.notify();
                }
            }
            "left" => {
                cx.stop_propagation();
                self.step(-1, cx);
            }
            "right" => {
                cx.stop_propagation();
                self.step(1, cx);
            }
            "+" | "=" => {
                cx.stop_propagation();
                self.zoom_by(BUTTON_FACTOR, cx);
            }
            "-" | "_" => {
                cx.stop_propagation();
                self.zoom_by(1.0 / BUTTON_FACTOR, cx);
            }
            "0" => {
                cx.stop_propagation();
                self.reset_zoom(cx);
            }
            "r" | "R" => {
                cx.stop_propagation();
                self.rotate_current(cx);
            }
            "c" | "C" if ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform => {
                cx.stop_propagation();
                let copy_url = AppRegistry::get(cx)
                    .overlay
                    .read(cx)
                    .lightbox
                    .as_ref()
                    .and_then(|lb| lb.current())
                    .filter(|it| !it.video)
                    .map(|it| it.url.clone());
                if let Some(u) = copy_url {
                    actions::media::copy_image_url_now(u, cx);
                }
            }
            _ => match ch {
                "+" | "=" => {
                    cx.stop_propagation();
                    self.zoom_by(BUTTON_FACTOR, cx);
                }
                "-" | "_" => {
                    cx.stop_propagation();
                    self.zoom_by(1.0 / BUTTON_FACTOR, cx);
                }
                "0" => {
                    cx.stop_propagation();
                    self.reset_zoom(cx);
                }
                "r" | "R" => {
                    cx.stop_propagation();
                    self.rotate_current(cx);
                }
                _ => {}
            },
        }
    }
}

impl Render for LightboxView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.video_player.take_stale_frames() {
            let _ = window.drop_image(old);
        }
        let reg = AppRegistry::get(cx);
        let (lang, pal, state_opt, media_rot) = {
            let s = reg.settings.read(cx);
            let ov = reg.overlay.read(cx);
            (
                s.lang(),
                palette_of(s),
                ov.lightbox.clone(),
                ov.media_rot.clone(),
            )
        };

        let Some(state) = state_opt else {
            return div().into_any_element();
        };
        let total = state.items.len();
        let Some(item) = state.current().cloned() else {
            self.close(cx);
            return div().into_any_element();
        };

        if !self.was_open {
            self.was_open = true;
            reg.cancel_scheduled_ocr_unload();
            window.focus(&self.focus_handle, cx);
        }

        let slide_key = format!("{}:{}:{}", state.index, item.video, item.url);
        if self.last_slide_key != slide_key {
            self.last_slide_key = slide_key;
            self.zoom = 1.0;
            self.pan_x = 0.0;
            self.pan_y = 0.0;
            this_reset_pan_drag(&mut self.pan_drag);
            self.did_pan_drag = false;
            self.retried_corrupt_cache = false;
            if AppRegistry::get(cx).settings.read(cx).ocr_overlay_open {
                actions::ocr::close_ocr_overlay(cx);
            }
            if item.video {
                self.start_video_for_url(item.url.clone(), cx);
            } else {
                self.stop_video(cx);
                let hd_url = if !item.url.trim().is_empty() {
                    item.url.as_str()
                } else {
                    item.thumb.as_str()
                };
                if !hd_url.is_empty() {
                    let rot = media_rot.get(hd_url);
                    let _ = request_lb_image(hd_url, 0, rot, cx);
                    actions::ocr::probe_lightbox_text_hint(hd_url.to_string(), cx);
                }
            }
            self.prefetch_neighbors(&state, cx);
        }

        let index = state.index;
        let multi = total > 1;
        let url = item.url.clone();
        let is_video = item.video;
        let rot = if is_video { 0 } else { media_rot.get(&url) };
        if is_video {
            let err_now = self.video_player.snapshot().error;
            self.maybe_self_heal_corrupt_video(&url, err_now.as_deref(), cx);
        }

        let vp = window.viewport_size();
        let vw = (f32::from(vp.width) - self.extra_right_w).max(400.0);
        let vh = (f32::from(vp.height) - self.extra_bottom_h).max(320.0);
        let media_fs = self.media_fullscreen;
        let top_bar_h = if media_fs { 0.0_f32 } else { 56.0_f32 };
        let strip_h = if media_fs {
            0.0_f32
        } else if multi {
            84.0_f32
        } else {
            20.0_f32
        };

        let top_bar = self.render_top_bar(
            TopBarProps {
                url: &url,
                is_video,
                rot,
                index,
                total,
                top_bar_h,
                lang,
            },
            cx,
        );
        let stage_wrap = self.render_stage_wrap(
            StageWrapProps {
                item: &item,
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
            },
            cx,
        );

        let mut root = div()
            .id("lb-root")
            .occlude()
            .track_focus(&self.focus_handle)
            .when(self.embedded_window, |d| {
                d.flex_1().size_full().min_h_0().min_w_0()
            })
            .when(!self.embedded_window, |d| {
                d.absolute().top_0().left_0().right_0().bottom_0()
            })
            .bg(pal.stage_bg)
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
            .when(!media_fs, |el| el.child(top_bar))
            .child(stage_wrap);

        if multi && !media_fs {
            root = root
                .child(self.render_filmstrip(&state, &media_rot, index, total, strip_h, pal, cx));
        }
        if media_fs {
            let view_fs_exit = cx.entity().clone();
            root = root.child(
                div()
                    .id("lb-fs-exit")
                    .absolute()
                    .top(px(14.0))
                    .right(px(16.0))
                    .size(px(36.0))
                    .rounded_full()
                    .bg(pal.stage_bg_alpha(0.76))
                    .border_1()
                    .border_color(pal.stage_border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.stage_surface_hover))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(
                            lang,
                            "Thoát toàn màn hình (Esc)",
                            "Exit fullscreen (Esc)",
                        ))
                        .build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        view_fs_exit.update(cx, |this, cx| {
                            this.exit_media_fullscreen(window, cx);
                        });
                    })
                    .child(icon(IconKind::Close, 16.0, pal.white())),
            );
        }
        if !media_fs && let Some(ocr_el) = super::ocr_panel::render_ocr_result_overlay(false, cx) {
            root = root.child(gpui::deferred(ocr_el).with_priority(70));
        }

        root.into_any_element()
    }
}

pub(crate) fn should_auto_retry_corrupt_video_state(
    err: Option<&str>,
    retried_corrupt_cache: bool,
) -> bool {
    err == Some(VIDEO_CORRUPT_OR_EMPTY_ERR) && !retried_corrupt_cache
}

fn this_reset_pan_drag(pan_drag: &mut Option<(f64, f64, f64, f64)>) {
    *pan_drag = None;
}

#[cfg(test)]
mod tests {
    use super::{
        VIDEO_CORRUPT_OR_EMPTY_ERR, clamp_lb_zoom, filmstrip_window,
        should_auto_retry_corrupt_video_state,
    };

    #[test]
    fn filmstrip_window_centers_and_clamps_smoothly() {
        assert_eq!(filmstrip_window(0, 0, 15), (0, 0));
        assert_eq!(filmstrip_window(10, 4, 15), (0, 10));
        assert_eq!(filmstrip_window(129, 0, 15), (0, 15));
        assert_eq!(filmstrip_window(129, 8, 15), (1, 16));
        assert_eq!(filmstrip_window(129, 60, 15), (53, 68));
        assert_eq!(filmstrip_window(129, 128, 15), (114, 129));
    }

    #[test]
    fn clamp_lb_zoom_bounds_between_half_and_3x() {
        assert_eq!(clamp_lb_zoom(0.1), 0.5);
        assert_eq!(clamp_lb_zoom(1.25), 1.25);
        assert_eq!(clamp_lb_zoom(5.0), 3.0);
    }

    #[test]
    fn corrupt_video_auto_retry_triggers_at_most_once_per_cycle() {
        assert!(should_auto_retry_corrupt_video_state(
            Some(VIDEO_CORRUPT_OR_EMPTY_ERR),
            false
        ));
        assert!(!should_auto_retry_corrupt_video_state(
            Some(VIDEO_CORRUPT_OR_EMPTY_ERR),
            true
        ));
        assert!(!should_auto_retry_corrupt_video_state(
            Some("network timeout"),
            false
        ));
        assert!(!should_auto_retry_corrupt_video_state(None, false));
    }
}
