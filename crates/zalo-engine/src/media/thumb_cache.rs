//! JPEG/PNG disk thumbnail caching and bounded legacy PNG compaction.

use std::path::{Path, PathBuf};

use image::DynamicImage;

use super::nonce;
use crate::context::EngineContext;

pub(crate) const THUMB_JPEG_QUALITY: u8 = 82;
pub(crate) const PHOTO_JPEG_QUALITY: u8 = 92;
pub(crate) const MAX_THUMB_COMPACT_BATCH: usize = 64;

/// Return `(jpeg_path, png_path, legacy_png_path)` for a cached thumbnail width `w`.
pub(crate) fn thumb_cache_paths(
    dir: &Path,
    key: &str,
    legacy_key: &str,
    w: u32,
) -> (PathBuf, PathBuf, PathBuf) {
    (
        dir.join(format!("{key}-t{w}.jpg")),
        dir.join(format!("{key}-{w}.png")),
        dir.join(format!("{legacy_key}-{w}.png")),
    )
}

/// Look up an existing cached thumbnail in `.jpg` -> `.png` -> legacy `.png` priority order.
pub(crate) fn find_existing_thumb_path(
    dir: &Path,
    key: &str,
    legacy_key: &str,
    w: u32,
) -> Option<PathBuf> {
    let (jpg, png, legacy_png) = thumb_cache_paths(dir, key, legacy_key, w);
    for cand in [jpg, png, legacy_png] {
        if let Ok(md) = std::fs::metadata(&cand)
            && md.is_file()
            && md.len() > 0
        {
            return Some(cand);
        }
    }
    None
}

/// Encode a thumbnail to JPEG (Q82) when opaque or PNG when alpha transparency is present.
pub(crate) fn encode_thumb_for_disk(img: &DynamicImage) -> Result<(&'static str, Vec<u8>), String> {
    if zalo_media::image_has_transparency(img) {
        let bytes = zalo_media::encode_fast_png_bytes(img).map_err(|e| e.to_string())?;
        Ok(("png", bytes))
    } else {
        let bytes =
            zalo_media::encode_jpeg_bytes(img, THUMB_JPEG_QUALITY).map_err(|e| e.to_string())?;
        Ok(("jpg", bytes))
    }
}

/// Encode a full photo to JPEG (Q92) when opaque or fast PNG when alpha transparency is present.
pub(crate) fn encode_photo_for_disk(img: &DynamicImage) -> Result<Vec<u8>, String> {
    if zalo_media::image_has_transparency(img) {
        zalo_media::encode_fast_png_bytes(img).map_err(|e| e.to_string())
    } else {
        zalo_media::encode_jpeg_bytes(img, PHOTO_JPEG_QUALITY).map_err(|e| e.to_string())
    }
}

/// Determine the `data:` URI MIME prefix from the cache file extension and magic bytes.
pub(crate) fn data_uri_mime_for_path_and_bytes(path: &Path, bytes: &[u8]) -> &'static str {
    let is_jpg_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("jpg") || e.eq_ignore_ascii_case("jpeg"));
    if is_jpg_ext || bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "data:image/jpeg;base64,"
    } else {
        "data:image/png;base64,"
    }
}

fn parse_legacy_thumb_png_name(name: &str) -> Option<(&str, &str)> {
    let stem = name.strip_suffix(".png")?;
    let (prefix, width_str) = stem.rsplit_once('-')?;
    if !(prefix.len() == 24 || prefix.len() == 16) || !prefix.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    if width_str.is_empty() || !width_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((prefix, width_str))
}

/// Convert up to [`MAX_THUMB_COMPACT_BATCH`] legacy opaque `.png` thumbnails into Q82 `.jpg` files.
pub(crate) fn compact_legacy_png_thumbs(ctx: &EngineContext) -> usize {
    let guard = ctx.session_guard();
    let Ok(dir) = ctx.try_account_thumbs_dir() else {
        return 0;
    };
    compact_legacy_png_thumbs_in_dir(&dir, || ctx.check_session_guard(&guard))
}

