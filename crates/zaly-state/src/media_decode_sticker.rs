//! Bounded Pure-Rust animated sticker decoders for Zalo sprite sheets, Animated WebP,
//! APNG, GIF, and Zalo ZIP sticker archives (`metadata` + frame images / embedded `.webp`).

use std::io::{Cursor, Read as _};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::RenderImage;
use image::{AnimationDecoder as _, Frame, ImageDecoder as _, RgbaImage};
use smallvec::SmallVec;
use zalo_domain::model::sticker::StickerAsset;

use crate::media_decode::{
    MAX_DECODE_ALLOC_BYTES, MAX_DECODE_DIM, MAX_DECODE_PIXELS, MAX_STICKER_DECODE_BYTES,
    STICKER_ATLAS_PAD, decode_bounded_dynamic_image, gif_header_dims_allowed, pad_bgra_transparent,
    rgba_to_bgra_in_place,
};
use crate::media_pools::StickerFrames;

const MAX_SPRITE_SHEET_WIDTH: u32 = 32_768;
const MAX_SPRITE_SHEET_HEIGHT: u32 = 1024;
const MAX_ANIM_STICKER_DIM: u32 = 1024;
const MAX_ANIM_STICKER_PIXELS: u64 = 1_048_576;
const MAX_STICKER_FRAME_DIM: u32 = 240;
const MAX_STICKER_FRAMES: usize = 72;
const MAX_STICKER_ZIP_BYTES: usize = 12 * 1024 * 1024;
const MAX_STICKER_ZIP_ENTRIES: usize = 128;
const MAX_STICKER_ZIP_ENTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_STICKER_ZIP_TOTAL_BYTES: usize = 24 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 16 * 1024;
const TRANSIENT_UPGRADE_BACKOFF_SECS: u64 = 15;

fn push_sticker_frame(
    mut rgba: RgbaImage,
    frames: &mut Vec<Arc<RenderImage>>,
    total_bytes: &mut usize,
) -> bool {
    let (rw, rh) = rgba.dimensions();
    if rw == 0
        || rh == 0
        || rw > MAX_DECODE_DIM
        || rh > MAX_DECODE_DIM
        || (rw as u64).saturating_mul(rh as u64) > MAX_DECODE_PIXELS
    {
        return false;
    }
    if rw > MAX_STICKER_FRAME_DIM || rh > MAX_STICKER_FRAME_DIM {
        let scale = MAX_STICKER_FRAME_DIM as f64 / (rw.max(rh).max(1) as f64);
        let nw = ((rw as f64 * scale).round() as u32).max(1);
        let nh = ((rh as f64 * scale).round() as u32).max(1);
        rgba = image::imageops::resize(&rgba, nw, nh, image::imageops::FilterType::Triangle);
    }
    rgba_to_bgra_in_place(rgba.as_mut());
    let padded = pad_bgra_transparent(&rgba, STICKER_ATLAS_PAD);
    let fbytes = (padded.width() as usize)
        .saturating_mul(padded.height() as usize)
        .saturating_mul(4);
    if !frames.is_empty() && total_bytes.saturating_add(fbytes) > MAX_STICKER_DECODE_BYTES {
        return false;
    }
    *total_bytes = total_bytes.saturating_add(fbytes);
    let mut sv = SmallVec::<[Frame; 1]>::new();
    sv.push(Frame::new(padded));
    frames.push(Arc::new(RenderImage::new(sv)));
    true
}

fn decode_sprite_sheet_image(bytes: &[u8]) -> Option<image::DynamicImage> {
    let dim_reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let (w, h) = dim_reader.into_dimensions().ok()?;
    if w == 0
        || h == 0
        || w > MAX_SPRITE_SHEET_WIDTH
        || h > MAX_SPRITE_SHEET_HEIGHT
        || (w as u64).saturating_mul(h as u64) > MAX_DECODE_PIXELS
    {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SPRITE_SHEET_WIDTH);
    limits.max_image_height = Some(MAX_SPRITE_SHEET_HEIGHT);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);
    reader.decode().ok()
}

