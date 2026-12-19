//! Windows active-monitor screenshot capture using Win32 GDI with strict Windows 11 `GetDIBits`
//! contract compliance (unselected HBITMAP, top-down negative `biHeight`, explicit `BI_RGB`,
//! forced opaque alpha, and per-monitor DPI scale).

#![allow(unsafe_code)]

use std::mem::{size_of, zeroed};
use std::ptr;

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, GetMonitorInfoW, HBITMAP, HDC,
    HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, ReleaseDC, SRCCOPY,
    SelectObject,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
use zalo_domain::model::CapturedMonitor;

use super::MonitorHint;

struct ScreenDcGuard(HDC);
impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the screen DC acquired from `GetDC(null)`.
            unsafe {
                ReleaseDC(ptr::null_mut(), self.0);
            }
        }
    }
}

struct MemDcGuard(HDC);
impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Deletes memory DC created with `CreateCompatibleDC`.
            unsafe {
                DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);
impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Deletes bitmap after it has been deselected from any DC.
            unsafe {
                DeleteObject(self.0 as HGDIOBJ);
            }
        }
    }
}

fn monitor_scale_factor(hmon: HMONITOR, hint: Option<MonitorHint>) -> f32 {
    let mut dpi_x: u32 = 96;
    let mut dpi_y: u32 = 96;
    // SAFETY: `GetDpiForMonitor` accepts a valid `HMONITOR` and stack output pointers.
    let hr = unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    if hr == 0 && dpi_x >= 48 {
        return (dpi_x as f32 / 96.0).clamp(0.5, 4.0);
    }
    hint.map(|h| h.scale_factor)
        .filter(|s| s.is_finite() && *s > 0.25)
        .unwrap_or(1.0)
}

pub(super) fn capture_active_monitor(hint: Option<MonitorHint>) -> Result<CapturedMonitor, String> {
    let mut pt = POINT { x: 0, y: 0 };
    // SAFETY: `GetCursorPos` writes into valid stack `POINT`.
    let has_cursor = unsafe { GetCursorPos(&mut pt) } != 0;
    if !has_cursor && let Some(h) = hint {
        pt.x = h.origin_x + (h.width_logical as i32 / 2);
        pt.y = h.origin_y + (h.height_logical as i32 / 2);
    }

    // SAFETY: `MonitorFromPoint` always returns a valid monitor handle with `MONITOR_DEFAULTTONEAREST`.
    let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    if hmon.is_null() {
        return Err("MonitorFromPoint returned null".to_string());
    }

    let mut minfo: MONITORINFO = unsafe { zeroed() };
    minfo.cbSize = size_of::<MONITORINFO>() as u32;
    // SAFETY: `minfo.cbSize` is initialized before calling `GetMonitorInfoW`.
    if unsafe { GetMonitorInfoW(hmon, &mut minfo) } == 0 {
        return Err("GetMonitorInfoW failed".to_string());
    }

    let left = minfo.rcMonitor.left;
    let top = minfo.rcMonitor.top;
    let width = (minfo.rcMonitor.right - left).max(0) as u32;
    let height = (minfo.rcMonitor.bottom - top).max(0) as u32;
    if width == 0 || height == 0 {
        return Err("active monitor reported zero bounds".to_string());
    }
    let scale = monitor_scale_factor(hmon, hint);

    // SAFETY: All Win32 GDI handles are checked for null and released deterministically via RAII guards.
    let screen_dc = ScreenDcGuard(unsafe { GetDC(ptr::null_mut()) });
    if screen_dc.0.is_null() {
        return Err("GetDC(NULL) failed".to_string());
    }
    let mem_dc = MemDcGuard(unsafe { CreateCompatibleDC(screen_dc.0) });
    if mem_dc.0.is_null() {
        return Err("CreateCompatibleDC failed".to_string());
    }
    let hbmp =
        BitmapGuard(unsafe { CreateCompatibleBitmap(screen_dc.0, width as i32, height as i32) });
    if hbmp.0.is_null() {
        return Err("CreateCompatibleBitmap failed".to_string());
    }

    let old_obj = unsafe { SelectObject(mem_dc.0, hbmp.0 as HGDIOBJ) };
    if old_obj.is_null() {
        return Err("SelectObject(bitmap) failed".to_string());
    }

    let blt_ok = unsafe {
        BitBlt(
            mem_dc.0,
            0,
            0,
            width as i32,
            height as i32,
            screen_dc.0,
            left,
            top,
            SRCCOPY,
        )
    } != 0;

    // Win32 GDI contract: the HBITMAP MUST NOT be selected into any DC during `GetDIBits`.
    unsafe {
        SelectObject(mem_dc.0, old_obj);
    }
    if !blt_ok {
        return Err("BitBlt failed on active monitor".to_string());
    }

    let mut bmi: BITMAPINFO = unsafe { zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: width as i32,
        biHeight: -(height as i32), // Top-down DIB matching RGBA scanline order
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        biSizeImage: 0,
        biXPelsPerMeter: 0,
        biYPelsPerMeter: 0,
        biClrUsed: 0,
        biClrImportant: 0,
    };

    let byte_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "monitor pixel buffer overflow".to_string())?;
    let mut buf = vec![0u8; byte_len];

    // SAFETY: `hbmp` is unselected, `bmi.bmiHeader.biSize` is exact, and `buf` holds `width * height * 4` bytes.
    let lines = unsafe {
        GetDIBits(
            mem_dc.0,
            hbmp.0,
            0,
            height,
            buf.as_mut_ptr().cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return Err("GetDIBits returned 0 scanlines".to_string());
    }

    // Convert BGRA -> RGBA and force opaque alpha = 255.
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }

    Ok(CapturedMonitor {
        display_index: hint.map(|h| h.display_index).unwrap_or(0),
        origin_x: left,
        origin_y: top,
        width_px: width,
        height_px: height,
        scale_factor: scale,
        rgba: buf,
    })
}
