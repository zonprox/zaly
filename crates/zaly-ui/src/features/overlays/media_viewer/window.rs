//! Independent auxiliary OS window lifecycle and root view for Zaly's Media Viewer.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    App, AsyncApp, Bounds, Context, Entity, FocusHandle, Focusable, FontFallbacks, Global,
    KeyDownEvent, Render, SharedString, Subscription, Window, WindowBounds, WindowHandle,
    WindowKind, WindowOptions, WindowVisibility, div, point, px, size,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Root;
use gpui_component::input::{InputEvent, TextareaState};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zalo_domain::model::settings::{ShellSettingsPatch, WindowGeometry};
use zaly_state::{AppEvent, AppRegistry, LightboxItem, PickerTarget, actions};

use crate::design::primitives::title_bar::{
    WindowChromeBarProps, recommended_window_background, render_window_chrome_bar,
    unified_titlebar_options, unified_window_decorations,
};
use crate::design::theme::palette_from_app;
use crate::features::overlays::lightbox::LightboxView;
use crate::features::picker::PickerView;

use super::replies_panel::{
    REPLIES_PANEL_WIDTH_PX, RepliesPanelProps, collect_related_replies, find_media_message,
    render_replies_panel,
};

const DEFAULT_MV_W: f32 = 1040.0;
const DEFAULT_MV_H: f32 = 760.0;
const MIN_MV_W: f32 = 640.0;
const MIN_MV_H: f32 = 500.0;

pub(crate) fn normalize_plain_text_paste(raw: &str) -> String {
    raw.replace("\r\n", "\n").replace('\r', "\n")
}

#[derive(Default)]
struct MediaViewerWindowSlot {
    handle: Option<WindowHandle<Root>>,
    opening: bool,
    last_windowed_rect: Option<(i32, i32, u32, u32)>,
}

impl Global for MediaViewerWindowSlot {}

impl MediaViewerWindowSlot {
    fn ensure_mut(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }
}

fn is_window_maximized(window: &Window) -> bool {
    window.is_maximized() || matches!(window.window_bounds(), WindowBounds::Maximized(_))
}

fn extract_media_viewer_geometry(
    window: &Window,
    saved_windowed: Option<(i32, i32, u32, u32)>,
    monitors: &[(i32, i32, i32, i32)],
) -> (WindowGeometry, Option<(i32, i32, u32, u32)>) {
    let maximized = is_window_maximized(window);
    let wb = window.bounds();
    let vp = window.viewport_size();
    let cur_w = (f32::from(vp.width).round() as u32).max(MIN_MV_W as u32);
    let cur_h = (f32::from(vp.height).round() as u32).max(MIN_MV_H as u32);
    let cur_x = f32::from(wb.origin.x).round() as i32;
    let cur_y = f32::from(wb.origin.y).round() as i32;

    let (x, y, w, h, next_windowed) = if maximized {
        if let Some((wx, wy, ww, wh)) = saved_windowed {
            (wx, wy, ww, wh, Some((wx, wy, ww, wh)))
        } else if let WindowBounds::Windowed(b) = window.window_bounds() {
            let bw = (f32::from(b.size.width).round() as u32).max(MIN_MV_W as u32);
            let bh = (f32::from(b.size.height).round() as u32).max(MIN_MV_H as u32);
            let bx = f32::from(b.origin.x).round() as i32;
            let by = f32::from(b.origin.y).round() as i32;
            (bx, by, bw, bh, Some((bx, by, bw, bh)))
        } else {
            (cur_x, cur_y, cur_w, cur_h, None)
        }
    } else if let Some((cx, cy, cw, ch)) = crate::features::shell::clamp_window_rect_to_monitors(
        cur_x as f64,
        cur_y as f64,
        cur_w as f64,
        cur_h as f64,
        MIN_MV_W as f64,
        MIN_MV_H as f64,
        monitors,
    ) {
        let rect = (
            cx.round() as i32,
            cy.round() as i32,
            (cw.round() as u32).max(MIN_MV_W as u32),
            (ch.round() as u32).max(MIN_MV_H as u32),
        );
        (rect.0, rect.1, rect.2, rect.3, Some(rect))
    } else {
        let rect = (cur_x, cur_y, cur_w, cur_h);
        (rect.0, rect.1, rect.2, rect.3, Some(rect))
    };

    (
        WindowGeometry {
            width: w,
            height: h,
            x,
            y,
            maximized,
            scale: f64::from(window.scale_factor()),
        },
        next_windowed,
    )
}

