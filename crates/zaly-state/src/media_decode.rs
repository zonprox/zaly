//! Image, sprite-sheet, and animated GIF/sticker decoding and network fetching helpers.

use std::sync::Arc;

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use smallvec::SmallVec;
use zalo_domain::model::media::MediaFailureKind;
use zalo_domain::ports::platform::MemoryTrimPort;

use crate::media_pools::{Pool, StickerFrames};

const MAX_ORIG_GPU_DIM: u32 = 4096;
const MAX_ORIG_PIXELS: u64 = 12_000_000;
pub(crate) const MAX_DECODE_DIM: u32 = 8192;
pub(crate) const MAX_DECODE_PIXELS: u64 = 32_000_000;
const MAX_GIF_FULL_BYTES: usize = 32 * 1024 * 1024;
const MAX_GIF_FULL_DIM: u32 = 1280;
pub(crate) const MAX_STICKER_DECODE_BYTES: usize = 24 * 1024 * 1024;
pub(crate) const MAX_DECODE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;
const MAX_LOCAL_IMAGE_READ_BYTES: u64 = 32 * 1024 * 1024;
const MAX_BASE64_IMAGE_BYTES: usize = 16 * 1024 * 1024;
pub(crate) const STICKER_ATLAS_PAD: u32 = 2;

pub(crate) fn gif_header_dims_allowed(bytes: &[u8]) -> bool {
    if bytes.len() < 10 || (&bytes[..6] != b"GIF89a" && &bytes[..6] != b"GIF87a") {
        return false;
    }
    let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
    let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
    w > 0
        && h > 0
        && w <= MAX_DECODE_DIM
        && h <= MAX_DECODE_DIM
        && (w as u64).saturating_mul(h as u64) <= MAX_DECODE_PIXELS
}

/// Wrap tightly packed RGBA8 pixels into a GPUI [`RenderImage`] (BGRA channel order expected
/// by GPUI's GPU upload path) for zero-copy 1:1 fullscreen display rendering.
pub fn rgba_to_render_image(rgba: &[u8], width: u32, height: u32) -> Option<Arc<RenderImage>> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if width == 0 || height == 0 || rgba.len() < expected {
        return None;
    }
    let mut bgra = rgba[..expected].to_vec();
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let img = RgbaImage::from_raw(width, height, bgra)?;
    let frame = Frame::new(img);
    Some(Arc::new(RenderImage::new(SmallVec::from_elem(frame, 1))))
}

pub(crate) fn decode_bounded_dynamic_image(bytes: &[u8]) -> Option<image::DynamicImage> {
    if let Ok(dim_reader) =
        image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()
        && let Ok((w, h)) = dim_reader.into_dimensions()
        && (w == 0
            || h == 0
            || w > MAX_DECODE_DIM
            || h > MAX_DECODE_DIM
            || (w as u64).saturating_mul(h as u64) > MAX_DECODE_PIXELS)
    {
        return None;
    }
    let img = zalo_engine::media::decode_image_bytes(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0
        || h == 0
        || w > MAX_DECODE_DIM
        || h > MAX_DECODE_DIM
        || (w as u64).saturating_mul(h as u64) > MAX_DECODE_PIXELS
    {
        return None;
    }
    Some(img)
}

/// Decode an image with strict dimension/pixel bounds and downscaling for clipboard export.
pub(crate) fn decode_clipboard_image_and_png(
    bytes: &[u8],
) -> Result<(Vec<u8>, usize, usize, Vec<u8>), String> {
    let dyn_img = decode_bounded_dynamic_image(bytes)
        .ok_or_else(|| "Failed to decode image or image exceeds size limits".to_string())?;
    let (iw, ih) = (dyn_img.width(), dyn_img.height());
    let pixels = (iw as u64).saturating_mul(ih as u64);
    let dyn_img = if pixels > MAX_ORIG_PIXELS || iw > MAX_ORIG_GPU_DIM || ih > MAX_ORIG_GPU_DIM {
        let scale_px = if pixels > MAX_ORIG_PIXELS {
            (MAX_ORIG_PIXELS as f64 / pixels as f64).sqrt()
        } else {
            1.0
        };
        let scale_dim = (MAX_ORIG_GPU_DIM as f64 / (iw.max(ih).max(1) as f64)).min(1.0);
        let scale = scale_px.min(scale_dim);
        let nw = ((iw as f64) * scale).round().max(1.0) as u32;
        let nh = ((ih as f64) * scale).round().max(1.0) as u32;
        zalo_engine::media::resize_simd(&dyn_img, nw, nh, image::imageops::FilterType::CatmullRom)
    } else {
        dyn_img
    };
    let mut png_bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut png_bytes);
    dyn_img
        .write_to(&mut cursor, image::ImageFormat::Png)
        .map_err(|e| format!("Failed to encode PNG: {e}"))?;
    let rgba = dyn_img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((png_bytes, w as usize, h as usize, rgba.into_raw()))
}

