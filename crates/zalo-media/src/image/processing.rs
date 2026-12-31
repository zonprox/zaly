//! Pure-Rust image decoding (PNG/JPEG/WebP/GIF/BMP + JPEG XL), avatar cropping,
//! thumbnail scaling, and fast PNG/JPEG encoding.

use std::io::{Cursor, Read as _};
use std::path::Path;

use fast_image_resize as fr;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::imageops::FilterType;
use image::{
    DynamicImage, ExtendedColorType, GrayImage, ImageEncoder as _, ImageReader, RgbImage, RgbaImage,
};
use zalo_domain::error::DomainResult;
use zalo_domain::ports::media::ImageCodecPort;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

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

/// Fast-path SIMD JPEG decoding via `zune-jpeg` with strict dimension and allocation bounds.
pub fn decode_jpeg_zune_bytes(bytes: &[u8]) -> Option<DynamicImage> {
    if bytes.len() < 3 || bytes[0] != 0xFF || bytes[1] != 0xD8 || bytes[2] != 0xFF {
        return None;
    }
    let opts = DecoderOptions::default()
        .set_max_width(MAX_IMAGE_DIM as usize)
        .set_max_height(MAX_IMAGE_DIM as usize);
    let mut dec = JpegDecoder::new_with_options(ZCursor::new(bytes), opts);
    dec.decode_headers().ok()?;
    let info = dec.info()?;
    let w = u32::from(info.width);
    let h = u32::from(info.height);
    if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return None;
    }
    let cs = dec.output_colorspace()?;
    let channels = match cs {
        ColorSpace::RGB => 3u64,
        ColorSpace::Luma => 1u64,
        ColorSpace::RGBA => 4u64,
        _ => return None,
    };
    if (w as u64).saturating_mul(h as u64).saturating_mul(channels) > MAX_IMAGE_ALLOC_BYTES {
        return None;
    }
    let pixels = dec.decode().ok()?;
    match cs {
        ColorSpace::RGB => RgbImage::from_raw(w, h, pixels).map(DynamicImage::ImageRgb8),
        ColorSpace::Luma => GrayImage::from_raw(w, h, pixels).map(DynamicImage::ImageLuma8),
        ColorSpace::RGBA => RgbaImage::from_raw(w, h, pixels).map(DynamicImage::ImageRgba8),
        _ => None,
    }
}

