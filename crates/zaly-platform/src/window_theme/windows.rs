//! Windows 10/11 DWM native titlebar synchronization (`DWMWA_USE_IMMERSIVE_DARK_MODE`,
//! `DWMWA_CAPTION_COLOR`, `DWMWA_TEXT_COLOR`).

#![allow(unsafe_code)]

use std::mem::size_of;

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId, IsWindowVisible,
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