/// Instruct `mimalloc` (Rust) and `glibc` (SQLite/Mesa) allocators to return free RAM pages to the OS.
pub fn purge_allocator_memory() {
    zaly_platform::PlatformMemoryTrim.purge_allocator_memory();
}

/// Convert RGBA8 to BGRA8 (internal format of `gpui::RenderImage`).
#[inline]
pub fn rgba_to_bgra_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

/// Create an `Arc<RenderImage>` from an RGBA8 buffer (automatically swizzles to BGRA).
pub fn render_image_from_rgba(
    width: u32,
    height: u32,
    mut rgba: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    if width == 0 || height == 0 || rgba.len() < (width as usize * height as usize * 4) {
        return None;
    }
    rgba_to_bgra_in_place(&mut rgba);
    let img = RgbaImage::from_raw(width, height, rgba)?;
    let mut frames = SmallVec::<[Frame; 1]>::new();
    frames.push(Frame::new(img));
    Some(Arc::new(RenderImage::new(frames)))
}

/// Create an `Arc<RenderImage>` from an RGB24 frame.
pub fn render_image_from_rgb24(width: u32, height: u32, rgb: &[u8]) -> Option<Arc<RenderImage>> {
    let pixels = width as usize * height as usize;
    if pixels == 0 || rgb.len() < pixels * 3 {
        return None;
    }
    let mut bgra = Vec::with_capacity(pixels * 4);
    for px in rgb[..pixels * 3].as_chunks::<3>().0 {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(255);
    }
    let img = RgbaImage::from_raw(width, height, bgra)?;
    let mut frames = SmallVec::<[Frame; 1]>::new();
    frames.push(Frame::new(img));
    Some(Arc::new(RenderImage::new(frames)))
}

pub fn decode_bytes_to_render_image(bytes: &[u8], rotate_deg: u32) -> Option<Arc<RenderImage>> {
    decode_bytes_to_render_image_sized(bytes, 0, rotate_deg)
}

