//! Window geometry validation, display refresh helpers, and active monitor resolution
//! extracted from `bootstrap.rs`.

use gpui::{
    App, Bounds, Pixels, Point, Window, WindowBounds, WindowHandle, WindowVisibility, px, size,
};
use gpui_component::Root;
use zalo_domain::model::settings::{StartupWindowPlan, WindowGeometry};
use zaly_platform::screenshot::MonitorHint;
use zaly_state::AppRegistry;

use crate::cli::CliOptions;

const DEFAULT_DISPLAY_HZ: u32 = 120;

pub(crate) type MainWindowPlan = (Option<(f64, f64)>, f64, f64, bool, f64, f64);

pub(crate) fn should_start_minimized(shell_start_minimized: bool, opts: &CliOptions) -> bool {
    ((shell_start_minimized && opts.autostart) || opts.minimized) && !opts.is_headless_self_test()
}

pub(crate) fn clamp_chat_window_geometry(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    scale: f64,
    maximized: bool,
) -> Option<(f64, f64, f64, f64, f64, bool)> {
    if !x.is_finite() || !y.is_finite() || !width.is_finite() || !height.is_finite() {
        return None;
    }
    let safe_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let mut phys_w = (width * safe_scale).round().max(0.0) as u32;
    let mut phys_h = (height * safe_scale).round().max(0.0) as u32;
    if width >= 420.0 && (phys_w as f64 / safe_scale) < 420.0 {
        phys_w = (width * safe_scale).ceil().max(0.0) as u32;
    }
    if height >= 420.0 && (phys_h as f64 / safe_scale) < 420.0 {
        phys_h = (height * safe_scale).ceil().max(0.0) as u32;
    }
    let geom = WindowGeometry {
        width: phys_w,
        height: phys_h,
        x: (x * safe_scale).round() as i32,
        y: (y * safe_scale).round() as i32,
        maximized,
        scale: safe_scale,
    };
    if geom.is_valid() && geom.is_chat_layout() {
        Some((x, y, width, height, safe_scale, maximized))
    } else {
        None
    }
}

pub(crate) fn extract_chat_window_bounds_with_hint(
    window: &Window,
    saved_windowed: Option<(Option<(f64, f64)>, f64, f64, bool)>,
) -> Option<(f64, f64, f64, f64, f64, bool)> {
    let maximized =
        window.is_maximized() || matches!(window.window_bounds(), WindowBounds::Maximized(_));
    let scale = window.scale_factor() as f64;
    if maximized {
        if let WindowBounds::Windowed(b) = window.window_bounds() {
            let bw = f32::from(b.size.width) as f64;
            let bh = f32::from(b.size.height) as f64;
            if let Some(res) = clamp_chat_window_geometry(
                f32::from(b.origin.x) as f64,
                f32::from(b.origin.y) as f64,
                bw,
                bh,
                scale,
                true,
            ) {
                return Some(res);
            }
        }
        if let Some((pos, sw, sh, _)) = saved_windowed
            && sw >= 420.0
            && sh >= 420.0
        {
            let (sx, sy) = pos.unwrap_or((100.0, 100.0));
            if let Some(res) = clamp_chat_window_geometry(sx, sy, sw, sh, scale, true) {
                return Some(res);
            }
        }
    }
    let (origin, size_px) = if maximized {
        match window.window_bounds() {
            WindowBounds::Windowed(b)
            | WindowBounds::Maximized(b)
            | WindowBounds::Fullscreen(b) => (b.origin, b.size),
        }
    } else {
        (window.bounds().origin, window.viewport_size())
    };
    clamp_chat_window_geometry(
        f32::from(origin.x) as f64,
        f32::from(origin.y) as f64,
        f32::from(size_px.width) as f64,
        f32::from(size_px.height) as f64,
        scale,
        maximized,
    )
}

pub(crate) fn persist_main_window_bounds(reg: &AppRegistry, window: &Window, cx: &App) {
    if !reg.logged_in(cx) || window.visibility() == WindowVisibility::Hidden {
        return;
    }
    let saved_hint = reg.saved_chat_window_bounds();
    if let Some((x, y, width, height, scale, maximized)) =
        extract_chat_window_bounds_with_hint(window, Some(saved_hint))
    {
        let monitors = collect_monitor_rects(cx);
        let (fx, fy, fw, fh) = zaly_platform::settings::clamp_window_rect_to_monitors(
            x, y, width, height, 420.0, 420.0, &monitors,
        )
        .unwrap_or((x, y, width, height));
        reg.save_window_bounds(fx, fy, fw, fh, scale, maximized);
    }
}