pub(crate) fn compact_legacy_png_thumbs_in_dir(
    dir: &Path,
    mut keep_going: impl FnMut() -> bool,
) -> usize {
    if !dir.is_dir() {
        return 0;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut compacted = 0usize;
    let mut inspected = 0usize;
    for ent in rd.flatten() {
        if inspected >= MAX_THUMB_COMPACT_BATCH || !keep_going() {
            break;
        }
        let Ok(ft) = ent.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().into_owned();
        let Some((prefix, width_str)) = parse_legacy_thumb_png_name(&name) else {
            continue;
        };
        inspected += 1;
        let png_path = ent.path();
        let jpg_path = dir.join(format!("{prefix}-t{width_str}.jpg"));
        if let Ok(md) = std::fs::metadata(&jpg_path)
            && md.is_file()
            && md.len() > 0
        {
            if std::fs::remove_file(&png_path).is_ok() {
                compacted += 1;
            }
            continue;
        }
        let Ok(img) = zalo_media::decode_image_path(&png_path) else {
            continue;
        };
        if zalo_media::image_has_transparency(&img) {
            continue;
        }
        let Ok(jpg_bytes) = zalo_media::encode_jpeg_bytes(&img, THUMB_JPEG_QUALITY) else {
            continue;
        };
        let tmp_jpg = dir.join(format!("{prefix}-t{width_str}.jpg.part.{}", nonce()));
        if std::fs::write(&tmp_jpg, &jpg_bytes).is_ok() {
            if std::fs::rename(&tmp_jpg, &jpg_path).is_ok() {
                let _ = std::fs::remove_file(&png_path);
                compacted += 1;
            } else {
                let _ = std::fs::remove_file(&tmp_jpg);
            }
        }
    }
    compacted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    #[test]
    fn thumb_cache_encodes_opaque_jpeg_preserves_alpha_png_and_compacts_legacy_thumbs() {
        let opaque = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            32,
            32,
            image::Rgb([20, 140, 220]),
        ));
        let (ext_o, bytes_o) = encode_thumb_for_disk(&opaque).unwrap();
        assert_eq!(ext_o, "jpg");
        assert!(bytes_o.starts_with(&[0xFF, 0xD8, 0xFF]));

        let mut alpha_buf = image::RgbaImage::from_pixel(32, 32, image::Rgba([20, 140, 220, 255]));
        alpha_buf.put_pixel(1, 1, image::Rgba([20, 140, 220, 64]));
        let alpha_img = DynamicImage::ImageRgba8(alpha_buf);
        let (ext_a, bytes_a) = encode_thumb_for_disk(&alpha_img).unwrap();
        assert_eq!(ext_a, "png");
        assert!(bytes_a.starts_with(b"\x89PNG"));

        let seq = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("zaly-thumb-compact-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let opaque_key = "0123456789abcdef01234567";
        let alpha_key = "fedcba9876543210fedcba98";
        let opaque_png = dir.join(format!("{opaque_key}-256.png"));
        let alpha_png = dir.join(format!("{alpha_key}-256.png"));
        let sticker_png = dir.join("stk-static-1.png");
        let opaque_png_bytes = zalo_media::encode_fast_png_bytes(&opaque).unwrap();
        std::fs::write(&opaque_png, &opaque_png_bytes).unwrap();
        std::fs::write(&alpha_png, &bytes_a).unwrap();
        std::fs::write(&sticker_png, &opaque_png_bytes).unwrap();

        assert_eq!(
            data_uri_mime_for_path_and_bytes(&dir.join("x-t256.jpg"), &bytes_o),
            "data:image/jpeg;base64,"
        );
        assert_eq!(
            data_uri_mime_for_path_and_bytes(&alpha_png, &bytes_a),
            "data:image/png;base64,"
        );

        let compacted = compact_legacy_png_thumbs_in_dir(&dir, || true);
        assert_eq!(compacted, 1);
        assert!(!opaque_png.exists());
        let expected_jpg = dir.join(format!("{opaque_key}-t256.jpg"));
        assert!(expected_jpg.is_file());
        assert!(alpha_png.is_file(), "transparent PNG must stay PNG");
        assert!(sticker_png.is_file(), "sticker cache must not be touched");
        assert_eq!(
            find_existing_thumb_path(&dir, opaque_key, "0000000000000000", 256),
            Some(expected_jpg)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
