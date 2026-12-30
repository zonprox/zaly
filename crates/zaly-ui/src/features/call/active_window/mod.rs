//! Standalone GPUI 1-1 & group call window with live video rendering and window lifecycle sync.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    App, AsyncApp, RenderImage, SharedString, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, px, size,
};
use gpui_component::Root;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveCallSnapshot, AppRegistry, actions, media_decode};

use crate::design::format::fmt_dur;
use crate::design::primitives::title_bar::{unified_titlebar_options, unified_window_decorations};

use super::CallWindowOpeningState;

mod dock;
pub mod layout;
mod popovers;
mod stage;
pub mod view;

pub use layout::{
    TileRect, dock_label_texts, fit_aspects_layout, fit_contain, fit_size_for_video,
    gallery_layout, speaker_layout, window_size_for_count,
};
pub use view::ActiveCallWindowView;

pub(super) struct CachedVideoFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub image: Arc<RenderImage>,
    pub blur_image: Option<Arc<RenderImage>>,
    pub last_seen: Instant,
    pub rendered: bool,
}

pub(super) fn window_title_for(snap: &ActiveCallSnapshot, lang: Lang, hide_names: bool) -> String {
    if hide_names {
        return "Zaly Call".to_string();
    }
    match snap {
        ActiveCallSnapshot::None => "Zaly Call".to_string(),
        ActiveCallSnapshot::OneToOne(c) => {
            if c.name.trim().is_empty() {
                "Zaly Call".to_string()
            } else {
                format!("Zaly Call — {}", c.name.trim())
            }
        }
        ActiveCallSnapshot::Group(g) => {
            if g.name.trim().is_empty() {
                format!("Zaly Call — {}", t(lang, "Cuộc gọi nhóm", "Group call"))
            } else {
                format!("Zaly Call — {}", g.name.trim())
            }
        }
    }
}

pub(super) fn fmt_elapsed(started_ms: i64, now: i64) -> String {
    if started_ms <= 0 {
        return String::new();
    }
    let secs = ((now - started_ms).max(0) / 1000) as u64;
    fmt_dur(secs)
}

pub(super) fn build_blurred_backdrop_from_rgb24(
    w: u32,
    h: u32,
    rgb: &[u8],
) -> Option<Arc<RenderImage>> {
    if w == 0 || h == 0 || rgb.len() < (w as usize * h as usize * 3) {
        return None;
    }
    const BW: usize = 32;
    const BH: usize = 24;
    let mut grid = vec![[0u32; 3]; BW * BH];
    for by in 0..BH {
        let sy = ((by * h as usize) / BH).min(h as usize - 1);
        for bx in 0..BW {
            let sx = ((bx * w as usize) / BW).min(w as usize - 1);
            let off = (sy * w as usize + sx) * 3;
            grid[by * BW + bx] = [rgb[off] as u32, rgb[off + 1] as u32, rgb[off + 2] as u32];
        }
    }
    let mut tmp = vec![[0u32; 3]; BW * BH];
    for _pass in 0..2 {
        for y in 0..BH {
            for x in 0..BW {
                let mut acc = [0u32; 3];
                let mut cnt = 0u32;
                let y0 = y.saturating_sub(1);
                let y1 = (y + 1).min(BH - 1);
                let x0 = x.saturating_sub(1);
                let x1 = (x + 1).min(BW - 1);
                for yy in y0..=y1 {
                    for xx in x0..=x1 {
                        let p = grid[yy * BW + xx];
                        acc[0] += p[0];
                        acc[1] += p[1];
                        acc[2] += p[2];
                        cnt += 1;
                    }
                }
                tmp[y * BW + x] = [acc[0] / cnt, acc[1] / cnt, acc[2] / cnt];
            }
        }
        std::mem::swap(&mut grid, &mut tmp);
    }
    let mut rgba = Vec::with_capacity(BW * BH * 4);
    for p in grid {
        rgba.push(p[0] as u8);
        rgba.push(p[1] as u8);
        rgba.push(p[2] as u8);
        rgba.push(255);
    }
    media_decode::render_image_from_rgba(BW as u32, BH as u32, rgba)
}

pub(super) fn live_frame_to_render_image(f: &domain::LiveFrame) -> Option<Arc<RenderImage>> {
    if let Some(rgb) = f.rgb.as_ref()
        && f.width > 0
        && f.height > 0
        && let Some(img) = media_decode::render_image_from_rgb24(f.width, f.height, rgb)
    {
        return Some(img);
    }
    if !f.jpeg.is_empty() {
        return media_decode::decode_bytes_to_render_image(&f.jpeg, 0);
    }
    None
}

/// Check whether the standalone active call window is open.
pub fn is_open(cx: &App) -> bool {
    AppRegistry::try_get(cx)
        .and_then(|reg| reg.call_windows.lock().ok())
        .is_some_and(|g| g.active_window.is_some())
}

/// Bring the standalone active call window to the front (when unlocked).
pub fn focus_window(cx: &mut App) -> bool {
    let reg = match AppRegistry::try_get(cx) {
        Some(r) => r,
        None => return false,
    };
    {
        let s = reg.session.read(cx);
        if !s.logged_in || s.app_locked {
            return false;
        }
    }
    let wh = reg
        .call_windows
        .lock()
        .ok()
        .and_then(|g| g.active_window.and_then(|h| h.downcast::<Root>()));
    if let Some(wh) = wh {
        return wh
            .update(cx, |_, window, _| {
                window.activate_window();
            })
            .is_ok();
    }
    false
}

