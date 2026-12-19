//! Pure-Rust image decoding (PNG/JPEG/WebP/GIF/BMP + JPEG XL), avatar cropping,
//! thumbnail scaling, and fast PNG/JPEG encoding.

use std::io::Cursor;
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::FilterType;
use image::{DynamicImage, ExtendedColorType, ImageEncoder as _, ImageReader, RgbImage, RgbaImage};
use zalo_domain::error::DomainResult;
use zalo_domain::ports::media::ImageCodecPort;

use crate::error::MediaError;

/// Convert tightly-packed RGBA8 pixels (`width * height * 4`) to RGB24 (`width * height * 3`).
pub fn rgba_to_rgb(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    if width == 0 || height == 0 || rgba.len() < pixel_count.checked_mul(4)? {
        return None;
    }
    let mut rgb = Vec::with_capacity(pixel_count * 3);
    for px in rgba[..pixel_count * 4].as_chunks::<4>().0 {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    Some(rgb)
}

/// Encode an RGBA8 pixel buffer (`width * height * 4`) as a 3-channel RGB JPEG.
pub fn rgba_to_jpeg(rgba: &[u8], width: u32, height: u32, quality: u8) -> Option<Vec<u8>> {
    let rgb = rgba_to_rgb(rgba, width, height)?;
    let q = quality.clamp(1, 100);
    let img = RgbImage::from_raw(width, height, rgb)?;
    let mut out = Vec::with_capacity((width as usize * height as usize) / 2);
    let mut enc = JpegEncoder::new_with_quality(&mut out, q);
    enc.encode_image(&img).ok()?;
    Some(out)
}

/// Read `(width, height)` image dimensions from compressed bytes (PNG/JPEG/WebP/GIF/BMP + JXL).
pub fn image_dimensions_from_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    if let Ok(reader) = ImageReader::new(Cursor::new(bytes)).with_guessed_format()
        && let Ok((w, h)) = reader.into_dimensions()
        && w > 0
        && h > 0
    {
        return Some((w, h));
    }
    if let Ok(jxl) = jxl_oxide::JxlImage::builder().read(Cursor::new(bytes)) {
        let hdr = jxl.image_header();
        let w = hdr.size.width;
        let h = hdr.size.height;
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    None
}

/// Read `(width, height)` image dimensions from a file on disk.
pub fn image_dimensions_from_path(path: &Path) -> Option<(u32, u32)> {
    if let Ok(reader) = ImageReader::open(path).and_then(|r| r.with_guessed_format())
        && let Ok((w, h)) = reader.into_dimensions()
        && w > 0
        && h > 0
    {
        return Some((w, h));
    }
    if let Ok(jxl) = jxl_oxide::JxlImage::builder().open(path) {
        let hdr = jxl.image_header();
        let w = hdr.size.width;
        let h = hdr.size.height;
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    None
}

const MAX_JXL_DIM: u32 = 8_192;
const MAX_JXL_PIXELS: u64 = 16_000_000;
const MAX_JXL_CHANNELS: usize = 16;
const MAX_IMAGE_DIM: u32 = 16_384;
const MAX_IMAGE_ALLOC_BYTES: u64 = 64 * 1024 * 1024;

fn image_decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_IMAGE_ALLOC_BYTES);
    limits
}

fn validate_jxl_dimensions(w: u32, h: u32, extra_channels: usize) -> Result<(), MediaError> {
    if w == 0
        || h == 0
        || w > MAX_JXL_DIM
        || h > MAX_JXL_DIM
        || extra_channels > MAX_JXL_CHANNELS
        || (w as u64).saturating_mul(h as u64) > MAX_JXL_PIXELS
    {
        return Err(MediaError::Image(format!(
            "jxl dimensions {w}x{h} exceed safety limits"
        )));
    }
    Ok(())
}