fn persist_media_viewer_bounds(reg: &AppRegistry, window: &Window, cx: &mut App) {
    if window.visibility() == WindowVisibility::Hidden {
        return;
    }
    let monitors = crate::features::shell::displays_as_rects(cx);
    let saved_windowed = cx
        .try_global::<MediaViewerWindowSlot>()
        .and_then(|s| s.last_windowed_rect);
    let (geom, next_windowed) = extract_media_viewer_geometry(window, saved_windowed, &monitors);
    MediaViewerWindowSlot::ensure_mut(cx).last_windowed_rect = next_windowed;
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            media_viewer_bounds: Some(geom),
            ..Default::default()
        },
        cx,
    );
}

fn resolve_initial_bounds(saved: Option<&WindowGeometry>, cx: &App) -> WindowBounds {
    let monitors = crate::features::shell::displays_as_rects(cx);
    resolve_initial_bounds_for_monitors(saved, &monitors, || {
        WindowBounds::centered(None, size(px(DEFAULT_MV_W), px(DEFAULT_MV_H)), cx)
    })
}

fn resolve_initial_bounds_for_monitors(
    saved: Option<&WindowGeometry>,
    monitors: &[(i32, i32, i32, i32)],
    fallback_centered: impl FnOnce() -> WindowBounds,
) -> WindowBounds {
    if let Some(g) = saved.filter(|g| g.is_valid()) {
        let raw_w = (g.width as f64).clamp(MIN_MV_W as f64, 3840.0);
        let raw_h = (g.height as f64).clamp(MIN_MV_H as f64, 2160.0);
        let (x, y, w, h) = crate::features::shell::clamp_window_rect_to_monitors(
            g.x as f64,
            g.y as f64,
            raw_w,
            raw_h,
            MIN_MV_W as f64,
            MIN_MV_H as f64,
            monitors,
        )
        .unwrap_or((g.x as f64, g.y as f64, raw_w, raw_h));
        let rect = Bounds {
            origin: point(px(x as f32), px(y as f32)),
            size: size(px(w as f32), px(h as f32)),
        };
        if g.maximized {
            return WindowBounds::Maximized(rect);
        }
        return WindowBounds::Windowed(rect);
    }
    fallback_centered()
}

/// Reset and close the standalone Media Viewer window on logout or session teardown.
pub fn reset_media_viewer_window_global(cx: &mut App) {
    close_media_viewer_window(cx);
    if cx.try_global::<MediaViewerWindowSlot>().is_some() {
        *cx.global_mut::<MediaViewerWindowSlot>() = MediaViewerWindowSlot::default();
    }
}

/// Close the standalone Media Viewer window if open.
pub fn close_media_viewer_window(cx: &mut App) {
    let taken = if cx.try_global::<MediaViewerWindowSlot>().is_some() {
        let slot = cx.global_mut::<MediaViewerWindowSlot>();
        slot.opening = false;
        slot.handle.take()
    } else {
        None
    };
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.picker.update(cx, |p, cx| {
            if p.target == PickerTarget::MediaViewer && p.sticker_open {
                p.sticker_open = false;
                cx.notify();
            }
        });
        if taken.is_some() {
            reg.trim_after_media_viewer_close(cx);
        }
    }
    if let Some(wh) = taken {
        let _ = wh.update(cx, |_, window, _| window.remove_window());
    }
}