/// Decode PNG, JPEG, WebP, GIF, BMP, or JPEG XL from in-memory bytes.
pub fn decode_image_bytes(bytes: &[u8]) -> Result<DynamicImage, MediaError> {
    if let Some(img) = decode_jpeg_zune_bytes(bytes) {
        return Ok(img);
    }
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
    if let Ok(mut f) = std::fs::File::open(path)
        && let Ok(md) = f.metadata()
        && md.is_file()
        && md.len() > 3
        && md.len() <= MAX_IMAGE_ALLOC_BYTES
    {
        let mut head = [0u8; 3];
        if f.read_exact(&mut head).is_ok() && head == [0xFF, 0xD8, 0xFF] {
            let mut bytes = Vec::with_capacity(md.len() as usize);
            bytes.extend_from_slice(&head);
            if f.read_to_end(&mut bytes).is_ok()
                && let Some(img) = decode_jpeg_zune_bytes(&bytes)
            {
                return Ok(img);
            }
        }
    }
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

/// Returns `true` when `img` has an alpha channel with at least one non-opaque pixel.
pub fn image_has_transparency(img: &DynamicImage) -> bool {
    if !img.color().has_alpha() {
        return false;
    }
    match img {
        DynamicImage::ImageRgba8(buf) => buf.pixels().any(|p| p[3] < 255),
        DynamicImage::ImageLumaA8(buf) => buf.pixels().any(|p| p[1] < 255),
        DynamicImage::ImageRgba16(buf) => buf.pixels().any(|p| p[3] < u16::MAX),
        DynamicImage::ImageLumaA16(buf) => buf.pixels().any(|p| p[1] < u16::MAX),
        _ => img.to_rgba8().pixels().any(|p| p[3] < 255),
    }
}

/// Encode `DynamicImage` to RGB JPEG bytes at `quality` (`1..=100`).
pub fn encode_jpeg_bytes(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, MediaError> {
    let q = quality.clamp(1, 100);
    let owned;
    let rgb = match img.as_rgb8() {
        Some(r) => r,
        None => {
            owned = img.to_rgb8();
            &owned
        }
    };
    let (w, h) = rgb.dimensions();
    let mut out = Vec::with_capacity(((w as usize).saturating_mul(h as usize) / 4).max(1024));
    let mut enc = JpegEncoder::new_with_quality(&mut out, q);
    enc.encode_image(rgb)
        .map_err(|e| MediaError::Image(format!("jpeg encode: {e}")))?;
    Ok(out)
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

fn to_fir_resize_alg(filter: FilterType) -> fr::ResizeAlg {
    match filter {
        FilterType::Nearest => fr::ResizeAlg::Nearest,
        FilterType::Triangle => fr::ResizeAlg::Convolution(fr::FilterType::Bilinear),
        FilterType::CatmullRom => fr::ResizeAlg::Convolution(fr::FilterType::CatmullRom),
        FilterType::Gaussian => fr::ResizeAlg::Convolution(fr::FilterType::Gaussian),
        FilterType::Lanczos3 => fr::ResizeAlg::Convolution(fr::FilterType::Lanczos3),
    }
}

/// Resize `img` to exact `(dst_w, dst_h)` using SIMD `fast_image_resize`.
pub fn resize_simd(img: &DynamicImage, dst_w: u32, dst_h: u32, filter: FilterType) -> DynamicImage {
    let (src_w, src_h) = (img.width(), img.height());
    if dst_w == 0 || dst_h == 0 || src_w == 0 || src_h == 0 || (src_w == dst_w && src_h == dst_h) {
        return img.clone();
    }
    let opts = fr::ResizeOptions::new().resize_alg(to_fir_resize_alg(filter));
    let mut resizer = fr::Resizer::new();
    if !img.color().has_alpha() {
        let rgb = img.to_rgb8();
        if let Ok(src_img) =
            fr::images::Image::from_vec_u8(src_w, src_h, rgb.into_raw(), fr::PixelType::U8x3)
        {
            let mut dst_img = fr::images::Image::new(dst_w, dst_h, fr::PixelType::U8x3);
            if resizer.resize(&src_img, &mut dst_img, &opts).is_ok()
                && let Some(out) = RgbImage::from_raw(dst_w, dst_h, dst_img.into_vec())
            {
                return DynamicImage::ImageRgb8(out);
            }
        }
    } else {
        let rgba = img.to_rgba8();
        if let Ok(src_img) =
            fr::images::Image::from_vec_u8(src_w, src_h, rgba.into_raw(), fr::PixelType::U8x4)
        {
            let mut dst_img = fr::images::Image::new(dst_w, dst_h, fr::PixelType::U8x4);
            if resizer.resize(&src_img, &mut dst_img, &opts).is_ok()
                && let Some(out) = RgbaImage::from_raw(dst_w, dst_h, dst_img.into_vec())
            {
                return DynamicImage::ImageRgba8(out);
            }
        }
    }
    img.resize_exact(dst_w, dst_h, filter)
}

/// Downscale `img` proportionally to `max_width` using SIMD `fast_image_resize` without upscaling.
pub fn resize_thumbnail_exact_simd(img: &DynamicImage, max_width: u32) -> DynamicImage {
    if max_width == 0 || img.width() <= max_width {
        return img.clone();
    }
    let dst_h =
        ((img.height() as u64 * max_width as u64) / img.width().max(1) as u64).max(1) as u32;
    let filter = if max_width <= 256 {
        FilterType::Triangle
    } else {
        FilterType::CatmullRom
    };
    resize_simd(img, max_width, dst_h, filter)
}

/// Center-crop and resize `img` with cover aspect ratio to exact `(dst_w, dst_h)` RGBA8 via SIMD.
pub fn resize_and_center_crop_rgba(
    img: &DynamicImage,
    dst_w: u32,
    dst_h: u32,
) -> Result<RgbaImage, MediaError> {
    let (src_w, src_h) = (img.width(), img.height());
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err(MediaError::Image("invalid crop dimensions".into()));
    }
    let sw = src_w as f64;
    let sh = src_h as f64;
    let target_ar = dst_w as f64 / dst_h as f64;
    let src_ar = sw / sh;
    let (crop_x, crop_y, crop_w, crop_h) = if src_ar > target_ar {
        let cw = (sh * target_ar).clamp(1.0, sw);
        ((sw - cw) * 0.5, 0.0, cw, sh)
    } else {
        let ch = (sw / target_ar).clamp(1.0, sh);
        (0.0, (sh - ch) * 0.5, sw, ch)
    };
    let rgba = img.to_rgba8();
    let src_img =
        fr::images::Image::from_vec_u8(src_w, src_h, rgba.into_raw(), fr::PixelType::U8x4)
            .map_err(|e| MediaError::Image(format!("fast_image_resize src: {e}")))?;
    let mut dst_img = fr::images::Image::new(dst_w, dst_h, fr::PixelType::U8x4);
    let opts = fr::ResizeOptions::new()
        .crop(crop_x, crop_y, crop_w, crop_h)
        .resize_alg(fr::ResizeAlg::Convolution(fr::FilterType::CatmullRom));
    let mut resizer = fr::Resizer::new();
    resizer
        .resize(&src_img, &mut dst_img, &opts)
        .map_err(|e| MediaError::Image(format!("fast_image_resize crop: {e}")))?;
    RgbaImage::from_raw(dst_w, dst_h, dst_img.into_vec())
        .ok_or_else(|| MediaError::Image("invalid resized rgba buffer".into()))
}

/// Downscale `img` proportionally to `max_width` without ever upscaling smaller images.
pub fn resize_thumbnail(img: &DynamicImage, max_width: u32) -> DynamicImage {
    resize_thumbnail_exact_simd(img, max_width)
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

    #[test]
    fn zune_jpeg_decode_and_simd_resize_and_center_crop_work() {
        let mut rgb = RgbImage::new(120, 60);
        for (x, y, px) in rgb.enumerate_pixels_mut() {
            *px = image::Rgb([((x * 2) % 256) as u8, ((y * 4) % 256) as u8, 160]);
        }
        let dyn_rgb = DynamicImage::ImageRgb8(rgb);
        assert!(!image_has_transparency(&dyn_rgb));
        let jpg = encode_jpeg_bytes(&dyn_rgb, 88).expect("encode jpeg");
        let decoded = decode_jpeg_zune_bytes(&jpg).expect("zune jpeg decode");
        assert_eq!((decoded.width(), decoded.height()), (120, 60));

        let thumb = resize_thumbnail_exact_simd(&decoded, 60);
        assert_eq!((thumb.width(), thumb.height()), (60, 30));

        let cropped = resize_and_center_crop_rgba(&decoded, 40, 40).expect("center crop");
        assert_eq!((cropped.width(), cropped.height()), (40, 40));

        let mut rgba = RgbaImage::from_pixel(16, 16, image::Rgba([10, 20, 30, 255]));
        assert!(!image_has_transparency(&DynamicImage::ImageRgba8(
            rgba.clone()
        )));
        rgba.put_pixel(4, 4, image::Rgba([10, 20, 30, 128]));
        assert!(image_has_transparency(&DynamicImage::ImageRgba8(rgba)));
    }
}
