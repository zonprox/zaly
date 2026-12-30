//! Windows taskbar unread count overlay badge via COM `ITaskbarList3::SetOverlayIcon`.
//!
//! Renders a crisp 32×32 circular/pill badge `HICON` displaying the unread count (`1..99`, `99+`)
//! and applies it as the taskbar button overlay on the main visible Zaly window.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows_sys::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, EnumWindows, GW_OWNER, GetWindow, GetWindowThreadProcessId,
    HICON, ICONINFO, IsWindowVisible,
};
use windows_sys::core::{BOOL, GUID, HRESULT, PCWSTR};

use super::POLL;
use crate::tray::windows::render_crisp_badge_rgba;
use crate::tray::{format_badge_for_size, rgba_to_premultiplied_bgra};

/// `CLSID_TaskbarList` (`{56FDF344-FD6D-11d0-958A-006097C9A090}`).
const CLSID_TASKBAR_LIST: GUID = GUID::from_u128(0x56fd_f344_fd6d_11d0_958a_0060_97c9_a090);
/// `IID_ITaskbarList3` (`{EA1AFB91-9E28-4B86-90E9-9E9F8A5EEFAF}`).
const IID_ITASKBARLIST3: GUID = GUID::from_u128(0xea1a_fb91_9e28_4b86_90e9_9e9f_8a5e_efaf);

const OVERLAY_ICON_SIZE: usize = 32;

/// Minimal COM vtable prefix for `ITaskbarList3` matching Microsoft's `ShObjIdl_core.h`.
#[repr(C)]
struct ITaskbarList3Vtbl {
    _query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    _add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    hr_init: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    _add_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
    _delete_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
    _activate_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
    _set_active_alt: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
    _mark_fullscreen_window: unsafe extern "system" fn(*mut c_void, HWND, BOOL) -> HRESULT,
    _set_progress_value: unsafe extern "system" fn(*mut c_void, HWND, u64, u64) -> HRESULT,
    _set_progress_state: unsafe extern "system" fn(*mut c_void, HWND, i32) -> HRESULT,
    _register_tab: unsafe extern "system" fn(*mut c_void, HWND, HWND) -> HRESULT,
    _unregister_tab: unsafe extern "system" fn(*mut c_void, HWND) -> HRESULT,
    _set_tab_order: unsafe extern "system" fn(*mut c_void, HWND, HWND) -> HRESULT,
    _set_tab_active: unsafe extern "system" fn(*mut c_void, HWND, HWND, u32) -> HRESULT,
    _thumb_bar_add_buttons:
        unsafe extern "system" fn(*mut c_void, HWND, u32, *const c_void) -> HRESULT,
    _thumb_bar_update_buttons:
        unsafe extern "system" fn(*mut c_void, HWND, u32, *const c_void) -> HRESULT,
    _thumb_bar_set_image_list: unsafe extern "system" fn(*mut c_void, HWND, *mut c_void) -> HRESULT,
    set_overlay_icon: unsafe extern "system" fn(*mut c_void, HWND, HICON, PCWSTR) -> HRESULT,
}

#[repr(C)]
struct ITaskbarList3 {
    vtbl: *const ITaskbarList3Vtbl,
}

pub fn start(unread: Arc<AtomicI64>) {
    let _ = std::thread::Builder::new()
        .name("taskbar-badge".into())
        .spawn(move || publisher_loop(unread));
}