/// Synchronize the standalone Media Viewer auxiliary window with `OverlayStore.lightbox`.
pub fn sync_media_viewer_window(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    let should_show = {
        let s = reg.session.read(cx);
        let ov = reg.overlay.read(cx);
        s.logged_in && !s.app_locked && ov.lightbox.is_some()
    };
    if !should_show {
        close_media_viewer_window(cx);
        return;
    }

    let existing = cx
        .try_global::<MediaViewerWindowSlot>()
        .and_then(|s| s.handle);
    if let Some(wh) = existing {
        let ok = wh.update(cx, |_, window, _| {
            window.activate_window();
        });
        if ok.is_ok() {
            cx.activate(true);
            return;
        }
        MediaViewerWindowSlot::ensure_mut(cx).handle = None;
    }

    {
        let slot = MediaViewerWindowSlot::ensure_mut(cx);
        if slot.opening {
            return;
        }
        slot.opening = true;
    }

    let (lang, saved_bounds) = {
        let s = reg.settings.read(cx);
        (s.lang(), s.shell_settings.media_viewer_bounds.clone())
    };
    reg.cancel_scheduled_ocr_unload();
    let initial_windowed = saved_bounds.as_ref().filter(|g| g.is_valid()).map(|g| {
        let monitors = crate::features::shell::displays_as_rects(cx);
        let (x, y, w, h) = crate::features::shell::clamp_window_rect_to_monitors(
            g.x as f64,
            g.y as f64,
            (g.width as f64).clamp(MIN_MV_W as f64, 3840.0),
            (g.height as f64).clamp(MIN_MV_H as f64, 2160.0),
            MIN_MV_W as f64,
            MIN_MV_H as f64,
            &monitors,
        )
        .unwrap_or((g.x as f64, g.y as f64, g.width as f64, g.height as f64));
        (
            x.round() as i32,
            y.round() as i32,
            (w.round() as u32).max(MIN_MV_W as u32),
            (h.round() as u32).max(MIN_MV_H as u32),
        )
    });
    MediaViewerWindowSlot::ensure_mut(cx).last_windowed_rect = initial_windowed;
    let title = t(lang, "Trình xem Media", "Media Viewer");
    let bounds = resolve_initial_bounds(saved_bounds.as_ref(), cx);
    let options = WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(unified_titlebar_options(SharedString::from(title))),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(MIN_MV_W), px(MIN_MV_H))),
        window_background: recommended_window_background(false),
        window_decorations: Some(unified_window_decorations()),
        app_id: Some("zaly-media-viewer".to_string()),
        ..Default::default()
    };

    let reg_close = reg.clone();
    let open_task = cx.open_window(options, move |window, cx| {
        let reg_cb = reg_close.clone();
        window.on_window_should_close(cx, move |window, cx| {
            persist_media_viewer_bounds(&reg_cb, window, cx);
            if cx.try_global::<MediaViewerWindowSlot>().is_some() {
                let slot = cx.global_mut::<MediaViewerWindowSlot>();
                slot.handle = None;
                slot.opening = false;
            }
            reg_cb.picker.update(cx, |p, cx| {
                if p.target == PickerTarget::MediaViewer && p.sticker_open {
                    p.sticker_open = false;
                    cx.notify();
                }
            });
            reg_cb.overlay.update(cx, |o, cx| {
                if o.lightbox.is_some() {
                    o.lightbox = None;
                    o.bump_lightbox_gen();
                    cx.notify();
                }
            });
            reg_cb.trim_after_media_viewer_close(cx);
            true
        });

        let view = cx.new(|cx| MediaViewerWindowView::new(window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = open_task.await;
        cx.update(|cx| {
            MediaViewerWindowSlot::ensure_mut(cx).opening = false;
            let Ok(wh) = res else {
                return;
            };
            let still_open = AppRegistry::try_get(cx).is_some_and(|reg| {
                let s = reg.session.read(cx);
                s.logged_in && !s.app_locked && reg.overlay.read(cx).lightbox.is_some()
            });
            if !still_open {
                let _ = wh.update(cx, |_, window, _| window.remove_window());
                return;
            }
            let prev = MediaViewerWindowSlot::ensure_mut(cx).handle.replace(wh);
            if let Some(old_wh) = prev {
                let _ = old_wh.update(cx, |_, window, _| window.remove_window());
            }
        });
    })
    .detach();
}

/// Root view inside the standalone Media Viewer auxiliary window.
pub struct MediaViewerWindowView {
    focus_handle: FocusHandle,
    lightbox: Entity<LightboxView>,
    picker: Entity<PickerView>,
    pub(super) comment_input: Entity<TextareaState>,
    pub(super) comment_open: bool,
    pub(super) replies_open: bool,
    pub(super) reply_target_override: Option<domain::Message>,
    last_slide_id: String,
    last_title: String,
    last_lang: Lang,
    bounds_save_seq: u64,
    _subs: Vec<Subscription>,
}

impl MediaViewerWindowView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let focus_handle = cx.focus_handle();
        let lightbox = cx.new(LightboxView::new_embedded);
        let picker = cx.new(|cx| PickerView::new_for_target(PickerTarget::MediaViewer, window, cx));
        let comment_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 3)
                .soft_wrap(true)
                .submit_on_enter(true)
                .placeholder(t(
                    lang,
                    "Viết bình luận hoặc phản hồi…",
                    "Write a comment or reply…",
                ))
        });

        let mut subs = Vec::new();
        subs.push(cx.observe(&lightbox, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&picker, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.overlay, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.chat, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.social, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.picker, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.settings, |_, _, cx| cx.notify()));
        subs.push(cx.observe(&reg.session, |_, sess, cx| {
            let s = sess.read(cx);
            if !s.logged_in || s.app_locked {
                close_media_viewer_window(cx);
            }
        }));
        subs.push(cx.subscribe_in(
            &reg.overlay,
            window,
            |this, _, ev: &AppEvent, window, cx| {
                if let AppEvent::MediaViewerInsertText(txt) = ev {
                    this.comment_open = true;
                    let text = txt.clone();
                    this.comment_input.update(cx, |inp, cx| {
                        let cur = inp.value().to_string();
                        inp.set_value(format!("{cur}{text}"), window, cx);
                        inp.focus(window, cx);
                    });
                    cx.notify();
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &comment_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter {
                    secondary: false, ..
                } => {
                    this.submit_comment(window, cx);
                }
                _ => {}
            },
        ));
        subs.push(cx.observe_window_bounds(window, |this, window, cx| {
            if window.visibility() == WindowVisibility::Hidden {
                return;
            }
            this.bounds_save_seq = this.bounds_save_seq.wrapping_add(1);
            let seq = this.bounds_save_seq;
            let reg_save = AppRegistry::cloned(cx);
            let monitors = crate::features::shell::displays_as_rects(cx);
            let saved_windowed = cx
                .try_global::<MediaViewerWindowSlot>()
                .and_then(|s| s.last_windowed_rect);
            let (geom, next_windowed) =
                extract_media_viewer_geometry(window, saved_windowed, &monitors);
            MediaViewerWindowSlot::ensure_mut(cx).last_windowed_rect = next_windowed;
            if !geom.maximized
                && (geom.width as f32 - f32::from(window.viewport_size().width)).abs() > 1.0
                || (!geom.maximized
                    && (geom.height as f32 - f32::from(window.viewport_size().height)).abs() > 1.0)
            {
                window.resize(size(px(geom.width as f32), px(geom.height as f32)));
            }
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                let still_latest = this
                    .read_with(cx, |v, _| v.bounds_save_seq == seq)
                    .unwrap_or(false);
                if still_latest {
                    cx.update(|cx| {
                        let _ = reg_save.update_shell_settings(
                            &ShellSettingsPatch {
                                media_viewer_bounds: Some(geom),
                                ..Default::default()
                            },
                            cx,
                        );
                    });
                }
            })
            .detach();
        }));

        Self {
            focus_handle,
            lightbox,
            picker,
            comment_input,
            comment_open: false,
            replies_open: false,
            reply_target_override: None,
            last_slide_id: String::new(),
            last_title: t(lang, "Trình xem Media", "Media Viewer").to_string(),
            last_lang: lang,
            bounds_save_seq: 0,
            _subs: subs,
        }
    }

    pub(super) fn toggle_comment_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.comment_open = !self.comment_open;
        if self.comment_open {
            self.comment_input
                .update(cx, |inp, cx| inp.focus(window, cx));
        } else {
            AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                if p.target == PickerTarget::MediaViewer && p.sticker_open {
                    p.sticker_open = false;
                    cx.notify();
                }
            });
        }
        cx.notify();
    }

    pub(super) fn submit_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.comment_input.read(cx).value().to_string();
        if text.trim().is_empty() {
            return;
        }
        let reg = AppRegistry::cloned(cx);
        let Some(item) = reg
            .overlay
            .read(cx)
            .lightbox
            .as_ref()
            .and_then(|lb| lb.current().cloned())
        else {
            return;
        };
        let tid = item.thread_id.clone();
        if tid.trim().is_empty() {
            return;
        }
        let reply_msg = self.reply_target_override.clone().or_else(|| {
            let msgs = &reg.chat.read(cx).messages;
            find_media_message(&item, msgs)
        });
        actions::chat_send::send_quoted_reply_to_thread(tid, text, reply_msg, cx);
        self.comment_input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn handle_comment_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.comment_open || !self.comment_input.focus_handle(cx).is_focused(window) {
            return false;
        }
        let ks = &ev.keystroke;
        let ctrl_or_cmd = ks.modifiers.control || ks.modifiers.platform;
        if ctrl_or_cmd
            && ks.modifiers.shift
            && !ks.modifiers.alt
            && ks.key.eq_ignore_ascii_case("v")
        {
            cx.stop_propagation();
            if let Some(raw) = cx.read_from_clipboard().and_then(|item| item.text()) {
                let normalized = normalize_plain_text_paste(&raw);
                if !normalized.is_empty() {
                    self.comment_input.update(cx, |inp, cx| {
                        inp.replace(normalized, window, cx);
                    });
                    cx.notify();
                }
            }
            return true;
        }
        false
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.handle_comment_capture_key_down(ev, window, cx) {
            return;
        }
        let ks = &ev.keystroke;
        let ctrl_or_cmd = if cfg!(target_os = "macos") {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };
        if ctrl_or_cmd && ks.key.eq_ignore_ascii_case("w") {
            cx.stop_propagation();
            actions::media::close_media_lightbox(cx);
            window.remove_window();
            return;
        }
        if ks.key == "escape" {
            let mv_picker_open = {
                let p = AppRegistry::get(cx).picker.read(cx);
                p.sticker_open && p.target == PickerTarget::MediaViewer
            };
            if mv_picker_open {
                AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                    p.sticker_open = false;
                    cx.notify();
                });
                cx.stop_propagation();
                return;
            }
            if self.comment_open && self.comment_input.focus_handle(cx).is_focused(window) {
                self.comment_open = false;
                window.focus(&self.focus_handle, cx);
                cx.stop_propagation();
                cx.notify();
            }
        }
    }
}