pub(crate) fn decode_sticker_frames_from_sprite(
    bytes: &[u8],
    total_frames: usize,
    duration_ms: u32,
) -> Option<Arc<StickerFrames>> {
    let dyn_img = decode_sprite_sheet_image(bytes)?;
    let rgba = dyn_img.to_rgba8();
    let (full_w, full_h) = rgba.dimensions();
    let count = total_frames.clamp(1, MAX_STICKER_FRAMES);
    let frame_w = full_w / (count as u32).max(1);
    if frame_w == 0 || full_h == 0 || frame_w > 1024 || full_h > 1024 {
        return None;
    }
    let mut frames = Vec::with_capacity(count);
    let mut total_bytes = 0usize;
    for idx in 0..count {
        let x0 = idx as u32 * frame_w;
        let sub = image::imageops::crop_imm(&rgba, x0, 0, frame_w, full_h).to_image();
        if !push_sticker_frame(sub, &mut frames, &mut total_bytes) {
            break;
        }
    }
    if frames.is_empty() {
        return None;
    }
    let delay_ms = if duration_ms > 0 {
        if duration_ms > 500 && count > 1 {
            (duration_ms / (count as u32)).clamp(35, 400)
        } else {
            duration_ms.clamp(35, 400)
        }
    } else {
        (1000 / (count as u32).clamp(6, 15)).clamp(65, 120)
    };
    Some(Arc::new(StickerFrames {
        frames,
        delay_ms,
        retry_upgrade_at: None,
        upgrade_attempts: 0,
    }))
}

fn delay_from_frame(frame: &Frame) -> Option<u32> {
    let (num, den) = frame.delay().numer_denom_ms();
    if num > 0 && den > 0 {
        Some((num / den).clamp(35, 450))
    } else {
        None
    }
}

fn anim_sticker_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_ANIM_STICKER_DIM);
    limits.max_image_height = Some(MAX_ANIM_STICKER_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

fn decode_animated_webp_sticker(bytes: &[u8]) -> Option<Arc<StickerFrames>> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return None;
    }
    let mut dec = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)).ok()?;
    if !dec.has_animation() {
        return None;
    }
    let (w, h) = dec.dimensions();
    if w == 0
        || h == 0
        || w > MAX_ANIM_STICKER_DIM
        || h > MAX_ANIM_STICKER_DIM
        || (w as u64).saturating_mul(h as u64) > MAX_ANIM_STICKER_PIXELS
    {
        return None;
    }
    dec.set_limits(anim_sticker_limits()).ok()?;

    let mut frames = Vec::new();
    let mut delay_sum = 0u64;
    let mut delay_cnt = 0u64;
    let mut total_bytes = 0usize;
    for f in dec.into_frames().flatten().take(MAX_STICKER_FRAMES) {
        if let Some(d) = delay_from_frame(&f) {
            delay_sum += u64::from(d);
            delay_cnt += 1;
        }
        if !push_sticker_frame(f.into_buffer(), &mut frames, &mut total_bytes) {
            break;
        }
    }
    if frames.len() <= 1 {
        return None;
    }
    let delay_ms = delay_sum
        .checked_div(delay_cnt)
        .map_or(80, |avg| (avg as u32).clamp(35, 450));
    Some(Arc::new(StickerFrames {
        frames,
        delay_ms,
        retry_upgrade_at: None,
        upgrade_attempts: 0,
    }))
}

fn decode_apng_sticker(bytes: &[u8]) -> Option<Arc<StickerFrames>> {
    if bytes.len() < 33 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let mut dec = image::codecs::png::PngDecoder::new(Cursor::new(bytes)).ok()?;
    if !dec.is_apng().unwrap_or(false) {
        return None;
    }
    let (w, h) = dec.dimensions();
    if w == 0
        || h == 0
        || w > MAX_ANIM_STICKER_DIM
        || h > MAX_ANIM_STICKER_DIM
        || (w as u64).saturating_mul(h as u64) > MAX_ANIM_STICKER_PIXELS
    {
        return None;
    }
    dec.set_limits(anim_sticker_limits()).ok()?;

    let apng = dec.apng().ok()?;
    let mut frames = Vec::new();
    let mut delay_sum = 0u64;
    let mut delay_cnt = 0u64;
    let mut total_bytes = 0usize;
    for f in apng.into_frames().flatten().take(MAX_STICKER_FRAMES) {
        if let Some(d) = delay_from_frame(&f) {
            delay_sum += u64::from(d);
            delay_cnt += 1;
        }
        if !push_sticker_frame(f.into_buffer(), &mut frames, &mut total_bytes) {
            break;
        }
    }
    if frames.len() <= 1 {
        return None;
    }
    let delay_ms = delay_sum
        .checked_div(delay_cnt)
        .map_or(85, |avg| (avg as u32).clamp(35, 450));
    Some(Arc::new(StickerFrames {
        frames,
        delay_ms,
        retry_upgrade_at: None,
        upgrade_attempts: 0,
    }))
}

