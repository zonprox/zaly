//! macOS active-monitor screenshot capture detecting the display under the cursor via CoreGraphics
//! and capturing solely that display rectangle at full Retina resolution via `screencapture -x -R`.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::process::{Command, Stdio};

use zalo_domain::model::CapturedMonitor;

use super::MonitorHint;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
    fn CFRelease(cf: *const c_void);
    fn CGMainDisplayID() -> u32;
    fn CGGetDisplaysWithPoint(
        point: CGPoint,
        max_displays: u32,
        displays: *mut u32,
        matching_display_count: *mut u32,
    ) -> i32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayPixelsWide(display: u32) -> usize;
}

fn active_display_geometry(hint: Option<MonitorHint>) -> (i32, i32, u32, u32, f32) {
    // SAFETY: CoreGraphics display and cursor queries are thread-safe C functions; CF objects are
    // null-checked and released immediately.
    unsafe {
        let mut display_id = CGMainDisplayID();
        let ev = CGEventCreate(std::ptr::null());
        if !ev.is_null() {
            let pt = CGEventGetLocation(ev);
            CFRelease(ev);
            let mut matched = [0u32; 4];
            let mut count: u32 = 0;
            if CGGetDisplaysWithPoint(pt, 4, matched.as_mut_ptr(), &mut count) == 0 && count > 0 {
                display_id = matched[0];
            }
        }
        let bounds = CGDisplayBounds(display_id);
        let lw = bounds.size.width.round().max(1.0) as u32;
        let lh = bounds.size.height.round().max(1.0) as u32;
        let pw = CGDisplayPixelsWide(display_id) as f32;
        let scale = if pw > 0.0 && bounds.size.width > 0.0 {
            (pw / bounds.size.width as f32).clamp(1.0, 4.0)
        } else {
            hint.map(|h| h.scale_factor).unwrap_or(2.0)
        };
        (
            bounds.origin.x.round() as i32,
            bounds.origin.y.round() as i32,
            lw,
            lh,
            scale,
        )
    }
}

pub(super) fn capture_active_monitor(hint: Option<MonitorHint>) -> Result<CapturedMonitor, String> {
    let (ox, oy, lw, lh, scale) = active_display_geometry(hint);
    let (tmp_path, file) = crate::process::create_private_temp_file("zaly-shot", "png")
        .map_err(|e| format!("create private capture file: {e}"))?;
    drop(file);

    let rect_arg = format!("{ox},{oy},{lw},{lh}");
    let status = Command::new("/usr/sbin/screencapture")
        .args(["-x", "-t", "png", "-R", &rect_arg])
        .arg(&tmp_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("screencapture launch failed: {e}")
        })?;

    let bytes = std::fs::read(&tmp_path);
    let _ = std::fs::remove_file(&tmp_path);
    if !status.success() {
        return Err(
            "macOS screencapture failed (grant Screen Recording permission in System Settings)"
                .to_string(),
        );
    }
    let bytes = bytes.map_err(|e| format!("read screencapture png: {e}"))?;
    let dyn_img =
        image::load_from_memory(&bytes).map_err(|e| format!("decode screencapture png: {e}"))?;
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let effective_scale = if lw > 0 {
        (w as f32 / lw as f32).clamp(1.0, 4.0)
    } else {
        scale
    };

    Ok(CapturedMonitor {
        display_index: hint.map(|h| h.display_index).unwrap_or(0),
        origin_x: ox,
        origin_y: oy,
        width_px: w,
        height_px: h,
        scale_factor: effective_scale,
        rgba: rgba.into_raw(),
    })
}