fn publisher_loop(unread: Arc<AtomicI64>) {
    // SAFETY: Initialize single-threaded COM apartment dedicated to this background thread.
    let com_hr = unsafe { CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    let com_inited = com_hr >= 0;

    let mut raw_ptr: *mut c_void = ptr::null_mut();
    // SAFETY: `CLSID_TASKBAR_LIST` and `IID_ITASKBARLIST3` match Windows Shell `ITaskbarList3`.
    let created = unsafe {
        CoCreateInstance(
            &CLSID_TASKBAR_LIST,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_ITASKBARLIST3,
            &mut raw_ptr,
        )
    };
    if created < 0 || raw_ptr.is_null() {
        if com_inited {
            // SAFETY: Paired with `CoInitializeEx` on this same thread.
            unsafe { CoUninitialize() };
        }
        return;
    }

    let taskbar = raw_ptr as *mut ITaskbarList3;
    // SAFETY: `taskbar` is a non-null COM object returned by `CoCreateInstance` for `IID_ITASKBARLIST3`.
    let init_hr = unsafe { ((*(*taskbar).vtbl).hr_init)(raw_ptr) };
    if init_hr < 0 {
        // SAFETY: Release COM interface before exiting thread.
        unsafe {
            ((*(*taskbar).vtbl).release)(raw_ptr);
            if com_inited {
                CoUninitialize();
            }
        }
        return;
    }

    let mut last_count: Option<i64> = None;
    let mut last_hwnd: isize = 0;
    let mut current_hicon: HICON = ptr::null_mut();

    loop {
        let count = unread.load(Ordering::SeqCst).max(0);
        let hwnd = find_main_visible_hwnd();
        let hwnd_raw = hwnd as isize;
        if hwnd_raw != 0 && (last_count != Some(count) || last_hwnd != hwnd_raw) {
            // SAFETY: `current_hicon` is destroyed and replaced strictly on this owning thread.
            unsafe {
                if !current_hicon.is_null() {
                    DestroyIcon(current_hicon);
                    current_hicon = ptr::null_mut();
                }
                if count > 0 {
                    let lbl = format_badge_for_size(count, OVERLAY_ICON_SIZE);
                    let hicon = create_badge_overlay_hicon(&lbl);
                    if !hicon.is_null() {
                        let desc = wide_nul(&format!("{lbl} unread"));
                        let _ = ((*(*taskbar).vtbl).set_overlay_icon)(
                            raw_ptr,
                            hwnd,
                            hicon,
                            desc.as_ptr(),
                        );
                        current_hicon = hicon;
                    }
                } else {
                    let _ = ((*(*taskbar).vtbl).set_overlay_icon)(
                        raw_ptr,
                        hwnd,
                        ptr::null_mut(),
                        ptr::null(),
                    );
                }
            }
            last_count = Some(count);
            last_hwnd = hwnd_raw;
        }
        std::thread::sleep(POLL);
    }
}

struct EnumCtx {
    pid: u32,
    found: HWND,
}

unsafe extern "system" fn enum_windows_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to the stack-local `EnumCtx` owned by `find_main_visible_hwnd`.
    let ctx = unsafe { &mut *(lparam as *mut EnumCtx) };
    let mut win_pid: u32 = 0;
    // SAFETY: `GetWindowThreadProcessId`, `IsWindowVisible`, and `GetWindow` accept any valid `HWND`.
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut win_pid);
        if win_pid == ctx.pid && IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
            ctx.found = hwnd;
            return 0;
        }
    }
    1
}

fn find_main_visible_hwnd() -> HWND {
    // SAFETY: `GetCurrentProcessId` and `EnumWindows` execute synchronously with valid stack pointer.
    unsafe {
        let mut ctx = EnumCtx {
            pid: GetCurrentProcessId(),
            found: ptr::null_mut(),
        };
        EnumWindows(Some(enum_windows_cb), (&mut ctx as *mut EnumCtx) as LPARAM);
        ctx.found
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// # Safety
/// Must be called on a thread with valid GDI access; caller owns the returned `HICON`
/// and must destroy it with `DestroyIcon`.
unsafe fn create_badge_overlay_hicon(label: &str) -> HICON {
    let rgba = render_crisp_badge_rgba(label, OVERLAY_ICON_SIZE);
    let bgra = rgba_to_premultiplied_bgra(&rgba);
    // SAFETY: All Win32 GDI handles are null-checked and freed before returning.
    unsafe {
        let mut bmi: BITMAPINFO = core::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: OVERLAY_ICON_SIZE as i32,
            biHeight: -(OVERLAY_ICON_SIZE as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: bgra.len() as u32,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        let mut bits: *mut c_void = ptr::null_mut();
        let hbm_color = CreateDIBSection(
            ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            ptr::null_mut(),
            0,
        );
        if hbm_color.is_null() || bits.is_null() {
            if !hbm_color.is_null() {
                DeleteObject(hbm_color);
            }
            return ptr::null_mut();
        }
        ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());

        let mask_bytes = vec![0u8; (OVERLAY_ICON_SIZE * OVERLAY_ICON_SIZE).div_ceil(8)];
        let hbm_mask = CreateBitmap(
            OVERLAY_ICON_SIZE as i32,
            OVERLAY_ICON_SIZE as i32,
            1,
            1,
            mask_bytes.as_ptr() as *const c_void,
        );
        if hbm_mask.is_null() {
            DeleteObject(hbm_color);
            return ptr::null_mut();
        }

        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = CreateIconIndirect(&info);
        DeleteObject(hbm_mask);
        DeleteObject(hbm_color);
        hicon
    }
}
