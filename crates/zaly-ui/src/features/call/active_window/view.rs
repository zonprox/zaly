//! Standalone active call window view, live frame polling via `zaly_state::live_frame`, and device queries.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, FontWeight, RenderImage, Subscription, Window, div, px, size,
};
use zalo_domain::i18n::t;
use zaly_state::{ActiveCallSnapshot, AppRegistry, actions, live_frame, media_cache};

use crate::design::format::now_ms;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::privacy::AntiPeekFlags;
use crate::design::primitives::title_bar::{WindowChromeBarProps, render_window_chrome_bar};
use crate::design::theme::palette_from_app;
use crate::design::tokens::TypeScale;

const MAX_STALE_IMAGES: usize = 16;

use super::layout::{fit_size_for_video, window_size_for_count};
use super::{
    CachedVideoFrame, build_blurred_backdrop_from_rgb24, live_frame_to_render_image,
    window_title_for,
};

/// 120Hz GPUI view for the standalone active 1-1 / group call window.
pub struct ActiveCallWindowView {
    pub(super) snap: ActiveCallSnapshot,
    pub(super) frames: HashMap<String, CachedVideoFrame>,
    stale_images: Vec<Arc<RenderImage>>,
    last_tick_sec: i64,
    pub(super) speaker_mode: bool,
    pub(super) pinned_member_id: Option<String>,
    pub(super) show_roster: bool,
    pub(super) show_devices: bool,
    pub(super) roster_group_id: String,
    pub(super) roster_selected: HashSet<String>,
    last_auto_resize_key: String,
    last_window_title: String,
    _subs: Vec<Subscription>,
}

