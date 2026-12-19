//! Pure-Rust offline QR code PNG rendering (zero external network calls).

use image::{DynamicImage, Rgba, RgbaImage};
use qrcode::{Color, EcLevel, QrCode};

use crate::error::MediaError;

use super::processing::encode_fast_png_bytes;

/// Quiet-zone margin in QR modules around all four edges (ISO/IEC 18004 specifies >= 4).
const QUIET_ZONE_MODULES: u32 = 4;

/// Render an arbitrary UTF-8 payload (such as an EMVCo VietQR string) to a crisp,
/// integer-scaled RGBA PNG buffer with a white quiet zone.
///
/// Passing `target_px == 0` defaults to `512` px; non-zero targets are clamped to `128..=1024`.
pub fn render_qr_png(payload: &str, target_px: u32) -> Result<Vec<u8>, MediaError> {
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return Err(MediaError::Image("empty QR payload".into()));
    }
    let code = QrCode::with_error_correction_level(trimmed.as_bytes(), EcLevel::M)
        .map_err(|e| MediaError::Image(format!("qr encode failed: {e}")))?;

    let modules = code.width() as u32;
    let total_modules = modules
        .checked_add(QUIET_ZONE_MODULES * 2)
        .ok_or_else(|| MediaError::Image("qr dimensions overflow".into()))?;
    let desired = if target_px == 0 {
        512
    } else {
        target_px.clamp(128, 1024)
    };
    let scale = (desired / total_modules).max(2);
    let img_px = total_modules
        .checked_mul(scale)
        .ok_or_else(|| MediaError::Image("qr image dimensions overflow".into()))?;

    let white = Rgba([255, 255, 255, 255]);
    let dark = Rgba([15, 23, 42, 255]);
    let mut img = RgbaImage::from_pixel(img_px, img_px, white);

    for my in 0..modules {
        let py_base = (my + QUIET_ZONE_MODULES) * scale;
        for mx in 0..modules {
            if code[(mx as usize, my as usize)] == Color::Dark {
                let px_base = (mx + QUIET_ZONE_MODULES) * scale;
                for dy in 0..scale {
                    let y = py_base + dy;
                    for dx in 0..scale {
                        img.put_pixel(px_base + dx, y, dark);
                    }
                }
            }
        }
    }

    encode_fast_png_bytes(&DynamicImage::ImageRgba8(img))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::image_dimensions_from_bytes;

    #[test]
    fn render_qr_png_produces_valid_square_png() {
        let png = render_qr_png(
            "00020101021138540010A00000072701240006970436011001234567890208QRIBFTTA53037045802VN6304ABCD",
            256,
        )
        .expect("qr png rendered");
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        let (w, h) = image_dimensions_from_bytes(&png).expect("png dimensions");
        assert_eq!(w, h);
        assert!((128..=512).contains(&w));
    }

    #[test]
    fn render_qr_png_rejects_empty_payload() {
        assert!(render_qr_png("   ", 256).is_err());
    }
}