pub fn decode_bytes_to_render_image_sized(
    bytes: &[u8],
    target_w: u32,
    rotate_deg: u32,
) -> Option<Arc<RenderImage>> {
    if rotate_deg.is_multiple_of(360) && gif_header_dims_allowed(bytes) {
        use image::AnimationDecoder as _;
        if let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)) {
            let is_thumb = target_w > 0 && target_w <= 256;
            if is_thumb {
                if let Some(first) = dec.into_frames().flatten().next() {
                    let mut rgba = first.into_buffer();
                    let (rw, rh) = (rgba.width(), rgba.height());
                    if rw == 0
                        || rh == 0
                        || rw > MAX_DECODE_DIM
                        || rh > MAX_DECODE_DIM
                        || (rw as u64).saturating_mul(rh as u64) > MAX_DECODE_PIXELS
                    {
                        return None;
                    }
                    if rgba.width() > target_w {
                        let nw = target_w;
                        let nh = ((rgba.height() as u64 * nw as u64) / (rgba.width().max(1) as u64))
                            .max(1) as u32;
                        rgba = image::imageops::resize(
                            &rgba,
                            nw,
                            nh,
                            image::imageops::FilterType::Triangle,
                        );
                    }
                    rgba_to_bgra_in_place(rgba.as_mut());
                    let mut frames = SmallVec::<[Frame; 1]>::new();
                    frames.push(Frame::new(rgba));
                    return Some(Arc::new(RenderImage::new(frames)));
                }
            } else {
                let mut frames = SmallVec::<[Frame; 1]>::new();
                let mut total_bytes = 0usize;
                for f in dec.into_frames().flatten().take(36) {
                    let delay = f.delay();
                    let mut rgba = f.into_buffer();
                    let (rw, rh) = (rgba.width(), rgba.height());
                    if rw == 0
                        || rh == 0
                        || rw > MAX_DECODE_DIM
                        || rh > MAX_DECODE_DIM
                        || (rw as u64).saturating_mul(rh as u64) > MAX_DECODE_PIXELS
                    {
                        break;
                    }
                    let max_dim = if target_w > 0 {
                        target_w.min(MAX_GIF_FULL_DIM)
                    } else {
                        MAX_GIF_FULL_DIM
                    };
                    if rgba.width() > max_dim || rgba.height() > max_dim {
                        let scale =
                            max_dim as f64 / (rgba.width().max(rgba.height()).max(1) as f64);
                        let nw = ((rgba.width() as f64 * scale).round() as u32).max(1);
                        let nh = ((rgba.height() as f64 * scale).round() as u32).max(1);
                        rgba = image::imageops::resize(
                            &rgba,
                            nw,
                            nh,
                            image::imageops::FilterType::Triangle,
                        );
                    }
                    let frame_bytes = (rgba.width() as usize)
                        .saturating_mul(rgba.height() as usize)
                        .saturating_mul(4);
                    if !frames.is_empty()
                        && total_bytes.saturating_add(frame_bytes) > MAX_GIF_FULL_BYTES
                    {
                        break;
                    }
                    total_bytes = total_bytes.saturating_add(frame_bytes);
                    rgba_to_bgra_in_place(rgba.as_mut());
                    frames.push(Frame::from_parts(rgba, 0, 0, delay));
                }
                if !frames.is_empty() {
                    return Some(Arc::new(RenderImage::new(frames)));
                }
            }
        }
    }
    let dyn_img = decode_bounded_dynamic_image(bytes)?;
    let dyn_img = match rotate_deg % 360 {
        90 => dyn_img.rotate90(),
        180 => dyn_img.rotate180(),
        270 => dyn_img.rotate270(),
        _ => dyn_img,
    };
    let (iw, ih) = (dyn_img.width(), dyn_img.height());
    let dyn_img = if target_w == 0 {
        let pixels = (iw as u64).saturating_mul(ih as u64);
        if pixels > MAX_ORIG_PIXELS || iw > MAX_ORIG_GPU_DIM || ih > MAX_ORIG_GPU_DIM {
            let scale_px = if pixels > MAX_ORIG_PIXELS {
                (MAX_ORIG_PIXELS as f64 / pixels as f64).sqrt()
            } else {
                1.0
            };
            let scale_dim = (MAX_ORIG_GPU_DIM as f64 / (iw.max(ih).max(1) as f64)).min(1.0);
            let scale = scale_px.min(scale_dim);
            let nw = ((iw as f64) * scale).round().max(1.0) as u32;
            let nh = ((ih as f64) * scale).round().max(1.0) as u32;
            zalo_engine::media::resize_simd(
                &dyn_img,
                nw,
                nh,
                image::imageops::FilterType::CatmullRom,
            )
        } else {
            dyn_img
        }
    } else if iw > target_w {
        zalo_engine::media::resize_thumbnail_exact_simd(&dyn_img, target_w)
    } else {
        dyn_img
    };
    let rgba = dyn_img.to_rgba8();
    let (w, h) = rgba.dimensions();
    render_image_from_rgba(w, h, rgba.into_raw())
}

