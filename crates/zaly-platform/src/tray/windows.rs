//! Windows system tray via Win32 `Shell_NotifyIconW`.

#![allow(unsafe_code)]

use std::ptr;
use std::sync::Arc;

use tracing::warn;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateBitmap,
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, FF_SWISS, FIXED, FW_BOLD, GDI_ERROR, GGO_GRAY8_BITMAP,
    GLYPHMETRICS, GetGlyphOutlineW, HDC, HFONT, HGDIOBJ, MAT2, OUT_DEFAULT_PRECIS, SelectObject,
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
    HICON, HWND_MESSAGE, ICONINFO, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
    MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, TranslateMessage, WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_RBUTTONUP,
    WM_TIMER, WM_USER, WNDCLASSW,
};
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::t;
use zalo_domain::model::auth::MAX_MULTI_ACCOUNTS;

use super::{
    BadgePillGeometry, ORDERING, TRAY_ICON_SIZE, TrayEventSink, TrayState, base_icon_rgba,
    blend_pixel, compute_badge_pill_geometry, format_badge_for_size, paint_badge_pill_sdf,
    rgba_to_premultiplied_bgra, tray_display_title, tray_icon_size_for_scale, unix_ms,
    win32_tray_uid,
};

const WM_TRAYICON: u32 = WM_USER + 1;
const TIMER_SYNC_ID: usize = 1;
const CMD_SHOW_MAIN: usize = 1001;
const CMD_SETTINGS: usize = 1002;
const CMD_QUIT: usize = 1003;
const CMD_ADD_ACCOUNT: usize = 1004;
const CMD_ACCOUNT_BASE: usize = 2000;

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

const IDENTITY_MAT2: MAT2 = MAT2 {
    eM11: FIXED { fract: 0, value: 1 },
    eM12: FIXED { fract: 0, value: 0 },
    eM21: FIXED { fract: 0, value: 0 },
    eM22: FIXED { fract: 0, value: 1 },
};

struct GdiFontDc {
    hdc: HDC,
    hfont: HFONT,
    old_obj: HGDIOBJ,
}

impl GdiFontDc {
    /// # Safety
    /// Caller must run on a thread with Win32 GDI access.
    unsafe fn new_segoe_ui_bold(font_px: i32) -> Option<Self> {
        // SAFETY: `CreateCompatibleDC(null)` creates a memory DC compatible with the screen;
        // paired with `DeleteDC` on error or in `Drop`.
        let hdc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
        if hdc.is_null() {
            return None;
        }
        let face = wide_nul("Segoe UI");
        // SAFETY: `CreateFontW` receives valid NUL-terminated UTF-16 face name `"Segoe UI"` and
        // standard Win32 font constants; paired with `DeleteObject` in `Drop`.
        let hfont = unsafe {
            CreateFontW(
                -font_px.max(6),
                0,
                0,
                0,
                FW_BOLD as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                ANTIALIASED_QUALITY as u32,
                (DEFAULT_PITCH | FF_SWISS) as u32,
                face.as_ptr(),
            )
        };
        if hfont.is_null() {
            // SAFETY: `hdc` was created above and `hfont` failed before `GdiFontDc` construction.
            unsafe {
                let _ = DeleteDC(hdc);
            }
            return None;
        }
        // SAFETY: `hdc` and `hfont` are valid non-null GDI handles; `old_obj` is restored in `Drop`.
        let old_obj = unsafe { SelectObject(hdc, hfont as HGDIOBJ) };
        Some(Self {
            hdc,
            hfont,
            old_obj,
        })
    }
}

impl Drop for GdiFontDc {
    fn drop(&mut self) {
        // SAFETY: Restores the previous font object before deleting `hfont` and `hdc`, pairing
        // every `CreateCompatibleDC` / `CreateFontW` / `SelectObject` on all exit paths.
        unsafe {
            if !self.old_obj.is_null() && self.old_obj as isize != -1 {
                let _ = SelectObject(self.hdc, self.old_obj);
            }
            let _ = DeleteObject(self.hfont as HGDIOBJ);
            let _ = DeleteDC(self.hdc);
        }
    }
}

struct RasterizedGlyph {
    left: i32,
    top: i32,
    width: usize,
    height: usize,
    stride: usize,
    gray: Vec<u8>,
}