fn decode_gif_sticker(bytes: &[u8]) -> Option<Arc<StickerFrames>> {
    if !gif_header_dims_allowed(bytes) {
        return None;
    }
    let mut dec = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).ok()?;
    let (w, h) = dec.dimensions();
    if w == 0
        || h == 0
        || w > MAX_ANIM_STICKER_DIM
        || h > MAX_ANIM_STICKER_DIM
        || (w as u64).saturating_mul(h as u64) > MAX_ANIM_STICKER_PIXELS
    {
        return None;
    }
    dec.set_limits(anim_sticker_limits()).ok()?;
    let mut frames = Vec::new();
    let mut delay_sum = 0u64;
    let mut delay_cnt = 0u64;
    let mut total_bytes = 0usize;
    for f in dec.into_frames().flatten().take(MAX_STICKER_FRAMES) {
        if let Some(d) = delay_from_frame(&f) {
            delay_sum += u64::from(d);
            delay_cnt += 1;
        }
        if !push_sticker_frame(f.into_buffer(), &mut frames, &mut total_bytes) {
            break;
        }
    }
    if frames.is_empty() {
        return None;
    }
    let delay_ms = delay_sum
        .checked_div(delay_cnt)
        .map_or(85, |avg| (avg as u32).clamp(40, 300));
    Some(Arc::new(StickerFrames {
        frames,
        delay_ms,
        retry_upgrade_at: None,
        upgrade_attempts: 0,
    }))
}

fn find_zip_offset(bytes: &[u8]) -> Option<usize> {
    let limit = bytes.len().min(64);
    if limit < 4 {
        return None;
    }
    bytes[..limit].windows(4).position(|w| w == b"PK\x03\x04")
}

fn natural_frame_sort_key(name: &str) -> (u8, u64, String) {
    let lower = name.to_ascii_lowercase();
    let stem = lower.rsplit_once('.').map(|(s, _)| s).unwrap_or(&lower);
    let digits: String = stem.chars().take_while(|c| c.is_ascii_digit()).collect();
    if let Ok(num) = digits.parse::<u64>() {
        (0, num, lower)
    } else {
        (1, u64::MAX, lower)
    }
}

fn is_root_image_entry(name: &str) -> bool {
    if name.contains('/') || name.contains('\\') || name.starts_with('.') {
        return false;
    }
    let low = name.to_ascii_lowercase();
    low.ends_with(".png")
        || low.ends_with(".webp")
        || low.ends_with(".jpg")
        || low.ends_with(".jpeg")
        || low.ends_with(".gif")
}

pub(crate) fn parse_zalo_metadata_delay_ms(raw: &[u8]) -> Option<u32> {
    let v: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let dur = v.get("duration")?;
    if let Some(arr) = dur.as_array() {
        let mut sum = 0u64;
        let mut cnt = 0u64;
        for item in arr {
            if let Some(n) = item.as_u64()
                && n > 0
            {
                sum += n;
                cnt += 1;
            }
        }
        if let Some(avg) = sum.checked_div(cnt) {
            return Some((avg as u32).clamp(35, 450));
        }
    } else if let Some(n) = dur.as_u64()
        && n > 0
    {
        return Some((n as u32).clamp(35, 450));
    }
    None
}