/// Decode compressed image bytes and center-crop/resize via SIMD to exact `(target_w, target_h)`.
pub fn decode_cropped_bytes_to_render_image(
    bytes: &[u8],
    target_w: u32,
    target_h: u32,
    rotate_deg: u32,
) -> Option<Arc<RenderImage>> {
    if target_w == 0 || target_h == 0 {
        return None;
    }
    let dyn_img = if gif_header_dims_allowed(bytes) {
        use image::AnimationDecoder as _;
        if let Ok(dec) = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes))
            && let Some(first) = dec.into_frames().flatten().next()
        {
            let rgba = first.into_buffer();
            let (rw, rh) = (rgba.width(), rgba.height());
            if rw == 0
                || rh == 0
                || rw > MAX_DECODE_DIM
                || rh > MAX_DECODE_DIM
                || (rw as u64).saturating_mul(rh as u64) > MAX_DECODE_PIXELS
            {
                return None;
            }
            image::DynamicImage::ImageRgba8(rgba)
        } else {
            decode_bounded_dynamic_image(bytes)?
        }
    } else {
        decode_bounded_dynamic_image(bytes)?
    };
    let dyn_img = match rotate_deg % 360 {
        90 => dyn_img.rotate90(),
        180 => dyn_img.rotate180(),
        270 => dyn_img.rotate270(),
        _ => dyn_img,
    };
    let cropped =
        zalo_engine::media::resize_and_center_crop_rgba(&dyn_img, target_w, target_h).ok()?;
    let (w, h) = cropped.dimensions();
    render_image_from_rgba(w, h, cropped.into_raw())
}

pub(crate) fn pad_bgra_transparent(src: &RgbaImage, pad: u32) -> RgbaImage {
    if pad == 0 {
        return src.clone();
    }
    let (w, h) = src.dimensions();
    let nw = w + pad * 2;
    let nh = h + pad * 2;
    let mut out = vec![0u8; (nw as usize) * (nh as usize) * 4];
    let src_raw = src.as_raw();
    let row_bytes = (w as usize) * 4;
    let dst_stride = (nw as usize) * 4;
    let x_off = (pad as usize) * 4;
    for y in 0..(h as usize) {
        let s0 = y * row_bytes;
        let d0 = (y + pad as usize) * dst_stride + x_off;
        out[d0..d0 + row_bytes].copy_from_slice(&src_raw[s0..s0 + row_bytes]);
    }
    RgbaImage::from_raw(nw, nh, out).unwrap_or_else(|| src.clone())
}

pub(crate) fn decode_gif_hover_frames(bytes: &[u8], target_w: u32) -> Option<Arc<StickerFrames>> {
    if !gif_header_dims_allowed(bytes) {
        return None;
    }
    use image::AnimationDecoder as _;
    let dec = image::codecs::gif::GifDecoder::new(std::io::Cursor::new(bytes)).ok()?;
    const MAX_GIF_HOVER_BYTES: usize = 16 * 1024 * 1024;
    let mut delay_ms = 80u32;
    let mut out_frames = Vec::with_capacity(18);
    let mut total_rgba_bytes = 0usize;
    for (idx, f) in dec.into_frames().flatten().take(36).enumerate() {
        if idx >= 8 && idx % 2 != 0 {
            continue;
        }
        if out_frames.is_empty() {
            let (num, den) = f.delay().numer_denom_ms();
            let d = num.checked_div(den).unwrap_or(num);
            delay_ms = d.max(40).clamp(50, 220);
        }
        let mut rgba = f.into_buffer();
        let (rw, rh) = (rgba.width(), rgba.height());
        if rw == 0
            || rh == 0
            || rw > MAX_DECODE_DIM
            || rh > MAX_DECODE_DIM
            || (rw as u64).saturating_mul(rh as u64) > MAX_DECODE_PIXELS
        {
            break;
        }
        let max_dim = if target_w > 0 {
            target_w.min(MAX_GIF_FULL_DIM)
        } else {
            MAX_GIF_FULL_DIM
        };
        if rgba.width() > max_dim || rgba.height() > max_dim {
            let scale = max_dim as f64 / (rgba.width().max(rgba.height()).max(1) as f64);
            let nw = ((rgba.width() as f64 * scale).round() as u32).max(1);
            let nh = ((rgba.height() as f64 * scale).round() as u32).max(1);
            rgba = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
        }
        let frame_bytes = (rgba.width() as usize)
            .saturating_mul(rgba.height() as usize)
            .saturating_mul(4);
        if !out_frames.is_empty()
            && total_rgba_bytes.saturating_add(frame_bytes) > MAX_GIF_HOVER_BYTES
        {
            break;
        }
        total_rgba_bytes = total_rgba_bytes.saturating_add(frame_bytes);
        rgba_to_bgra_in_place(rgba.as_mut());
        let mut sv = SmallVec::<[Frame; 1]>::new();
        sv.push(Frame::new(rgba));
        out_frames.push(Arc::new(RenderImage::new(sv)));
        if out_frames.len() >= 18 {
            break;
        }
    }
    if out_frames.len() > 1 {
        Some(Arc::new(StickerFrames {
            frames: out_frames,
            delay_ms,
            retry_upgrade_at: None,
            upgrade_attempts: 0,
        }))
    } else {
        None
    }
}