/// # Safety
/// Must be called on a thread with valid Win32 GDI access.
unsafe fn rasterize_label_with_gdi(
    label: &str,
    font_px: i32,
) -> Option<(Vec<RasterizedGlyph>, i32, i32, i32, i32)> {
    let dc = unsafe { GdiFontDc::new_segoe_ui_bold(font_px) }?;
    let mut glyphs = Vec::with_capacity(label.chars().count());
    let mut pen_x: i32 = 0;
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;

    for ch in label.chars() {
        let mut gm: GLYPHMETRICS = unsafe { core::mem::zeroed() };
        // SAFETY: `dc.hdc` has `Segoe UI` bold selected and `gm` / `IDENTITY_MAT2` are valid stack structs.
        let needed = unsafe {
            GetGlyphOutlineW(
                dc.hdc,
                ch as u32,
                GGO_GRAY8_BITMAP,
                &mut gm,
                0,
                ptr::null_mut(),
                &IDENTITY_MAT2,
            )
        };
        if needed == GDI_ERROR as u32 {
            return None;
        }
        let width = gm.gmBlackBoxX as usize;
        let height = gm.gmBlackBoxY as usize;
        let stride = (width + 3) & !3;
        let mut buf = vec![0u8; needed as usize];
        if needed > 0 {
            // SAFETY: `buf` has exact byte capacity `needed` returned by `GetGlyphOutlineW`.
            let written = unsafe {
                GetGlyphOutlineW(
                    dc.hdc,
                    ch as u32,
                    GGO_GRAY8_BITMAP,
                    &mut gm,
                    needed,
                    buf.as_mut_ptr() as *mut core::ffi::c_void,
                    &IDENTITY_MAT2,
                )
            };
            if written == GDI_ERROR as u32 || buf.len() < stride.saturating_mul(height) {
                return None;
            }
        }
        let left = pen_x + gm.gmptGlyphOrigin.x;
        let top = -gm.gmptGlyphOrigin.y;
        if width > 0 && height > 0 {
            min_x = min_x.min(left);
            max_x = max_x.max(left + width as i32);
            min_y = min_y.min(top);
            max_y = max_y.max(top + height as i32);
        }
        glyphs.push(RasterizedGlyph {
            left,
            top,
            width,
            height,
            stride,
            gray: buf,
        });
        pen_x += gm.gmCellIncX as i32;
    }

    if min_x >= max_x || min_y >= max_y {
        return None;
    }
    Some((glyphs, min_x, max_x, min_y, max_y))
}

fn try_composite_gdi_glyphs(
    rgba: &mut [u8],
    size: usize,
    geom: &BadgePillGeometry,
    label: &str,
) -> bool {
    let char_count = label.chars().count();
    let base_ratio = match char_count {
        0 | 1 => 1.46,
        2 => 1.28,
        _ => 1.06,
    };
    let mut font_px = (geom.radius * base_ratio).round().clamp(7.0, 48.0) as i32;
    let max_inner_w = (2.0 * (geom.radius + geom.half_span - 1.1)).max(4.0);
    let max_inner_h = (2.0 * (geom.radius - 0.9)).max(4.0);

    // SAFETY: Runs on the Win32 UI/tray/taskbar thread with valid GDI access.
    let mut layout = unsafe { rasterize_label_with_gdi(label, font_px) };
    if let Some((_, min_x, max_x, min_y, max_y)) = layout {
        let gw = (max_x - min_x) as f32;
        let gh = (max_y - min_y) as f32;
        if gw > max_inner_w || gh > max_inner_h {
            let shrink = (max_inner_w / gw).min(max_inner_h / gh).clamp(0.45, 0.95);
            font_px = ((font_px as f32 * shrink).floor() as i32).max(6);
            // SAFETY: Retry once with tightened font pixel height so `"99+"` / `"9+"` never touches the rim.
            if let Some(refit) = unsafe { rasterize_label_with_gdi(label, font_px) } {
                layout = Some(refit);
            }
        }
    }

    let Some((glyphs, min_x, max_x, min_y, max_y)) = layout else {
        return false;
    };

    let offset_x = (geom.cx - (min_x + max_x) as f32 * 0.5).round() as i32;
    let offset_y = (geom.cy - (min_y + max_y) as f32 * 0.5).round() as i32;

    for g in &glyphs {
        for gy in 0..g.height {
            for gx in 0..g.width {
                let gray = g.gray[gy * g.stride + gx];
                if gray == 0 {
                    continue;
                }
                let alpha = ((gray.min(64) as u32 * 255 + 32) / 64).min(255) as u8;
                let px = offset_x + g.left + gx as i32;
                let py = offset_y + g.top + gy as i32;
                if px >= 0 && py >= 0 {
                    blend_pixel(rgba, size, px as usize, py as usize, [255, 255, 255, alpha]);
                }
            }
        }
    }
    true
}