impl Focusable for MediaViewerWindowView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MediaViewerWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::cloned(cx);
        let pal = palette_from_app(cx);
        let lang = reg.lang(cx);

        if self.last_lang != lang {
            self.last_lang = lang;
            let ph = t(
                lang,
                "Viết bình luận hoặc phản hồi…",
                "Write a comment or reply…",
            );
            self.comment_input
                .update(cx, |inp, cx| inp.set_placeholder(ph, window, cx));
        }

        let item_opt: Option<(LightboxItem, usize, usize)> =
            reg.overlay.read(cx).lightbox.as_ref().and_then(|lb| {
                lb.current()
                    .cloned()
                    .map(|it| (it, lb.index, lb.items.len()))
            });

        let Some((item, index, total)) = item_opt else {
            return div().size_full().bg(pal.stage_bg).into_any_element();
        };

        let slide_id = format!("{}:{}:{}", item.thread_id, item.msg_id, item.url);
        if self.last_slide_id != slide_id {
            self.last_slide_id = slide_id;
            self.reply_target_override = None;
        }

        let title = if total > 1 {
            format!(
                "{} ({}/{})",
                t(lang, "Trình xem Media", "Media Viewer"),
                index + 1,
                total
            )
        } else {
            t(lang, "Trình xem Media", "Media Viewer").to_string()
        };
        if self.last_title != title {
            self.last_title = title.clone();
            window.set_window_title(&title);
        }

        let related_replies = {
            let conv_active =
                reg.conversation.read(cx).active.as_deref() == Some(item.thread_id.as_str());
            if conv_active {
                let msgs = &reg.chat.read(cx).messages;
                collect_related_replies(&item, msgs, lang)
            } else {
                Vec::new()
            }
        };

        let extra_right = if self.replies_open {
            REPLIES_PANEL_WIDTH_PX
        } else {
            0.0
        };
        let extra_bottom = if self.comment_open { 150.0 } else { 88.0 };
        self.lightbox
            .update(cx, |lb, _| lb.set_extra_insets(extra_right, extra_bottom));

        let footer = self.render_footer_and_composer(&item, related_replies.len(), lang, pal, cx);
        let picker_visible = {
            let p = reg.picker.read(cx);
            p.sticker_open && p.target == PickerTarget::MediaViewer
        };

        let selected_reply_id = self.reply_target_override.as_ref().map(|m| {
            if !m.id.is_empty() {
                m.id.as_str()
            } else {
                m.cli_id.as_str()
            }
        });
        let view_close_replies = cx.entity().clone();
        let view_select_reply = cx.entity().clone();
        let replies_el = if self.replies_open {
            Some(render_replies_panel(
                RepliesPanelProps {
                    replies: &related_replies,
                    selected_reply_id,
                    lang,
                    pal,
                },
                move |_, cx| {
                    view_close_replies.update(cx, |this, cx| {
                        this.replies_open = false;
                        cx.notify();
                    });
                },
                move |msg, window, cx| {
                    view_select_reply.update(cx, |this, cx| {
                        this.reply_target_override = Some(msg);
                        this.comment_open = true;
                        this.comment_input
                            .update(cx, |inp, cx| inp.focus(window, cx));
                        cx.notify();
                    });
                },
                cx,
            ))
        } else {
            None
        };

        let ui_font = cx.theme().font_family.clone();
        let font_fallbacks = FontFallbacks::from_fonts(vec![
            "Zalo Emoji".to_string(),
            "Segoe UI Emoji".to_string(),
            "Apple Color Emoji".to_string(),
            "Noto Emoji".to_string(),
        ]);

        let chrome = render_window_chrome_bar(
            WindowChromeBarProps {
                id: "zaly-media-viewer-chrome".into(),
                title: SharedString::from(title),
                show_sidebar_toggle: false,
                sidebar_collapsed: false,
                window_active: window.is_window_active(),
                allow_maximize: true,
                pal,
                lang,
                on_toggle_sidebar: None,
            },
            window,
            cx,
        );

        let main_col = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.lightbox.clone())
            .child(footer)
            .when(picker_visible, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(16.0))
                        .bottom(px(96.0))
                        .child(gpui::deferred(self.picker.clone()).with_priority(60)),
                )
            });

        let mut root = div()
            .id("media-viewer-window-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .font_family(ui_font)
            .bg(pal.stage_bg)
            .text_color(pal.stage_text)
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(chrome)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .child(main_col)
                    .when_some(replies_el, |d, panel| d.child(panel)),
            );
        root.text_style().font_fallbacks = Some(font_fallbacks);
        root.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_initial_bounds_preserves_maximized_and_reanchors_unplugged_monitor() {
        let primary = [(0, 0, 1920, 1080)];
        let fallback = || {
            WindowBounds::Windowed(Bounds::new(
                point(px(0.0), px(0.0)),
                size(px(DEFAULT_MV_W), px(DEFAULT_MV_H)),
            ))
        };

        // Maximized state restores WindowBounds::Maximized with clamped rect.
        let saved_max = WindowGeometry {
            width: 1120,
            height: 780,
            x: 160,
            y: 90,
            maximized: true,
            scale: 1.0,
        };
        let max_bounds = resolve_initial_bounds_for_monitors(Some(&saved_max), &primary, fallback);
        match max_bounds {
            WindowBounds::Maximized(b) => {
                assert_eq!(f32::from(b.origin.x), 160.0);
                assert_eq!(f32::from(b.origin.y), 90.0);
                assert_eq!(f32::from(b.size.width), 1120.0);
                assert_eq!(f32::from(b.size.height), 780.0);
            }
            other => panic!("expected WindowBounds::Maximized, got {other:?}"),
        }

        // Unplugged secondary monitor (x=2500) re-anchors onto primary monitor.
        let offscreen = WindowGeometry {
            width: 1040,
            height: 760,
            x: 2500,
            y: 120,
            maximized: false,
            scale: 1.0,
        };
        let reanchored = resolve_initial_bounds_for_monitors(Some(&offscreen), &primary, fallback);
        match reanchored {
            WindowBounds::Windowed(b) => {
                let x = f32::from(b.origin.x);
                let y = f32::from(b.origin.y);
                let w = f32::from(b.size.width);
                let h = f32::from(b.size.height);
                assert!(x >= 0.0 && x + w <= 1920.0);
                assert!(y >= 0.0 && y + h <= 1080.0);
            }
            other => panic!("expected WindowBounds::Windowed, got {other:?}"),
        }
    }

    #[test]
    fn normalize_plain_text_paste_converts_newlines_and_preserves_tabs() {
        let raw = "col1\tcol2\r\nval1\tval2\rval3\n";
        assert_eq!(
            normalize_plain_text_paste(raw),
            "col1\tcol2\nval1\tval2\nval3\n"
        );
    }
}