pub(crate) use crate::media_decode_sticker::{
    decode_sticker_asset, decode_sticker_frames_from_bytes,
};

pub(crate) fn pool_for_width(width: u32) -> Pool {
    if width == 0 {
        Pool::LightboxHd
    } else if width <= 160 {
        Pool::Avatar
    } else {
        Pool::Media
    }
}

pub(crate) async fn fetch_raw_bytes(
    engine: &zalo_engine::ZaloEngine,
    src: &str,
    width: u32,
) -> Result<Vec<u8>, MediaFailureKind> {
    let src = src.trim();
    if let Some(rest) = src.strip_prefix("data:image/")
        && let Some((_, b64)) = rest.split_once(";base64,")
    {
        if b64.len() > (MAX_BASE64_IMAGE_BYTES / 3) * 4 + 8 {
            return Err(MediaFailureKind::Expired);
        }
        return decode_base64(b64.trim()).ok_or(MediaFailureKind::Expired);
    }
    if src.starts_with("https://")
        || src.starts_with("zasset://localhost/thumb/")
        || src.starts_with("/zasset/thumb/")
        || src.starts_with("vietqr://")
    {
        return engine.media().photo_thumb_bytes_checked(src, width).await;
    }
    Err(MediaFailureKind::Expired)
}

/// Explicitly read bounded bytes from a user-selected local image file (never used for untrusted
/// remote peer URLs). Transparently decrypts encrypted Zaly wallpaper blobs (`ZALYENC1`) via the
/// active account keyring while preserving backward compatibility with plaintext local images.
pub(crate) async fn fetch_local_file_bytes(
    engine: &zalo_engine::ZaloEngine,
    src: &str,
) -> Result<Vec<u8>, MediaFailureKind> {
    let raw = src.trim();
    let path_str = raw.strip_prefix("file://").unwrap_or(raw);
    if path_str.is_empty()
        || path_str.contains('\0')
        || path_str.starts_with("\\\\")
        || path_str.starts_with("//")
    {
        return Err(MediaFailureKind::Expired);
    }
    let path = std::path::PathBuf::from(path_str);
    let meta = tokio::fs::metadata(&path)
        .await
        .map_err(|_| MediaFailureKind::Expired)?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_LOCAL_IMAGE_READ_BYTES {
        return Err(MediaFailureKind::Expired);
    }
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(|_| MediaFailureKind::Transient)?;
    if zalo_engine::ZaloEngine::is_encrypted_blob(&bytes) {
        let eng = engine.clone();
        return tokio::task::spawn_blocking(move || eng.decrypt_account_blob("wallpaper", &bytes))
            .await
            .map_err(|_| MediaFailureKind::Transient)?
            .map_err(|_| MediaFailureKind::Expired);
    }
    Ok(bytes)
}

/// Map an arbitrary width hint to a discrete GPU cache width tier (`0` = HD original).
#[inline]
pub const fn tier_bucket(width: u32) -> u32 {
    match width {
        0 => 0,
        1..=96 => 96,
        97..=128 => 128,
        129..=160 => 160,
        161..=240 => 240,
        241..=320 => 320,
        321..=480 => 480,
        481..=512 => 512,
        513..=960 => 960,
        _ => 1400,
    }
}

