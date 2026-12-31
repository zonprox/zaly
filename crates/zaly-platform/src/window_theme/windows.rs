//! Windows 10/11 DWM native titlebar synchronization (`DWMWA_USE_IMMERSIVE_DARK_MODE`,
//! `DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR`).

#![allow(unsafe_code)]

use std::mem::{size_of, zeroed};

use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetWindow, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, IsWindowVisible, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_CAPTION, WS_CHILD,
    WS_EX_TOOLWINDOW, WS_MAXIMIZE, WS_POPUP, WS_THICKFRAME,
};
use windows_sys::core::BOOL;

/// Legacy Windows 10 (build 18985..19041) attribute ID for immersive dark mode.
const DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY: u32 = 19;

/// Convert `0xRRGGBB` into Win32 `COLORREF` (`0x00BBGGRR`).
#[inline]
fn rgb_to_colorref(rgb: u32) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    r | (g << 8) | (b << 16)
}

/// Return `true` when an unmaximized window exactly covers the monitor bounds (`rcMonitor`).
///
/// Maximized windows (`WS_MAXIMIZE`) are excluded so taskbar auto-hide or secondary monitors
/// where `rcWork == rcMonitor` are not misclassified as borderless fullscreen.
pub(super) fn is_unmaximized_fullscreen_bounds(style: u32, win: &RECT, monitor: &RECT) -> bool {
    (style & WS_MAXIMIZE) == 0
        && win.left == monitor.left
        && win.top == monitor.top
        && win.right == monitor.right
        && win.bottom == monitor.bottom
}

/// Determine whether a window style should have `WS_CAPTION` restored.
///
/// Restricted strictly to non-child, non-popup, non-toolwindow, server-decorated resizable windows
/// (`WS_THICKFRAME`) that are not fullscreen and are currently missing `WS_CAPTION`.
pub(super) fn should_restore_ws_caption(
    style: u32,
    ex_style: u32,
    is_fullscreen_bounds: bool,
) -> bool {
    (style & WS_CHILD) == 0
        && (style & WS_POPUP) == 0
        && (ex_style & WS_EX_TOOLWINDOW) == 0
        && (style & WS_THICKFRAME) != 0
        && !is_fullscreen_bounds
        && (style & WS_CAPTION) != WS_CAPTION
}

/// Restore `WS_CAPTION` (`0x00C0_0000`) on server-decorated non-fullscreen windows where
/// Windows 10 LTSC / GPUI frame setup dropped the native caption style.
///
/// # Safety
/// Caller must guarantee `hwnd` is a valid top-level window handle belonging to the current process.
pub(super) unsafe fn ensure_native_caption_style(hwnd: HWND) {
    // SAFETY: Caller guarantees `hwnd` is a valid window; `win_rect` and `minfo` are
    // stack-initialized and `minfo.cbSize` is set before calling `GetMonitorInfoW`.
    unsafe {
        let mut win_rect: RECT = zeroed();
        if GetWindowRect(hwnd, &mut win_rect) == 0 {
            return;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut is_fullscreen_bounds = false;
        if (style & WS_MAXIMIZE) == 0 && !hmon.is_null() {
            let mut minfo: MONITORINFO = zeroed();
            minfo.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut minfo) != 0 {
                is_fullscreen_bounds =
                    is_unmaximized_fullscreen_bounds(style, &win_rect, &minfo.rcMonitor);
            }
        }
        if should_restore_ws_caption(style, ex_style, is_fullscreen_bounds) {
            SetWindowLongPtrW(hwnd, GWL_STYLE, (style | WS_CAPTION) as isize);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
    }
}

struct ThemeSyncCtx {
    pid: u32,
    dark_flag: i32,
    caption_colorref: u32,
    text_colorref: u32,
}

unsafe extern "system" fn apply_theme_to_hwnd(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to the stack-local `ThemeSyncCtx` owned by `sync_all_process_windows`.
    let ctx = unsafe { &*(lparam as *const ThemeSyncCtx) };
    let mut win_pid: u32 = 0;
    // SAFETY: Win32 window inspection and `DwmSetWindowAttribute` tolerate any valid `HWND` and
    // gracefully return an HRESULT error on older Windows builds that lack Windows 11 attributes.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut win_pid);
        if win_pid == ctx.pid && IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
            ensure_native_caption_style(hwnd);
            let hr = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&raw const ctx.dark_flag).cast(),
                size_of::<i32>() as u32,
            );
            if hr != 0 {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE_LEGACY,
                    (&raw const ctx.dark_flag).cast(),
                    size_of::<i32>() as u32,
                );
            }
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR as u32,
                (&raw const ctx.caption_colorref).cast(),
                size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR as u32,
                (&raw const ctx.text_colorref).cast(),
                size_of::<u32>() as u32,
            );
        }
    }
    1
}

/// Apply DWM dark/light mode and Windows 11 caption colors across all visible top-level windows
/// owned by the current Zaly process.
pub(super) fn sync_all_process_windows(is_dark: bool, caption_rgb: u32, text_rgb: u32) {
    let ctx = ThemeSyncCtx {
        // SAFETY: `GetCurrentProcessId` is always safe to call.
        pid: unsafe { GetCurrentProcessId() },
        dark_flag: i32::from(is_dark),
        caption_colorref: rgb_to_colorref(caption_rgb),
        text_colorref: rgb_to_colorref(text_rgb),
    };
    // SAFETY: `EnumWindows` executes synchronously before `ctx` drops.
    unsafe {
        EnumWindows(
            Some(apply_theme_to_hwnd),
            (&raw const ctx as usize) as LPARAM,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_restore_ws_caption_guards_popup_child_toolwindow_borderless_and_fullscreen() {
        const WS_VISIBLE_BIT: u32 = 0x1000_0000;
        const WS_BORDER_BIT: u32 = 0x0080_0000;

        assert!(should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_THICKFRAME,
            0,
            false
        ));
        assert!(should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_THICKFRAME | WS_BORDER_BIT,
            0,
            false
        ));
        assert!(!should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_THICKFRAME,
            WS_EX_TOOLWINDOW,
            false
        ));
        assert!(!should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_THICKFRAME | WS_CAPTION,
            0,
            false
        ));
        assert!(!should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_THICKFRAME,
            0,
            true
        ));
        assert!(!should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_POPUP | WS_THICKFRAME,
            0,
            false
        ));
        assert!(!should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_CHILD | WS_THICKFRAME,
            0,
            false
        ));
        assert!(!should_restore_ws_caption(WS_VISIBLE_BIT, 0, false));

        let monitor = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let full_win = monitor;
        assert!(is_unmaximized_fullscreen_bounds(
            WS_VISIBLE_BIT | WS_THICKFRAME,
            &full_win,
            &monitor
        ));
        assert!(!is_unmaximized_fullscreen_bounds(
            WS_VISIBLE_BIT | WS_THICKFRAME | WS_MAXIMIZE,
            &full_win,
            &monitor
        ));
        assert!(should_restore_ws_caption(
            WS_VISIBLE_BIT | WS_THICKFRAME | WS_MAXIMIZE,
            0,
            is_unmaximized_fullscreen_bounds(
                WS_VISIBLE_BIT | WS_THICKFRAME | WS_MAXIMIZE,
                &full_win,
                &monitor
            )
        ));
    }
}
