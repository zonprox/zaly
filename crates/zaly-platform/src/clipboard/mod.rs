//! Bounded Windows DIB/DIBV5 clipboard image fallback.
//!
//! Used when cross-platform clipboard readers fail to decode 32-bit `BI_BITFIELDS` /
//! `BI_ALPHABITFIELDS` or `CF_DIBV5` clipboard bitmaps on Windows.

pub mod dib;
#[cfg(target_os = "windows")]
mod windows;

pub use dib::decode_dib_to_rgba;

/// Read a clipboard image as tightly packed RGBA8 pixels `(width, height, rgba)`.
///
/// On Windows this tries `CF_DIBV5` first and then `CF_DIB`, decoding through [`decode_dib_to_rgba`].
/// Returns `None` on non-Windows targets or when no decodable DIB image is on the clipboard.
pub fn read_clipboard_image_rgba() -> Option<(u32, u32, Vec<u8>)> {
    #[cfg(target_os = "windows")]
    {
        windows::read_clipboard_image_rgba()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}