fn render_jxl_to_dynamic(jxl: jxl_oxide::JxlImage) -> Result<DynamicImage, MediaError> {
    let hdr = jxl.image_header();
    validate_jxl_dimensions(hdr.size.width, hdr.size.height, hdr.metadata.ec_info.len())?;
    let render = jxl
        .render_frame(0)
        .map_err(|e| MediaError::Image(format!("jxl render: {e}")))?;
    let fb = render.image_all_channels();
    let w = fb.width() as u32;
    let h = fb.height() as u32;
    let ch = fb.channels();
    let buf = fb.buf();
    if ch == 0 || ch > MAX_JXL_CHANNELS || validate_jxl_dimensions(w, h, ch).is_err() {
        return Err(MediaError::Image(
            "jxl frame dimensions invalid or exceed safety limits".into(),
        ));
    }
    let pixel_count = (w as usize)
        .checked_mul(h as usize)
        .ok_or_else(|| MediaError::Image("jxl pixel count overflow".into()))?;
    let expected_samples = pixel_count
        .checked_mul(ch)
        .ok_or_else(|| MediaError::Image("jxl sample buffer overflow".into()))?;
    if buf.len() < expected_samples {
        return Err(MediaError::Image("jxl frame buffer truncated".into()));
    }
    let rgba_bytes = pixel_count
        .checked_mul(4)
        .ok_or_else(|| MediaError::Image("jxl rgba buffer size overflow".into()))?;
    let to_u8 = |v: f32| -> u8 { (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8 };
    let mut rgba = Vec::with_capacity(rgba_bytes);
    for px in buf.chunks_exact(ch) {
        match ch {
            1 => {
                let g = to_u8(px[0]);
                rgba.extend_from_slice(&[g, g, g, 255]);
            }
            2 => {
                let g = to_u8(px[0]);
                rgba.extend_from_slice(&[g, g, g, to_u8(px[1])]);
            }
            3 => {
                rgba.extend_from_slice(&[to_u8(px[0]), to_u8(px[1]), to_u8(px[2]), 255]);
            }
            _ => {
                rgba.extend_from_slice(&[to_u8(px[0]), to_u8(px[1]), to_u8(px[2]), to_u8(px[3])]);
            }
        }
    }
    RgbaImage::from_raw(w, h, rgba)
        .map(DynamicImage::ImageRgba8)
        .ok_or_else(|| MediaError::Image("invalid jxl rgba buffer size".into()))
}

/// Decode a JPEG XL image from compressed bytes in memory.
pub fn decode_jxl_bytes(bytes: &[u8]) -> Result<DynamicImage, MediaError> {
    let jxl = jxl_oxide::JxlImage::builder()
        .read(Cursor::new(bytes))
        .map_err(|e| MediaError::Image(format!("jxl open: {e}")))?;
    render_jxl_to_dynamic(jxl)
}

/// Decode a JPEG XL image from a file path.
pub fn decode_jxl_path(path: &Path) -> Result<DynamicImage, MediaError> {
    let jxl = jxl_oxide::JxlImage::builder()
        .open(path)
        .map_err(|e| MediaError::Image(format!("jxl open: {e}")))?;
    render_jxl_to_dynamic(jxl)
}

/// Decode PNG, JPEG, WebP, GIF, BMP, or JPEG XL from in-memory bytes.
pub fn decode_image_bytes(bytes: &[u8]) -> Result<DynamicImage, MediaError> {
    if let Ok(mut reader) = ImageReader::new(Cursor::new(bytes)).with_guessed_format() {
        reader.limits(image_decode_limits());
        if let Ok(img) = reader.decode() {
            return Ok(img);
        }
    }
    if let Ok(img) = decode_jxl_bytes(bytes) {
        return Ok(img);
    }
    Err(MediaError::Image("unable to decode image bytes".into()))
}

/// Decode PNG, JPEG, WebP, GIF, BMP, or JPEG XL from a file path.
pub fn decode_image_path(path: &Path) -> Result<DynamicImage, MediaError> {
    if let Ok(mut reader) = ImageReader::open(path).and_then(|r| r.with_guessed_format()) {
        reader.limits(image_decode_limits());
        if let Ok(img) = reader.decode() {
            return Ok(img);
        }
    }
    if let Ok(img) = decode_jxl_path(path) {
        return Ok(img);
    }
    Err(MediaError::Image("unable to decode image file".into()))
}

/// Encode `DynamicImage` to PNG with fast compression (`CompressionType::Fast` + `FilterType::Sub`).
pub fn encode_fast_png_bytes(img: &DynamicImage) -> Result<Vec<u8>, MediaError> {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = Vec::with_capacity((w as usize * h as usize).min(2 * 1024 * 1024));
    let enc = PngEncoder::new_with_quality(&mut out, CompressionType::Fast, PngFilter::Sub);
    enc.write_image(&rgba, w, h, ExtendedColorType::Rgba8)
        .map_err(|e| MediaError::Image(format!("png encode: {e}")))?;
    Ok(out)
}

/// Downscale `img` proportionally to `max_width` without ever upscaling smaller images.
pub fn resize_thumbnail(img: &DynamicImage, max_width: u32) -> DynamicImage {
    if max_width == 0 || img.width() <= max_width {
        return img.clone();
    }
    let filter = if max_width <= 256 {
        FilterType::Triangle
    } else {
        FilterType::CatmullRom
    };
    img.resize(max_width, u32::MAX, filter)
}

/// Decode an image file, downscale to `max_width` if wider, and encode as fast PNG bytes.
pub fn resize_thumbnail_to_png(path: &Path, max_width: u32) -> Result<Vec<u8>, MediaError> {
    let img = decode_image_path(path)?;
    let resized = resize_thumbnail(&img, max_width);
    encode_fast_png_bytes(&resized)
}

/// Crop an image into a 400x400 square JPEG (`zoom` in `[1.0, 3.5]`, `offset_x/y` in `[-0.5, 0.5]`).
pub fn crop_avatar_jpeg_from_image(
    img: &DynamicImage,
    zoom: f32,
    offset_x: f32,
    offset_y: f32,
) -> Result<(Vec<u8>, u32, u32), MediaError> {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err(MediaError::Image("invalid image dimensions".into()));
    }
    let z = zoom.clamp(1.0, 3.5);
    let min_dim = w.min(h) as f32;
    let side = (min_dim / z).round().clamp(32.0, min_dim) as u32;
    let cx = (w as f32 * 0.5) - offset_x.clamp(-0.5, 0.5) * min_dim;
    let cy = (h as f32 * 0.5) - offset_y.clamp(-0.5, 0.5) * min_dim;
    let x0 = (cx - side as f32 * 0.5)
        .round()
        .clamp(0.0, (w.saturating_sub(side)) as f32) as u32;
    let y0 = (cy - side as f32 * 0.5)
        .round()
        .clamp(0.0, (h.saturating_sub(side)) as f32) as u32;
    let cropped = img.crop_imm(x0, y0, side, side);
    let resized = cropped.resize_exact(400, 400, FilterType::Lanczos3);
    let rgb = resized.to_rgb8();
    let mut out = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut out, 90);
    enc.encode_image(&rgb)
        .map_err(|e| MediaError::Image(format!("avatar jpeg encode: {e}")))?;
    Ok((out, 400, 400))
}