/// Decode a Zalo sticker ZIP archive (either raw ZIP from `/webpc` or binary-prefixed from
/// `/api/emoticon/sticker`), supporting embedded animated `.webp` files (e.g. `fss_<id>.webp`)
/// as well as naturally sorted PNG frame sequences (`01.png..NN.png` / `1.png..N.png`).
pub(crate) fn decode_sticker_frames_from_zip(bytes: &[u8]) -> Option<Arc<StickerFrames>> {
    let off = find_zip_offset(bytes)?;
    let zip_slice = &bytes[off..];
    if zip_slice.len() > MAX_STICKER_ZIP_BYTES {
        return None;
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_slice)).ok()?;
    let entry_count = archive.len().min(MAX_STICKER_ZIP_ENTRIES);

    let mut meta_delay: Option<u32> = None;
    let mut webp_indices: Vec<(usize, String)> = Vec::new();
    let mut frame_indices: Vec<(usize, String)> = Vec::new();
    let mut total_uncompressed = 0usize;

    for i in 0..entry_count {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let Ok(name) = entry.name() else {
            continue;
        };
        let name = name.into_owned();
        if name == "metadata" && entry.size() <= MAX_METADATA_BYTES as u64 {
            let mut buf = Vec::new();
            if entry
                .take(MAX_METADATA_BYTES as u64 + 1)
                .read_to_end(&mut buf)
                .is_ok()
                && buf.len() <= MAX_METADATA_BYTES
            {
                total_uncompressed = total_uncompressed.saturating_add(buf.len());
                meta_delay = parse_zalo_metadata_delay_ms(&buf);
            }
            continue;
        }
        if !is_root_image_entry(&name) {
            continue;
        }
        if name.to_ascii_lowercase().ends_with(".webp") {
            webp_indices.push((i, name.clone()));
        }
        frame_indices.push((i, name));
    }

    // 1. Prefer an embedded animated WebP (e.g. `fss_<id>.webp`) when present, sharing the
    //    cumulative decompression byte cap across all archive reads.
    webp_indices.sort_by_key(|(_, name)| natural_frame_sort_key(name));
    for (idx, _) in webp_indices {
        let remaining = MAX_STICKER_ZIP_TOTAL_BYTES.saturating_sub(total_uncompressed);
        if remaining == 0 {
            break;
        }
        let Ok(entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.is_symlink() || entry.size() > MAX_STICKER_ZIP_ENTRY_BYTES as u64 {
            continue;
        }
        let read_cap = remaining.min(MAX_STICKER_ZIP_ENTRY_BYTES);
        let mut buf = Vec::new();
        if entry
            .take(read_cap as u64 + 1)
            .read_to_end(&mut buf)
            .is_err()
        {
            continue;
        }
        total_uncompressed = total_uncompressed.saturating_add(buf.len());
        if buf.len() <= read_cap
            && let Some(sf) = decode_animated_webp_sticker(&buf)
        {
            return Some(sf);
        }
        if total_uncompressed >= MAX_STICKER_ZIP_TOTAL_BYTES {
            break;
        }
    }

    // 2. Otherwise decode naturally sorted root-level frame images (`1.png`, `2.png`, ..., `10.png`).
    frame_indices.sort_by_key(|(_, name)| natural_frame_sort_key(name));
    let mut frames = Vec::new();
    let mut total_gpu_bytes = 0usize;
    for (idx, _) in frame_indices.into_iter().take(MAX_STICKER_FRAMES) {
        let remaining = MAX_STICKER_ZIP_TOTAL_BYTES.saturating_sub(total_uncompressed);
        if remaining == 0 {
            break;
        }
        let Ok(entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.is_symlink() || entry.size() > MAX_STICKER_ZIP_ENTRY_BYTES as u64 {
            continue;
        }
        let read_cap = remaining.min(MAX_STICKER_ZIP_ENTRY_BYTES);
        let mut buf = Vec::new();
        if entry
            .take(read_cap as u64 + 1)
            .read_to_end(&mut buf)
            .is_err()
        {
            continue;
        }
        total_uncompressed = total_uncompressed.saturating_add(buf.len());
        if buf.len() > read_cap {
            break;
        }
        if let Some(dyn_img) = decode_bounded_dynamic_image(&buf)
            && !push_sticker_frame(dyn_img.to_rgba8(), &mut frames, &mut total_gpu_bytes)
        {
            break;
        }
        if total_uncompressed >= MAX_STICKER_ZIP_TOTAL_BYTES {
            break;
        }
    }
    if frames.is_empty() {
        return None;
    }
    let delay_ms = meta_delay.unwrap_or(90);
    Some(Arc::new(StickerFrames {
        frames,
        delay_ms,
        retry_upgrade_at: None,
        upgrade_attempts: 0,
    }))
}

pub(crate) fn decode_sticker_frames_from_bytes(bytes: &[u8]) -> Option<Arc<StickerFrames>> {
    if find_zip_offset(bytes).is_some()
        && let Some(sf) = decode_sticker_frames_from_zip(bytes)
    {
        return Some(sf);
    }
    if let Some(sf) = decode_animated_webp_sticker(bytes) {
        return Some(sf);
    }
    if let Some(sf) = decode_apng_sticker(bytes) {
        return Some(sf);
    }
    if let Some(sf) = decode_gif_sticker(bytes) {
        return Some(sf);
    }
    let dyn_img = decode_bounded_dynamic_image(bytes)?;
    let mut frames = Vec::with_capacity(1);
    let mut total_bytes = 0usize;
    if !push_sticker_frame(dyn_img.to_rgba8(), &mut frames, &mut total_bytes) || frames.is_empty() {
        return None;
    }
    Some(Arc::new(StickerFrames {
        frames,
        delay_ms: 90,
        retry_upgrade_at: None,
        upgrade_attempts: 0,
    }))
}

pub(crate) fn decode_sticker_asset(asset: StickerAsset) -> Option<Arc<StickerFrames>> {
    match asset {
        StickerAsset::SpriteSheet {
            bytes,
            frames,
            duration_ms,
        } => decode_sticker_frames_from_sprite(&bytes, frames as usize, duration_ms),
        StickerAsset::ZipArchive { bytes } => decode_sticker_frames_from_zip(&bytes),
        StickerAsset::ImageBytes {
            bytes,
            animation_fetch_failed,
        } => {
            let sf = decode_sticker_frames_from_bytes(&bytes)?;
            if animation_fetch_failed && sf.frames.len() <= 1 {
                Some(Arc::new(StickerFrames {
                    frames: sf.frames.clone(),
                    delay_ms: sf.delay_ms,
                    retry_upgrade_at: Some(
                        Instant::now() + Duration::from_secs(TRANSIENT_UPGRADE_BACKOFF_SECS),
                    ),
                    upgrade_attempts: 0,
                }))
            } else {
                Some(sf)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    fn encode_solid_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(rgba));
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    fn build_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for (name, data) in entries {
                writer.start_file(*name, opts).expect("start zip entry");
                writer.write_all(data).expect("write zip entry");
            }
            writer.finish().expect("finish zip");
        }
        cursor.into_inner()
    }

    #[test]
    fn parse_zalo_metadata_delay_ms_supports_array_and_scalar_durations() {
        assert_eq!(
            parse_zalo_metadata_delay_ms(br#"{"duration":[150]}"#),
            Some(150)
        );
        assert_eq!(
            parse_zalo_metadata_delay_ms(br#"{"duration":[80,120]}"#),
            Some(100)
        );
        assert_eq!(
            parse_zalo_metadata_delay_ms(br#"{"duration":95}"#),
            Some(95)
        );
        assert_eq!(
            parse_zalo_metadata_delay_ms(br#"{"duration":[5]}"#),
            Some(35)
        );
        assert_eq!(parse_zalo_metadata_delay_ms(b"not-json"), None);
    }

    #[test]
    fn decode_sticker_frames_from_zip_decodes_21_byte_prefixed_multi_frame_png_in_natural_order() {
        let red = encode_solid_png(16, 16, [255, 0, 0, 255]);
        let green = encode_solid_png(16, 16, [0, 255, 0, 255]);
        let blue = encode_solid_png(16, 16, [0, 0, 255, 255]);
        let ignored = encode_solid_png(16, 16, [120, 120, 120, 255]);

        let raw_zip = build_zip(&[
            ("metadata", br#"{"duration":[120]}"#),
            ("android/01.png", &ignored),
            ("10.png", &blue),
            ("2.png", &green),
            ("1.png", &red),
        ]);
        let mut prefixed = vec![0x42u8; 21];
        prefixed.extend_from_slice(&raw_zip);

        let sf = decode_sticker_frames_from_zip(&prefixed).expect("decode sticker zip");
        assert_eq!(sf.frames.len(), 3);
        assert_eq!(sf.delay_ms, 120);
        assert!(sf.retry_upgrade_at.is_none());

        // GPUI RenderImage stores BGRA pixels padded by `STICKER_ATLAS_PAD` transparent border.
        // Check an interior pixel per frame:
        // red -> [0, 0, 255, 255], green -> [0, 255, 0, 255], blue -> [255, 0, 0, 255].
        let pad = STICKER_ATLAS_PAD as usize;
        let stride = 16 + 2 * pad;
        let px_off = (pad * stride + pad) * 4;
        let p0 = sf.frames[0].as_bytes(0).expect("frame 0 bytes");
        let p1 = sf.frames[1].as_bytes(0).expect("frame 1 bytes");
        let p2 = sf.frames[2].as_bytes(0).expect("frame 2 bytes");
        assert_eq!(&p0[px_off..px_off + 4], &[0, 0, 255, 255]);
        assert_eq!(&p1[px_off..px_off + 4], &[0, 255, 0, 255]);
        assert_eq!(&p2[px_off..px_off + 4], &[255, 0, 0, 255]);
    }

    #[test]
    fn decode_sticker_frames_from_sprite_supports_wide_strip_beyond_8192px_and_duration() {
        // 65 frames * 128px = 8320px (> 8192px legacy MAX_IMAGE_DIM)
        let bytes = encode_solid_png(8320, 128, [30, 144, 255, 255]);
        let sf = decode_sticker_frames_from_sprite(&bytes, 65, 6500).expect("decode wide sprite");
        assert_eq!(sf.frames.len(), 65);
        assert_eq!(sf.delay_ms, 100);
        assert!(sf.retry_upgrade_at.is_none());
    }

    #[test]
    fn decode_sticker_asset_marks_retry_upgrade_only_on_transient_single_frame_fallback() {
        let single_png = encode_solid_png(16, 16, [200, 100, 50, 255]);
        let transient = decode_sticker_asset(StickerAsset::ImageBytes {
            bytes: single_png.clone(),
            animation_fetch_failed: true,
        })
        .expect("transient single frame");
        assert_eq!(transient.frames.len(), 1);
        assert!(transient.retry_upgrade_at.is_some());

        let confirmed_static = decode_sticker_asset(StickerAsset::ImageBytes {
            bytes: single_png,
            animation_fetch_failed: false,
        })
        .expect("confirmed static frame");
        assert_eq!(confirmed_static.frames.len(), 1);
        assert!(confirmed_static.retry_upgrade_at.is_none());
    }

    #[test]
    fn zip_decoder_skips_symlinks_and_shares_cumulative_budget_across_webp_and_frames() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .add_symlink("1.png", "/etc/passwd", SimpleFileOptions::default())
                .expect("add symlink");
            writer.finish().expect("finish symlink zip");
        }
        assert!(decode_sticker_frames_from_zip(&cursor.into_inner()).is_none());

        // 7 deflated 4 MiB non-animated `.webp` entries exhaust the 24 MiB shared budget in loop 1,
        // so loop 2 must not decompress additional frames afterward.
        let zeros = vec![0u8; MAX_STICKER_ZIP_ENTRY_BYTES];
        let red = encode_solid_png(16, 16, [255, 0, 0, 255]);
        let mut cur = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cur);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for i in 1..=7 {
                writer
                    .start_file(format!("{i}.webp"), opts)
                    .expect("start webp");
                writer.write_all(&zeros).expect("write zeros");
            }
            writer.start_file("99.png", opts).expect("start png");
            writer.write_all(&red).expect("write png");
            writer.finish().expect("finish zip");
        }
        assert!(decode_sticker_frames_from_zip(&cur.into_inner()).is_none());
    }

    #[test]
    fn gif_decoder_rejects_oversized_canvas_above_animated_sticker_cap() {
        // Minimal GIF89a header claiming 2048x2048 (> MAX_ANIM_STICKER_DIM = 1024).
        let mut gif = Vec::new();
        gif.extend_from_slice(b"GIF89a");
        gif.extend_from_slice(&2048u16.to_le_bytes());
        gif.extend_from_slice(&2048u16.to_le_bytes());
        gif.extend_from_slice(&[0x00, 0x00, 0x00, 0x3B]);
        assert!(decode_gif_sticker(&gif).is_none());
    }
}