pub(crate) fn select_main_window_plan(
    logged_in: bool,
    is_initial_boot: bool,
    boot_win: &StartupWindowPlan,
    saved_chat: (Option<(f64, f64)>, f64, f64, bool),
) -> MainWindowPlan {
    if logged_in || (is_initial_boot && boot_win.has_saved_session) {
        (
            saved_chat.0,
            saved_chat.1,
            saved_chat.2,
            saved_chat.3,
            420.0,
            420.0,
        )
    } else if !boot_win.has_saved_session {
        (
            None,
            boot_win.inner_w,
            boot_win.inner_h,
            boot_win.maximized,
            boot_win.min_w,
            boot_win.min_h,
        )
    } else {
        (None, 400.0, 640.0, false, 340.0, 500.0)
    }
}

#[cfg(test)]
pub(crate) fn should_use_saved_chat_position(
    saved_pos: Option<(f64, f64)>,
    width: f64,
    height: f64,
    monitors: &[(i32, i32, i32, i32)],
) -> Option<(f64, f64)> {
    let (x, y) = saved_pos?;
    if x.is_finite()
        && y.is_finite()
        && zaly_platform::settings::bounds_is_sane(
            x.round() as i32,
            y.round() as i32,
            width,
            height,
            monitors,
        )
    {
        Some((x, y))
    } else {
        None
    }
}

pub(crate) fn collect_monitor_rects(cx: &App) -> Vec<(i32, i32, i32, i32)> {
    cx.displays()
        .into_iter()
        .map(|d| {
            let b = d.bounds();
            (
                f32::from(b.origin.x).round() as i32,
                f32::from(b.origin.y).round() as i32,
                f32::from(b.size.width).round().max(0.0) as i32,
                f32::from(b.size.height).round().max(0.0) as i32,
            )
        })
        .collect()
}

pub(crate) fn clamp_saved_window_rect(
    saved_pos: Option<(f64, f64)>,
    width: f64,
    height: f64,
    min_w: f64,
    min_h: f64,
    monitors: &[(i32, i32, i32, i32)],
) -> Option<(f64, f64, f64, f64)> {
    let (x, y) = saved_pos?;
    zaly_platform::settings::clamp_window_rect_to_monitors(
        x, y, width, height, min_w, min_h, monitors,
    )
}

pub(crate) fn resolve_window_bounds(
    saved_pos: Option<(f64, f64)>,
    width: f64,
    height: f64,
    cx: &App,
) -> Bounds<Pixels> {
    let monitors = collect_monitor_rects(cx);
    if let Some((x, y, cw, ch)) =
        clamp_saved_window_rect(saved_pos, width, height, 420.0, 420.0, &monitors)
    {
        Bounds::new(
            Point {
                x: px(x as f32),
                y: px(y as f32),
            },
            size(px(cw as f32), px(ch as f32)),
        )
    } else {
        let win_size = size(px(width as f32), px(height as f32));
        Bounds::centered(None, win_size, cx)
    }
}

/// Compute clamped display refresh rate (30–500 Hz) from a frame interval in seconds.
pub fn hz_from_refresh_secs(secs: f64) -> Option<u32> {
    if secs > 0.0 && secs.is_finite() {
        Some((1.0 / secs).round().clamp(30.0, 500.0) as u32)
    } else {
        None
    }
}

/// Detect the primary display refresh rate from GPUI (defaulting to 120 Hz).
pub fn detect_display_hz(cx: &App) -> u32 {
    cx.primary_display()
        .and_then(|d| d.refresh_interval())
        .and_then(|dur| hz_from_refresh_secs(dur.as_secs_f64()))
        .unwrap_or(DEFAULT_DISPLAY_HZ)
}

/// Resolve the display hint of the currently open main window for single-monitor screenshot capture.
pub(crate) fn active_monitor_hint(
    main_win: Option<WindowHandle<Root>>,
    cx: &mut App,
) -> Option<MonitorHint> {
    main_win.and_then(|wh| {
        wh.update(cx, |_, window, cx| {
            let scale = window.scale_factor();
            let d = window.display(cx)?;
            let b = d.bounds();
            let idx = cx
                .displays()
                .iter()
                .position(|x| x.id() == d.id())
                .unwrap_or(0);
            Some(MonitorHint {
                origin_x: f32::from(b.origin.x).round() as i32,
                origin_y: f32::from(b.origin.y).round() as i32,
                width_logical: f32::from(b.size.width).round().max(1.0) as u32,
                height_logical: f32::from(b.size.height).round().max(1.0) as u32,
                scale_factor: scale,
                display_index: idx,
            })
        })
        .ok()
        .flatten()
    })
}
