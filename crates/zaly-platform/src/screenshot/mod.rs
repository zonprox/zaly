//! Cross-platform single-monitor screenshot capture targeting the active display under the
//! mouse cursor (or Zaly window fallback) without spanning across multi-monitor setups.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use zalo_domain::model::CapturedMonitor;

/// Optional active display hint `(origin_x, origin_y, width_logical, height_logical, scale)`
/// obtained from the GPUI window before capture.
#[derive(Clone, Copy, Debug)]
pub struct MonitorHint {
    pub origin_x: i32,
    pub origin_y: i32,
    pub width_logical: u32,
    pub height_logical: u32,
    pub scale_factor: f32,
    pub display_index: usize,
}

/// Capture the active display (the monitor containing the cursor, falling back to `hint` or the
/// primary display) as a tightly packed RGBA8 buffer preserving backing scale factor.
pub fn capture_active_monitor(hint: Option<MonitorHint>) -> Result<CapturedMonitor, String> {
    #[cfg(target_os = "linux")]
    {
        linux::capture_active_monitor(hint)
    }
    #[cfg(target_os = "windows")]
    {
        windows::capture_active_monitor(hint)
    }
    #[cfg(target_os = "macos")]
    {
        macos::capture_active_monitor(hint)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = hint;
        Err("screenshot capture is not supported on this operating system".to_string())
    }
}

/// Crop an RGBA8 image buffer to `(x, y, w, h)` clamped to image bounds.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn crop_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
) -> Option<Vec<u8>> {
    if src_w == 0 || src_h == 0 || w == 0 || h == 0 {
        return None;
    }
    let expected = (src_w as usize)
        .checked_mul(src_h as usize)?
        .checked_mul(4)?;
    if src.len() < expected || x >= src_w || y >= src_h {
        return None;
    }
    let cw = w.min(src_w - x);
    let ch = h.min(src_h - y);
    let mut out = vec![0u8; (cw as usize) * (ch as usize) * 4];
    let src_stride = (src_w as usize) * 4;
    let dst_stride = (cw as usize) * 4;
    for row in 0..ch as usize {
        let s_off = (y as usize + row) * src_stride + (x as usize) * 4;
        let d_off = row * dst_stride;
        out[d_off..d_off + dst_stride].copy_from_slice(&src[s_off..s_off + dst_stride]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::crop_rgba;

    #[test]
    fn crop_rgba_extracts_exact_subrect() {
        // 4x2 RGBA image where pixel (x, y) has R=x, G=y, B=100, A=255.
        let mut src = Vec::with_capacity(4 * 2 * 4);
        for y in 0..2u8 {
            for x in 0..4u8 {
                src.extend_from_slice(&[x, y, 100, 255]);
            }
        }
        let cropped = crop_rgba(&src, 4, 2, 1, 0, 2, 2).expect("valid crop");
        assert_eq!(cropped.len(), 2 * 2 * 4);
        assert_eq!(&cropped[0..4], &[1, 0, 100, 255]);
        assert_eq!(&cropped[4..8], &[2, 0, 100, 255]);
        assert_eq!(&cropped[8..12], &[1, 1, 100, 255]);
        assert_eq!(&cropped[12..16], &[2, 1, 100, 255]);
    }
}