fn fallback_digit_bitmap(ch: char) -> Option<[u8; 5]> {
    #[rustfmt::skip]
    const TABLE: [(char, [u8; 5]); 11] = [
        ('0', [0b111, 0b101, 0b101, 0b101, 0b111]),
        ('1', [0b010, 0b110, 0b010, 0b010, 0b111]),
        ('2', [0b111, 0b001, 0b111, 0b100, 0b111]),
        ('3', [0b111, 0b001, 0b111, 0b001, 0b111]),
        ('4', [0b101, 0b101, 0b111, 0b001, 0b001]),
        ('5', [0b111, 0b100, 0b111, 0b001, 0b111]),
        ('6', [0b111, 0b100, 0b111, 0b101, 0b111]),
        ('7', [0b111, 0b001, 0b010, 0b010, 0b010]),
        ('8', [0b111, 0b101, 0b111, 0b101, 0b111]),
        ('9', [0b111, 0b101, 0b111, 0b001, 0b111]),
        ('+', [0b000, 0b010, 0b111, 0b010, 0b000]),
    ];
    TABLE.iter().find(|(c, _)| *c == ch).map(|(_, g)| *g)
}

fn composite_fallback_glyphs(rgba: &mut [u8], size: usize, geom: &BadgePillGeometry, label: &str) {
    let chars: Vec<char> = label.chars().take(3).collect();
    if chars.is_empty() {
        return;
    }
    let inner_w = (2.0 * (geom.radius + geom.half_span - 1.2)).max(4.0);
    let inner_h = (2.0 * (geom.radius - 1.2)).max(4.0);
    let raw_cols = chars.len() * 3 + chars.len().saturating_sub(1);
    let scale = (inner_w / raw_cols as f32)
        .min(inner_h / 5.0)
        .clamp(1.0, 6.0);
    let total_w = raw_cols as f32 * scale;
    let total_h = 5.0 * scale;
    let ox0 = geom.cx - total_w * 0.5;
    let oy0 = geom.cy - total_h * 0.5;

    for (ci, ch) in chars.iter().enumerate() {
        let Some(rows) = fallback_digit_bitmap(*ch) else {
            continue;
        };
        let gx0 = ox0 + (ci * 4) as f32 * scale;
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..3 {
                if (bits & (1 << (2 - rx))) == 0 {
                    continue;
                }
                let rx0 = gx0 + rx as f32 * scale;
                let ry0 = oy0 + ry as f32 * scale;
                let x_start = (rx0.floor() as i32).max(0) as usize;
                let x_end = ((rx0 + scale).ceil() as usize).min(size);
                let y_start = (ry0.floor() as i32).max(0) as usize;
                let y_end = ((ry0 + scale).ceil() as usize).min(size);
                for py in y_start..y_end {
                    for px in x_start..x_end {
                        let cov_x = ((px as f32 + 1.0).min(rx0 + scale) - (px as f32).max(rx0))
                            .clamp(0.0, 1.0);
                        let cov_y = ((py as f32 + 1.0).min(ry0 + scale) - (py as f32).max(ry0))
                            .clamp(0.0, 1.0);
                        let alpha = (cov_x * cov_y * 255.0).round() as u8;
                        if alpha > 0 {
                            blend_pixel(rgba, size, px, py, [255, 255, 255, alpha]);
                        }
                    }
                }
            }
        }
    }
}

/// Composite a crisp size-aware badge (`#FF3B30` pill SDF + 1px contrast rim + Win32 GDI
/// `"Segoe UI"` bold `GetGlyphOutlineW` antialiased digits with fallback) onto `rgba`.
pub(crate) fn bake_crisp_badge_win32(rgba: &mut [u8], size: usize, label: &str, corner: bool) {
    if label.is_empty() || size == 0 || rgba.len() < size * size * 4 {
        return;
    }
    let geom = compute_badge_pill_geometry(size, label.chars().count(), corner);
    paint_badge_pill_sdf(rgba, size, &geom);
    if !try_composite_gdi_glyphs(rgba, size, &geom, label) {
        composite_fallback_glyphs(rgba, size, &geom, label);
    }
}

/// Render a standalone crisp badge icon (`size x size` RGBA8) for the Windows taskbar overlay.
pub(crate) fn render_crisp_badge_rgba(label: &str, size: usize) -> Vec<u8> {
    let mut rgba = vec![0u8; size * size * 4];
    bake_crisp_badge_win32(&mut rgba, size, label, false);
    rgba
}