/// Decode bytes in memory and crop into a 400x400 avatar JPEG.
pub fn crop_avatar_jpeg_from_bytes(
    bytes: &[u8],
    zoom: f32,
    offset_x: f32,
    offset_y: f32,
) -> Result<Vec<u8>, MediaError> {
    let img = decode_image_bytes(bytes)?;
    let (jpeg, _, _) = crop_avatar_jpeg_from_image(&img, zoom, offset_x, offset_y)?;
    Ok(jpeg)
}

/// Decode an image file and crop into a 400x400 avatar JPEG, returning `(jpeg, 400, 400)`.
pub fn crop_avatar_jpeg_from_path(
    path: &Path,
    zoom: f32,
    offset_x: f32,
    offset_y: f32,
) -> Result<(Vec<u8>, u32, u32), MediaError> {
    let img = decode_image_path(path)?;
    crop_avatar_jpeg_from_image(&img, zoom, offset_x, offset_y)
}

/// `zalo_domain::ports::media::ImageCodecPort` implementation backed by `zalo-media`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZaloImageCodec;

impl ImageCodecPort for ZaloImageCodec {
    fn image_dimensions(&self, bytes: &[u8]) -> Option<(u32, u32)> {
        image_dimensions_from_bytes(bytes)
    }

    fn rgba_to_jpeg(&self, rgba: &[u8], width: u32, height: u32, quality: u8) -> Option<Vec<u8>> {
        rgba_to_jpeg(rgba, width, height, quality)
    }