fn close_active_handle(wh: WindowHandle<Root>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if let Ok(mut g) = reg.call_windows.lock() {
        g.active_programmatic_close = true;
    }
    let _ = wh.update(cx, |_, window, _| window.remove_window());
    if let Ok(mut g) = reg.call_windows.lock() {
        g.active_programmatic_close = false;
    }
}

/// Sync the standalone GPUI active call window with `AppRegistry::call_windows`.
pub fn sync_active_call_window(snap: ActiveCallSnapshot, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let suppressed = {
        let s = reg.session.read(cx);
        !s.logged_in || s.app_locked
    };
    let effective_snap = if suppressed {
        ActiveCallSnapshot::None
    } else {
        snap
    };
    let existing = reg.call_windows.lock().ok().and_then(|mut g| {
        g.latest_active = effective_snap.clone();
        g.active_window.and_then(|h| h.downcast::<Root>())
    });

    if !effective_snap.is_active() {
        let st = CallWindowOpeningState::ensure_mut(cx);
        st.active_gen = st.active_gen.wrapping_add(1);
        let taken = reg
            .call_windows
            .lock()
            .ok()
            .and_then(|mut g| g.active_window.take().and_then(|h| h.downcast::<Root>()));
        if let Some(wh) = taken {
            close_active_handle(wh, cx);
        }
        return;
    }

    if let Some(wh) = existing {
        let updated = wh.update(cx, |root, window, cx| {
            if let Ok(view) = root.view().clone().downcast::<ActiveCallWindowView>() {
                view.update(cx, |v, cx| {
                    v.set_snapshot(effective_snap.clone(), window, cx)
                });
            }
        });
        if updated.is_ok() {
            return;
        }
        if let Ok(mut g) = reg.call_windows.lock() {
            g.active_window = None;
        }
    }

    let task_gen = {
        let st = CallWindowOpeningState::ensure_mut(cx);
        st.active_gen = st.active_gen.wrapping_add(1);
        if st.active_inflight_gen.is_some() {
            return;
        }
        st.active_inflight_gen = Some(st.active_gen);
        st.active_gen
    };

    let (lang, hide_names) = {
        let s = reg.settings.read(cx);
        (s.lang(), s.shell_settings.privacy_hide_names)
    };
    let title = window_title_for(&effective_snap, lang, hide_names);
    let (init_w, init_h) = match &effective_snap {
        ActiveCallSnapshot::OneToOne(c) => fit_size_for_video(c.video_w, c.video_h, 1280.0, 820.0),
        ActiveCallSnapshot::Group(g) => {
            let vis = g
                .members
                .iter()
                .filter(|m| m.me || !matches!(m.call_state, 0 | 4))
                .count()
                .max(1);
            window_size_for_count(vis, 1280.0, 820.0)
        }
        ActiveCallSnapshot::None => (520.0, 620.0),
    };

    let bounds = WindowBounds::centered(None, size(px(init_w as f32), px(init_h as f32)), cx);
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
        inactive_frame_interval: Some(Duration::from_micros(16_667)),
        window_min_size: Some(size(px(360.0), px(420.0))),
        window_background: WindowBackgroundAppearance::Opaque,
        window_decorations: Some(unified_window_decorations()),
        app_id: Some("zaly-active-call".to_string()),
        ..Default::default()
    };

    let initial_snap = effective_snap;
    let open_task = cx.open_window(options, move |window, cx| {
        window.on_window_should_close(cx, move |_window, cx| {
            let reg = AppRegistry::cloned(cx);
            let (prog, cur) = if let Ok(mut g) = reg.call_windows.lock() {
                g.active_window = None;
                (g.active_programmatic_close, g.latest_active.clone())
            } else {
                (false, ActiveCallSnapshot::None)
            };
            if !prog && cur.is_active() && !cur.is_ended() {
                match cur {
                    ActiveCallSnapshot::OneToOne(_) => {
                        actions::call::call_hangup(cx);
                    }
                    ActiveCallSnapshot::Group(_) => {
                        actions::call_group::group_hangup(cx);
                    }
                    ActiveCallSnapshot::None => {}
                }
            }
            true
        });

        let view = cx.new(|cx| ActiveCallWindowView::new(initial_snap, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = open_task.await;
        cx.update(|cx| {
            let was_cleared = {
                let st = CallWindowOpeningState::ensure_mut(cx);
                if st.active_inflight_gen == Some(task_gen) {
                    st.active_inflight_gen = None;
                }
                st.active_gen != task_gen
            };
            let Ok(wh) = res else {
                return;
            };
            let reg = AppRegistry::cloned(cx);
            let suppressed = {
                let s = reg.session.read(cx);
                !s.logged_in || s.app_locked
            };
            let latest = reg
                .call_windows
                .lock()
                .ok()
                .map(|g| g.latest_active.clone())
                .unwrap_or(ActiveCallSnapshot::None);
            if suppressed || was_cleared || !latest.is_active() {
                close_active_handle(wh, cx);
                if !suppressed && latest.is_active() {
                    sync_active_call_window(latest, cx);
                }
                return;
            }
            let prev_handle = if let Ok(mut g) = reg.call_windows.lock() {
                let prev = g.active_window.take().and_then(|h| h.downcast::<Root>());
                g.active_window = Some(wh.into());
                prev
            } else {
                None
            };
            if let Some(old_wh) = prev_handle {
                close_active_handle(old_wh, cx);
            }
            let _ = wh.update(cx, |root, window, cx| {
                if let Ok(view) = root.view().clone().downcast::<ActiveCallWindowView>() {
                    view.update(cx, |v, cx| v.set_snapshot(latest, window, cx));
                }
            });
        });
    })
    .detach();
}