#[inline]
fn tier_tag(width: u32) -> &'static str {
    match tier_bucket(width) {
        0 => "orig",
        96 => "w96",
        128 => "w128",
        160 => "w160",
        240 => "w240",
        320 => "w320",
        480 => "w480",
        512 => "w512",
        960 => "w960",
        _ => "w1400",
    }
}

/// Normalize a media source URL/path for GPU cache key matching (`evict_src`, `retry_failed_src`).
pub(crate) fn canonical_media_key(src: &str) -> String {
    let trimmed = src.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        zalo_engine::media::media_file_key(trimmed)
    } else {
        trimmed.to_string()
    }
}

pub fn make_key(src: &str, width: u32, rotate_deg: u32) -> String {
    let norm = canonical_media_key(src);
    let tier = tier_tag(width);
    format!("{}:{tier}:{norm}", rotate_deg % 360)
}

pub fn make_crop_key(src: &str, target_w: u32, target_h: u32, rotate_deg: u32) -> String {
    let norm = canonical_media_key(src);
    let phys_w = target_w.clamp(64, 1024);
    let phys_h = target_h.clamp(64, 1024);
    format!("crop:{}:{}x{}:{norm}", rotate_deg % 360, phys_w, phys_h)
}

pub fn make_mp4_poster_key(path: &str, width: u32) -> String {
    format!("mp4poster:{}:{}", width.clamp(120, 1280), path.trim())
}

/// Pure-Rust standard Base64 decoder (ignores ASCII whitespace).
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if clean.is_empty() || !clean.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for chunk in clean.as_chunks::<4>().0 {
        let v0 = b64_val(chunk[0])?;
        let v1 = b64_val(chunk[1])?;
        out.push((v0 << 2) | (v1 >> 4));
        if chunk[2] == b'=' {
            if chunk[3] != b'=' {
                return None;
            }
            break;
        }
        let v2 = b64_val(chunk[2])?;
        out.push((v1 << 4) | (v2 >> 2));
        if chunk[3] == b'=' {
            break;
        }
        let v3 = b64_val(chunk[3])?;
        out.push((v2 << 6) | v3);
    }
    Some(out)
}

fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_cache::MediaCache;
    use crate::media_pools::{LruPool, MAX_LIGHTBOX_ENTRIES};

    fn dummy_render_image(w: u32, h: u32) -> Arc<RenderImage> {
        let rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        render_image_from_rgba(w, h, rgba).expect("valid dummy render image")
    }

    #[test]
    fn decode_base64_roundtrip_and_rejects_invalid() {
        assert_eq!(decode_base64("SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(decode_base64("YWJj\n").unwrap(), b"abc");
        assert!(decode_base64("abc").is_none());
        assert!(decode_base64("!!!!").is_none());
    }

    #[test]
    fn rgba_swizzles_to_bgra() {
        let mut buf = vec![10, 20, 30, 255];
        rgba_to_bgra_in_place(&mut buf);
        assert_eq!(buf, vec![30, 20, 10, 255]);
        assert!(render_image_from_rgb24(2, 2, &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]).is_some());
    }

    #[test]
    fn lru_pool_evicts_by_byte_budget_and_queues_drops() {
        let mut pool = LruPool::new(100, 300_000);
        let mut dropped = Vec::new();
        // Each 256x256 image is 262,144 bytes -> inserting a second exceeds 300,000 byte budget
        let img1 = dummy_render_image(256, 256);
        let img2 = dummy_render_image(256, 256);
        pool.insert("k1".into(), img1, 1, &mut dropped);
        assert_eq!(pool.entries.len(), 1);
        assert!(dropped.is_empty());

        pool.insert("k2".into(), img2, 2, &mut dropped);
        assert_eq!(pool.entries.len(), 1);
        assert!(pool.entries.contains_key("k2"));
        assert_eq!(dropped.len(), 1);
    }

    #[test]
    fn media_cache_lightbox_hd_and_clear_queue_pending_drops() {
        let cache = MediaCache::new();
        {
            let mut g = cache.inner.lock().unwrap();
            let mut dropped = Vec::new();
            for i in 0..4 {
                g.lightbox_hd.insert(
                    format!("hd:{i}"),
                    dummy_render_image(32, 32),
                    i as u64 + 1,
                    &mut dropped,
                );
            }
            cache.enqueue_drops(dropped);
        }
        let stats = cache.stats();
        assert_eq!(stats.lightbox_entries, MAX_LIGHTBOX_ENTRIES);
        assert_eq!(stats.pending_drops, 4 - MAX_LIGHTBOX_ENTRIES);

        cache.clear_lightbox_hd();
        assert_eq!(cache.stats().lightbox_entries, 0);
        assert_eq!(cache.drain_pending_drops().len(), 4);
    }

    #[test]
    fn media_cache_trim_for_tray_preserves_recent_and_drops_lightbox() {
        let cache = MediaCache::new();
        {
            let mut g = cache.inner.lock().unwrap();
            let mut dropped = Vec::new();
            g.lightbox_hd
                .insert("hd:0".into(), dummy_render_image(32, 32), 1, &mut dropped);
            for i in 0..25 {
                g.media.insert(
                    format!("m:{i}"),
                    dummy_render_image(32, 32),
                    i as u64 + 1,
                    &mut dropped,
                );
            }
        }
        cache.trim_for_tray();
        let st = cache.stats();
        assert_eq!(st.lightbox_entries, 0);
        assert_eq!(st.media_entries, 18);
        assert!(st.pending_drops >= 8);
    }

    #[test]
    fn gif_header_dims_rejects_oversized_dimensions_before_decoding() {
        // GIF89a with 10000x10000 dimensions (100M pixels > MAX_DECODE_PIXELS).
        let mut bad_gif = b"GIF89a".to_vec();
        bad_gif.extend_from_slice(&10_000u16.to_le_bytes());
        bad_gif.extend_from_slice(&10_000u16.to_le_bytes());
        bad_gif.extend_from_slice(&[0u8; 8]);
        assert!(!gif_header_dims_allowed(&bad_gif));
        assert!(decode_bytes_to_render_image_sized(&bad_gif, 960, 0).is_none());
        assert!(decode_gif_hover_frames(&bad_gif, 256).is_none());
    }

    #[test]
    fn make_key_separates_width_tiers_and_crop_and_poster_keys() {
        let u1 = "https://cdn.zdn.vn/photo.jpg?ts=111";
        let u2 = "https://cdn.zdn.vn/photo.jpg?ts=222";
        let k240 = make_key(u1, 240, 0);
        let k512 = make_key(u1, 512, 0);
        let k960 = make_key(u1, 960, 0);
        let k0 = make_key(u1, 0, 0);
        assert_ne!(k240, k512);
        assert_ne!(k512, k960);
        assert_ne!(k960, k0);
        // Ephemeral query param differences normalize to the same tier key.
        assert_eq!(make_key(u1, 512, 0), make_key(u2, 512, 0));

        let crop_k = make_crop_key(u1, 140, 140, 90);
        assert_eq!(crop_k, "crop:90:140x140:https://cdn.zdn.vn/photo.jpg");

        let poster_k = make_mp4_poster_key("/tmp/clip.mp4", 480);
        assert_eq!(poster_k, "mp4poster:480:/tmp/clip.mp4");
    }

    #[test]
    fn simd_static_and_cropped_decode_produces_exact_dimensions() {
        let mut rgb = image::RgbImage::new(200, 100);
        for (x, y, px) in rgb.enumerate_pixels_mut() {
            *px = image::Rgb([(x % 255) as u8, (y % 255) as u8, 128]);
        }
        let jpg = zalo_engine::media::encode_jpeg_bytes(&image::DynamicImage::ImageRgb8(rgb), 85)
            .expect("encode jpeg");
        let thumb = decode_bytes_to_render_image_sized(&jpg, 100, 0).expect("simd thumb");
        assert_eq!(thumb.size(0).width.0, 100);
        assert_eq!(thumb.size(0).height.0, 50);

        let cropped = decode_cropped_bytes_to_render_image(&jpg, 80, 80, 0).expect("simd crop");
        assert_eq!(cropped.size(0).width.0, 80);
        assert_eq!(cropped.size(0).height.0, 80);
    }
}