    fn crop_avatar_jpeg(
        &self,
        bytes: &[u8],
        zoom: f32,
        offset_x: f32,
        offset_y: f32,
    ) -> DomainResult<Vec<u8>> {
        crop_avatar_jpeg_from_bytes(bytes, zoom, offset_x, offset_y).map_err(Into::into)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut img = RgbaImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgba([((x * 3) % 256) as u8, ((y * 5) % 256) as u8, 200, 255]);
        }
        encode_fast_png_bytes(&DynamicImage::ImageRgba8(img)).unwrap()
    }

    #[test]
    fn rgba_to_jpeg_preserves_full_rgb_color() {
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            rgba.extend_from_slice(&[240, 32, 48, 255]);
        }
        let jpg = rgba_to_jpeg(&rgba, 16, 16, 85).expect("jpeg encoded");
        let decoded = image::load_from_memory(&jpg)
            .expect("jpeg decoded")
            .to_rgb8();
        let px = decoded.get_pixel(8, 8);
        assert!(px[0] > 200 && px[1] < 60 && px[2] < 80, "got {px:?}");
    }

    #[test]
    fn rgba_to_rgb_rejects_short_buffer() {
        assert!(rgba_to_rgb(&[1, 2, 3], 2, 2).is_none());
        assert!(rgba_to_rgb(&[], 0, 2).is_none());
        let rgb = rgba_to_rgb(&[10, 20, 30, 255], 1, 1).unwrap();
        assert_eq!(rgb, vec![10, 20, 30]);
    }

    #[test]
    fn image_dimensions_reads_png_bytes() {
        let png = sample_png_bytes(64, 48);
        assert_eq!(image_dimensions_from_bytes(&png), Some((64, 48)));
        assert_eq!(ZaloImageCodec.image_dimensions(&png), Some((64, 48)));
    }

    #[test]
    fn crop_avatar_jpeg_produces_400x400_jpeg() {
        let png = sample_png_bytes(600, 300);
        let cropped = ZaloImageCodec
            .crop_avatar_jpeg(&png, 1.5, 0.1, -0.1)
            .expect("avatar crop");
        assert_eq!(image_dimensions_from_bytes(&cropped), Some((400, 400)));
    }

    #[test]
    fn resize_thumbnail_never_upscales_and_downscales_wide_images() {
        let small = DynamicImage::ImageRgba8(RgbaImage::new(200, 100));
        let same = resize_thumbnail(&small, 400);
        assert_eq!((same.width(), same.height()), (200, 100));

        let wide = DynamicImage::ImageRgba8(RgbaImage::new(800, 400));
        let scaled = resize_thumbnail(&wide, 200);
        assert_eq!((scaled.width(), scaled.height()), (200, 100));
    }

    #[test]
    fn image_limits_reject_oversized_png_dimensions_and_jxl_bounds() {
        // Minimal PNG signature + IHDR claiming 30,000 x 30,000 RGBA8.
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&30_000u32.to_be_bytes());
        png.extend_from_slice(&30_000u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&[0u8; 4]);
        assert!(decode_image_bytes(&png).is_err());

        assert!(validate_jxl_dimensions(MAX_JXL_DIM + 1, 16, 0).is_err());
        assert!(validate_jxl_dimensions(8000, 8000, 0).is_err());
        assert!(validate_jxl_dimensions(1920, 1080, 0).is_ok());
    }
}