/// # Safety
/// Must be called on a thread with valid GDI access; `base_rgba` must have length
/// `icon_size * icon_size * 4`.
unsafe fn create_hicon_32(base_rgba: &[u8], icon_size: usize, unread: i64) -> HICON {
    let mut rgba = base_rgba.to_vec();
    let lbl = format_badge_for_size(unread, icon_size);
    if !lbl.is_empty() {
        bake_crisp_badge_win32(&mut rgba, icon_size, &lbl, true);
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
    let accounts = ctx.state.accounts();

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

        let sub_menu = CreatePopupMenu();
        if !sub_menu.is_null() {
            let mut has_items = false;
            for (idx, acct) in accounts.iter().enumerate() {
                let flags = MF_STRING
                    | if acct.is_current {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                let text = if acct.is_running && !acct.is_current {
                    format!("{} ({})", acct.label, t(lang, "Đang chạy", "Running"))
                } else {
                    acct.label.clone()
                };
                let lbl = wide_nul(&text);
                AppendMenuW(sub_menu, flags, CMD_ACCOUNT_BASE + idx, lbl.as_ptr());
                has_items = true;
            }
            if accounts.len() < MAX_MULTI_ACCOUNTS {
                if has_items {
                    AppendMenuW(sub_menu, MF_SEPARATOR, 0, ptr::null());
                }
                let lbl_add = wide_nul(t(lang, "Thêm tài khoản", "Add account"));
                AppendMenuW(sub_menu, MF_STRING, CMD_ADD_ACCOUNT, lbl_add.as_ptr());
                has_items = true;
            }
            if has_items {
                let lbl_accounts = wide_nul(t(lang, "Tài khoản", "Accounts"));
                AppendMenuW(hmenu, MF_POPUP, sub_menu as usize, lbl_accounts.as_ptr());
            } else {
                DestroyMenu(sub_menu);
            }
        }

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
        CMD_ADD_ACCOUNT => ctx.send_event(SystemEvent::AddAccount),
        CMD_QUIT => {
            ctx.state.mark_quitting();
            ctx.send_event(SystemEvent::QuitApp);
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(350));
                std::process::exit(0);
            });
        }
        n if n >= CMD_ACCOUNT_BASE => {
            if let Some(acct) = accounts.get(n - CMD_ACCOUNT_BASE) {
                ctx.send_event(SystemEvent::SwitchAccount {
                    uid: acct.uid.clone(),
                });
            }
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
                let current_uid = state.current_uid();
                let mut current_tip =
                    tray_display_title(current_unread, &state.accounts(), current_uid.as_deref());
                let mut current_icon = create_hicon_32(&base_rgba, icon_size, current_unread);
                let mut nid: NOTIFYICONDATAW = core::mem::zeroed();
                nid.cbSize = core::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = win32_tray_uid(current_uid.as_deref());
                nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.uCallbackMessage = WM_TRAYICON;
                nid.hIcon = current_icon;
                write_tip(&mut nid.szTip, &current_tip);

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
                state.menu_dirty.store(false, ORDERING);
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
                        let menu_dirty = state.menu_dirty.swap(false, ORDERING);
                        if badge_dirty || menu_dirty {
                            let next_unread = state.unread_total();
                            let next_tip = tray_display_title(
                                next_unread,
                                &state.accounts(),
                                state.current_uid().as_deref(),
                            );
                            let icon_changed = next_unread != current_unread;
                            let tip_changed = next_tip != current_tip || menu_dirty;
                            if icon_changed {
                                current_unread = next_unread;
                                let next_icon =
                                    create_hicon_32(&base_rgba, icon_size, current_unread);
                                if !next_icon.is_null() {
                                    let prev_icon = current_icon;
                                    current_icon = next_icon;
                                    nid.hIcon = current_icon;
                                    current_tip = next_tip;
                                    write_tip(&mut nid.szTip, &current_tip);
                                    nid.uFlags = NIF_ICON | NIF_TIP;
                                    Shell_NotifyIconW(NIM_MODIFY, &nid);
                                    if !prev_icon.is_null() {
                                        DestroyIcon(prev_icon);
                                    }
                                }
                            } else if tip_changed {
                                current_tip = next_tip;
                                write_tip(&mut nid.szTip, &current_tip);
                                nid.uFlags = NIF_TIP;
                                Shell_NotifyIconW(NIM_MODIFY, &nid);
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
