//! Native OS OCR bridge (macOS built-in Apple Vision `VNRecognizeTextRequest`, 0 MB download).

#[cfg(target_os = "macos")]
mod macos;

use zalo_domain::model::OcrResult;

/// Return `true` when the OS provides built-in zero-download local OCR (Apple Vision on macOS).
pub const fn has_native_os_ocr() -> bool {
    cfg!(target_os = "macos")
}

/// Run built-in native OS OCR on encoded PNG/JPEG/WebP bytes (macOS Apple Vision).
/// Returns `Ok(None)` on Linux/Windows so callers dispatch to the local PP-OCRv5 engine.
pub fn recognize_image_bytes_native(image_bytes: &[u8]) -> Result<Option<OcrResult>, String> {
    #[cfg(target_os = "macos")]
    {
        macos::recognize_image_bytes(image_bytes).map(Some)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = image_bytes;
        Ok(None)
    }
}