impl ActiveCallWindowView {
    pub fn new(snap: ActiveCallSnapshot, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let subs = vec![
            cx.observe(&reg.session, |this, sess, cx| {
                let s = sess.read(cx);
                if !s.logged_in || s.app_locked {
                    this.show_roster = false;
                    this.show_devices = false;
                    this.roster_selected.clear();
                    this.drain_all_frames(cx);
                }
                cx.notify();
            }),
            cx.observe(&reg.call, |this, call, cx| {
                let next = call.read(cx).active_call_snapshot();
                if this.snap != next {
                    this.snap = next;
                }
                cx.notify();
            }),
            cx.observe(&reg.settings, |_, _, cx| cx.notify()),
        ];

        cx.spawn(async move |this, cx| {
            loop {
                let interval_ms = this.read_with(cx, |v, _| v.poll_interval_ms()).unwrap_or(0);
                if interval_ms == 0 {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(interval_ms))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let changed = view.poll_live_frames_and_clock(cx);
                        if changed {
                            cx.notify();
                        }
                        view.snap.is_active()
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        Self {
            snap,
            frames: HashMap::new(),
            stale_images: Vec::new(),
            last_tick_sec: now_ms() / 1000,
            speaker_mode: false,
            pinned_member_id: None,
            show_roster: false,
            show_devices: false,
            roster_group_id: String::new(),
            roster_selected: HashSet::new(),
            last_auto_resize_key: String::new(),
            last_window_title: String::new(),
            _subs: subs,
        }
    }

    fn push_stale_if_rendered(&mut self, old: CachedVideoFrame, drop_blur: bool, cx: &App) {
        if old.rendered {
            self.stale_images.push(old.image);
            if drop_blur && let Some(b) = old.blur_image {
                self.stale_images.push(b);
            }
            if self.stale_images.len() >= MAX_STALE_IMAGES {
                let excess = std::mem::take(&mut self.stale_images);
                media_cache::MediaCache::enqueue_external_drops_on_app(cx, excess);
            }
        }
    }

    fn drain_all_frames(&mut self, cx: &App) {
        if self.frames.is_empty() {
            return;
        }
        let drained: Vec<CachedVideoFrame> = self.frames.drain().map(|(_, v)| v).collect();
        for old in drained {
            self.push_stale_if_rendered(old, true, cx);
        }
    }

    pub fn set_snapshot(
        &mut self,
        snap: ActiveCallSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reg = AppRegistry::get(cx);
        let (lang, hide_names) = {
            let s = reg.settings.read(cx);
            (
                s.lang(),
                AntiPeekFlags::from_settings(&s.shell_settings).hide_names,
            )
        };
        let locked = {
            let s = reg.session.read(cx);
            !s.logged_in || s.app_locked
        };
        let title = if locked {
            "Zaly Call".to_string()
        } else {
            window_title_for(&snap, lang, hide_names)
        };
        if self.last_window_title != title {
            self.last_window_title = title.clone();
            window.set_window_title(&title);
        }

        if !window.is_maximized() && !window.is_fullscreen() {
            match &snap {
                ActiveCallSnapshot::OneToOne(c)
                    if c.has_remote_video && c.video_w > 0 && c.video_h > 0 =>
                {
                    let key = format!("1v1-{}", if c.is_portrait { "tall" } else { "wide" });
                    if self.last_auto_resize_key != key {
                        self.last_auto_resize_key = key;
                        let (w, h) = fit_size_for_video(c.video_w, c.video_h, 1280.0, 820.0);
                        window.resize(size(px(w as f32), px(h as f32)));
                    }
                }
                ActiveCallSnapshot::Group(g) => {
                    let vis = g
                        .members
                        .iter()
                        .filter(|m| m.me || !matches!(m.call_state, 0 | 4))
                        .count()
                        .max(1);
                    let key = format!("grp-{vis}");
                    if self.last_auto_resize_key != key {
                        self.last_auto_resize_key = key;
                        let (w, h) = window_size_for_count(vis, 1280.0, 820.0);
                        window.resize(size(px(w as f32), px(h as f32)));
                    }
                }
                _ => {}
            }
        }

        if !snap.is_active() || snap.is_ended() {
            self.drain_all_frames(cx);
        }

        self.snap = snap;
        cx.notify();
    }

    fn poll_interval_ms(&self) -> u64 {
        match &self.snap {
            ActiveCallSnapshot::None => 0,
            ActiveCallSnapshot::OneToOne(c) => {
                if c.state == "ended" || c.state == "incoming-ended" {
                    500
                } else if c.video
                    || c.cam_on
                    || c.sharing_screen
                    || c.has_remote_video
                    || c.has_local_video
                {
                    25
                } else {
                    450
                }
            }
            ActiveCallSnapshot::Group(g) => {
                if g.state == "ended" || g.state == "incoming-ended" {
                    500
                } else if g.video || g.cam_on || g.sharing_screen || g.has_media {
                    30
                } else {
                    450
                }
            }
        }
    }

    fn refresh_slot(&mut self, slot: &str, cx: &App) -> bool {
        let Some(live) = live_frame(cx, slot) else {
            return false;
        };
        if let Some(cached) = self.frames.get(slot)
            && cached.seq == live.seq
        {
            return false;
        }
        let Some(render_img) = live_frame_to_render_image(&live) else {
            return false;
        };
        let prev_blur = self.frames.get(slot).and_then(|c| c.blur_image.clone());
        let recompute_blur = prev_blur.is_none() || live.seq.is_multiple_of(6);
        let (blur_img, replaced_blur) = if recompute_blur {
            let next = live
                .rgb
                .as_ref()
                .and_then(|rgb| build_blurred_backdrop_from_rgb24(live.width, live.height, rgb));
            (next.or(prev_blur), true)
        } else {
            (prev_blur, false)
        };
        if let Some(old) = self.frames.insert(
            slot.to_string(),
            CachedVideoFrame {
                seq: live.seq,
                width: live.width,
                height: live.height,
                image: render_img,
                blur_image: blur_img,
                last_seen: Instant::now(),
                rendered: false,
            },
        ) {
            self.push_stale_if_rendered(old, replaced_blur, cx);
        }
        true
    }

    fn poll_live_frames_and_clock(&mut self, cx: &App) -> bool {
        let locked = AppRegistry::try_get(cx)
            .map(|reg| {
                let s = reg.session.read(cx);
                !s.logged_in || s.app_locked
            })
            .unwrap_or(true);
        if locked {
            self.drain_all_frames(cx);
            return false;
        }

        let mut dirty = false;
        let now_sec = now_ms() / 1000;
        if now_sec != self.last_tick_sec {
            self.last_tick_sec = now_sec;
            dirty = true;
        }

        let is_minimized = match &self.snap {
            ActiveCallSnapshot::OneToOne(c) => c.minimized,
            ActiveCallSnapshot::Group(g) => g.minimized,
            ActiveCallSnapshot::None => true,
        };

        let slots: Vec<String> = match &self.snap {
            ActiveCallSnapshot::None => Vec::new(),
            ActiveCallSnapshot::OneToOne(c) => {
                let mut v = Vec::new();
                if c.state != "ended" {
                    if c.video || c.has_remote_video || c.peer_cam_on {
                        v.push("1v1-peer".to_string());
                    }
                    if c.cam_on || c.sharing_screen || c.has_local_video {
                        v.push("1v1-local".to_string());
                    }
                }
                v
            }
            ActiveCallSnapshot::Group(g) => {
                let mut v = Vec::new();
                if g.state != "ended" {
                    if g.cam_on || g.sharing_screen {
                        v.push("grp-local".to_string());
                    }
                    for m in &g.members {
                        if !m.me
                            && !matches!(m.call_state, 0 | 4)
                            && let Ok(ssrc) = m.id.parse::<u32>()
                        {
                            v.push(format!("grp-{ssrc}"));
                        }
                    }
                }
                v
            }
        };

        let active_slots: HashSet<&str> = slots.iter().map(String::as_str).collect();
        let departed_keys: Vec<String> = self
            .frames
            .keys()
            .filter(|k| !active_slots.contains(k.as_str()))
            .cloned()
            .collect();
        for key in departed_keys {
            if let Some(old) = self.frames.remove(&key) {
                self.push_stale_if_rendered(old, true, cx);
                dirty = true;
            }
        }

        if is_minimized {
            return dirty;
        }

        for slot in slots {
            if self.refresh_slot(&slot, cx) {
                dirty = true;
            }
        }
        dirty
    }

    pub(super) fn ensure_roster_members_loaded(&mut self, conv_id: &str, cx: &mut Context<Self>) {
        let gid = conv_id.trim();
        if gid.is_empty() {
            return;
        }
        if self.roster_group_id != gid {
            self.roster_group_id = gid.to_string();
            self.roster_selected.clear();
        }
        actions::call_group::load_call_group_roster(gid, false, cx);
    }

    pub(super) fn toggle_devices_popover(&mut self, cx: &mut Context<Self>) {
        self.show_devices = !self.show_devices;
        if self.show_devices {
            self.show_roster = false;
            actions::call::load_call_devices(cx);
        }
        cx.notify();
    }
}

impl Render for ActiveCallWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.stale_images.drain(..) {
            let _ = window.drop_image(old);
        }

        let reg = AppRegistry::get(cx);
        let (logged_in, app_locked) = {
            let sess = reg.session.read(cx);
            (sess.logged_in, sess.app_locked)
        };
        let (lang, hide_names) = {
            let s = reg.settings.read(cx);
            (
                s.lang(),
                AntiPeekFlags::from_settings(&s.shell_settings).hide_names,
            )
        };
        let desired_title = if !logged_in || app_locked {
            "Zaly Call".to_string()
        } else {
            window_title_for(&self.snap, lang, hide_names)
        };
        if self.last_window_title != desired_title {
            self.last_window_title = desired_title.clone();
            window.set_window_title(&desired_title);
        }
        let pal = palette_from_app(cx);
        if !logged_in || app_locked {
            self.show_roster = false;
            self.show_devices = false;
            self.roster_selected.clear();
            let is_group = matches!(self.snap, ActiveCallSnapshot::Group(_));
            let locked_chrome = render_window_chrome_bar(
                WindowChromeBarProps {
                    id: "ac-locked-chrome".into(),
                    title: "Zaly Call".into(),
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
            return div()
                .relative()
                .size_full()
                .bg(pal.stage_bg)
                .flex()
                .flex_col()
                .child(locked_chrome)
                .child(
                    div()
                        .flex_1()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(14.0))
                        .p(px(24.0))
                        .child(
                            div()
                                .size(px(64.0))
                                .rounded_full()
                                .bg(pal.accent_alpha(0.16))
                                .border_1()
                                .border_color(pal.accent_alpha(0.36))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(IconKind::Lock, 26.0, pal.accent_fg)),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::TITLE2))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.stage_text)
                                .child(t(lang, "Ứng dụng đang khoá", "App is Locked")),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::BODY))
                                .text_color(pal.stage_muted)
                                .text_center()
                                .child(t(
                                    lang,
                                    "Mở khoá cửa sổ chính để tiếp tục xem và điều khiển cuộc gọi",
                                    "Unlock the main window to access call video and controls",
                                )),
                        )
                        .when(self.snap.is_active(), |el| {
                            el.child(
                                div()
                                    .id("ac-locked-hangup")
                                    .role(Role::Button)
                                    .aria_label(t(lang, "Kết thúc cuộc gọi", "End Call"))
                                    .mt(px(6.0))
                                    .px(px(16.0))
                                    .py(px(9.0))
                                    .rounded_full()
                                    .bg(pal.stage_danger)
                                    .hover(move |s| s.opacity(0.88))
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .text_size(pal.fs(TypeScale::HEADLINE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.white())
                                    .cursor_pointer()
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if is_group {
                                            actions::call_group::group_hangup(cx);
                                        } else {
                                            actions::call::call_hangup(cx);
                                        }
                                    })
                                    .child(icon(IconKind::PhoneOff, 15.0, pal.white()))
                                    .child(t(lang, "Kết thúc cuộc gọi", "End Call")),
                            )
                        }),
                );
        }

        for frame in self.frames.values_mut() {
            frame.rendered = true;
        }
        let vp = window.viewport_size();
        let roster_w = if self.show_roster && matches!(self.snap, ActiveCallSnapshot::Group(_)) {
            278.0
        } else {
            0.0
        };
        let stage_w = (vp.width.as_f32() as f64 - roster_w).max(200.0);
        let stage_h = (vp.height.as_f32() as f64 - 48.0).max(200.0);

        let snap_clone = self.snap.clone();
        let center: AnyElement = match &snap_clone {
            ActiveCallSnapshot::OneToOne(c) => {
                self.render_1v1_stage(c, stage_w, stage_h, lang, pal, cx)
            }
            ActiveCallSnapshot::Group(g) => {
                let stage = self.render_group_stage(g, stage_w, stage_h, lang, pal, cx);
                if self.show_roster {
                    let drawer = self.render_roster_drawer(g, lang, pal, cx);
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_row()
                        .child(stage)
                        .child(drawer)
                        .into_any_element()
                } else {
                    stage
                }
            }
            ActiveCallSnapshot::None => div()
                .flex_1()
                .w_full()
                .bg(pal.stage_bg)
                .flex()
                .items_center()
                .justify_center()
                .text_color(pal.stage_muted)
                .child(t(lang, "Cuộc gọi đã kết thúc", "Call Ended"))
                .into_any_element(),
        };

        let mut root = div()
            .relative()
            .size_full()
            .bg(pal.stage_bg)
            .flex()
            .flex_col()
            .child(self.render_top_bar(lang, window, cx))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(center)
                    .child(self.render_dock(lang, cx)),
            );

        if self.show_devices {
            root = root.child(self.render_devices_popover(lang, cx));
        }

        root
    }
}
