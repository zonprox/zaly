//! Windows system tray via Win32 `Shell_NotifyIconW`.

#![allow(unsafe_code)]

use std::ptr;
use std::sync::Arc;

use tracing::warn;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
    DeleteObject,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyMenu, DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW,
    HICON, HWND_MESSAGE, ICONINFO, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage,
    RegisterClassW, SetForegroundWindow, SetTimer, SetWindowLongPtrW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, TranslateMessage, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP, WM_TIMER, WM_USER, WNDCLASSW,
};
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::t;

use super::{
    ORDERING, TRAY_ICON_SIZE, TrayEventSink, TrayState, badge_label, bake_badge, base_icon_rgba,
    rgba_to_premultiplied_bgra, tray_icon_size_for_scale, unix_ms, window_title,
};

const WM_TRAYICON: u32 = WM_USER + 1;
const TRAY_UID: u32 = 1;
const TIMER_SYNC_ID: usize = 1;
const CMD_SHOW_MAIN: usize = 1001;
const CMD_SETTINGS: usize = 1002;
const CMD_QUIT: usize = 1003;

struct Win32TrayCtx {
    state: Arc<TrayState>,
    emit: TrayEventSink,
}

impl Win32TrayCtx {
    fn send_event(&self, event: SystemEvent) {
        if self.state.menu_event_is_echo(unix_ms()) {
            return;
        }
        (self.emit)(event);
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn write_tip(dst: &mut [u16; 128], text: &str) {
    dst.fill(0);
    for (i, u) in text.encode_utf16().take(127).enumerate() {
        dst[i] = u;
    }
}

/// # Safety
/// Must be called on a thread with valid GDI access; `base_rgba` must have length
/// `icon_size * icon_size * 4`.
unsafe fn create_hicon_32(base_rgba: &[u8], icon_size: usize, unread: i64) -> HICON {
    let mut rgba = base_rgba.to_vec();
    let lbl = badge_label(unread);
    if !lbl.is_empty() {
        bake_badge(&mut rgba, icon_size, &lbl);
    }
    let bgra = rgba_to_premultiplied_bgra(&rgba);

    // SAFETY: All Win32 GDI handles (`CreateDIBSection`, `CreateBitmap`, `CreateIconIndirect`)
    // are checked for null and released before returning.
    unsafe {
        let mut bmi: BITMAPINFO = core::mem::zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: icon_size as i32,
            biHeight: -(icon_size as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: bgra.len() as u32,
            ..Default::default()
        };

        let mut bits: *mut core::ffi::c_void = ptr::null_mut();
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

        let mask_bytes = vec![0u8; (icon_size * icon_size).div_ceil(8)];
        let hbm_mask = CreateBitmap(
            icon_size as i32,
            icon_size as i32,
            1,
            1,
            mask_bytes.as_ptr() as *const core::ffi::c_void,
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

/// # Safety
/// `hwnd` must be a valid window handle owned by the calling Win32 tray thread.
unsafe fn show_context_menu(hwnd: HWND, ctx: &Win32TrayCtx) {
    let lang = ctx.state.lang();

    // SAFETY: Win32 popup menu handles are created, displayed synchronously, and destroyed on the
    // owning message-loop thread.
    let cmd = unsafe {
        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            return;
        }
        let lbl_open = wide_nul(t(lang, "Mở Zaly", "Open Zaly"));
        let lbl_settings = wide_nul(t(lang, "Cài đặt", "Settings"));
        let lbl_quit = wide_nul(t(lang, "Thoát", "Quit"));

        AppendMenuW(hmenu, MF_STRING, CMD_SHOW_MAIN, lbl_open.as_ptr());
        AppendMenuW(hmenu, MF_STRING, CMD_SETTINGS, lbl_settings.as_ptr());
        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(hmenu, MF_STRING, CMD_QUIT, lbl_quit.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        ) as usize;
        DestroyMenu(hmenu);
        PostMessageW(hwnd, 0, 0, 0);
        cmd
    };

    match cmd {
        CMD_SHOW_MAIN => ctx.send_event(SystemEvent::ShowMainWindow),
        CMD_SETTINGS => ctx.send_event(SystemEvent::OpenSettings),
        CMD_QUIT => {
            ctx.state.mark_quitting();
            ctx.send_event(SystemEvent::QuitApp);
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(350));
                std::process::exit(0);
            });
        }
        _ => {}
    }
}

/// # Safety
/// Invoked by Win32 `DispatchMessageW` on the tray window's owning thread.
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            // SAFETY: `GWLP_USERDATA` holds the `Win32TrayCtx` pointer until the loop exits
            // and destroys the box after `GetMessageW` finishes.
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Win32TrayCtx };
            if !ptr.is_null() {
                let ctx = unsafe { &*ptr };
                let ev = (lparam as u32) & 0xffff;
                if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                    ctx.send_event(SystemEvent::ToggleMainWindow);
                } else if ev == WM_RBUTTONUP {
                    unsafe { show_context_menu(hwnd, ctx) };
                }
            }
            0
        }
        WM_DESTROY => {
            // SAFETY: Standard Win32 shutdown notification for the hidden message window.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: Unhandled messages are forwarded to Win32 `DefWindowProcW`.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn install(state: Arc<TrayState>, emit: TrayEventSink) {
    // SAFETY: `GetDpiForSystem` takes no pointers and returns the system DPI (96 at 100%).
    let dpi = unsafe { GetDpiForSystem() };
    let scale = if dpi > 0 { dpi as f64 / 96.0 } else { 1.0 };
    let icon_size = tray_icon_size_for_scale(scale).max(TRAY_ICON_SIZE);
    let Some((base_rgba, icon_size)) = base_icon_rgba(icon_size) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("zaly-win32-tray".into())
        .spawn(move || {
            let ctx_ptr = Box::into_raw(Box::new(Win32TrayCtx {
                state: Arc::clone(&state),
                emit,
            }));

            // SAFETY: Window class registration, hidden message window creation, icon updates,
            // and message dispatch all execute exclusively on this dedicated Win32 thread.
            unsafe {
                let hinst = GetModuleHandleW(ptr::null());
                let class_name = wide_nul("ZalyTrayMessageWindow");
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wnd_proc),
                    hInstance: hinst,
                    lpszClassName: class_name.as_ptr(),
                    ..Default::default()
                };
                RegisterClassW(&wc);

                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    class_name.as_ptr(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    ptr::null_mut(),
                    hinst,
                    ptr::null(),
                );
                if hwnd.is_null() {
                    drop(Box::from_raw(ctx_ptr));
                    warn!("[shell] failed to create hidden Win32 tray window");
                    return;
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ctx_ptr as isize);

                let mut current_unread = state.unread_total();
                let mut current_icon = create_hicon_32(&base_rgba, icon_size, current_unread);
                let mut nid: NOTIFYICONDATAW = core::mem::zeroed();
                nid.cbSize = core::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = TRAY_UID;
                nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.uCallbackMessage = WM_TRAYICON;
                nid.hIcon = current_icon;
                write_tip(&mut nid.szTip, &window_title(current_unread));

                if Shell_NotifyIconW(NIM_ADD, &nid) == 0 {
                    if !current_icon.is_null() {
                        DestroyIcon(current_icon);
                    }
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ctx_ptr));
                    warn!("[shell] failed to register Win32 Shell_NotifyIconW");
                    return;
                }

                state.badge_dirty.store(false, ORDERING);
                state.alive.store(true, ORDERING);
                state.note_installed();
                SetTimer(hwnd, TIMER_SYNC_ID, 350, None);

                let mut msg: MSG = core::mem::zeroed();
                while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                    if msg.message == WM_TIMER && msg.wParam == TIMER_SYNC_ID {
                        if state.is_quitting() {
                            break;
                        }
                        let badge_dirty = state.badge_dirty.swap(false, ORDERING);
                        let _ = state.menu_dirty.swap(false, ORDERING);
                        if badge_dirty {
                            let next_unread = state.unread_total();
                            if next_unread != current_unread {
                                current_unread = next_unread;
                                let next_icon =
                                    create_hicon_32(&base_rgba, icon_size, current_unread);
                                if !next_icon.is_null() {
                                    let prev_icon = current_icon;
                                    current_icon = next_icon;
                                    nid.hIcon = current_icon;
                                    write_tip(&mut nid.szTip, &window_title(current_unread));
                                    Shell_NotifyIconW(NIM_MODIFY, &nid);
                                    if !prev_icon.is_null() {
                                        DestroyIcon(prev_icon);
                                    }
                                }
                            }
                        }
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                state.alive.store(false, ORDERING);
                Shell_NotifyIconW(NIM_DELETE, &nid);
                if !current_icon.is_null() {
                    DestroyIcon(current_icon);
                }
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(ctx_ptr));
            }
        });
}
