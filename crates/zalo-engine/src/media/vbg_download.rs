//! On-demand selfie segmentation ONNX model downloader (HTTPS + SHA-256 verified)
//! and validated custom virtual background image importer.

use std::io::{Cursor, Read as _, Write as _};
use std::path::{Path, PathBuf};

use image::GenericImageView as _;
use sha2::{Digest as _, Sha256};
use zalo_media::video::segmentation::{
    SELFIE_SEG_MAX_BYTES, SELFIE_SEG_MODEL_BYTES, SELFIE_SEG_MODEL_SHA256, SELFIE_SEG_MODEL_URL,
};

use super::nonce;
use super::ocr::{build_hf_download_client, hf_host_allowed};
use crate::context::EngineContext;

const MAX_VBG_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_VBG_DIM: u32 = 4096;
const VBG_OUT_WIDTH: u32 = 640;
const VBG_OUT_HEIGHT: u32 = 480;

/// Canonical path to the pinned MediaPipe selfie segmentation ONNX model.
pub(crate) fn selfie_seg_model_path(data_dir: &Path) -> PathBuf {
    data_dir
        .join("models")
        .join("selfie_seg_v1")
        .join("model.onnx")
}

/// Return `true` when the pinned selfie segmentation ONNX model exists on disk with expected size.
pub(crate) fn is_selfie_seg_model_installed(data_dir: &Path) -> bool {
    let path = selfie_seg_model_path(data_dir);
    std::fs::metadata(&path).is_ok_and(|md| md.is_file() && md.len() == SELFIE_SEG_MODEL_BYTES)
}

/// Return the installed model path when verified on disk.
pub(crate) fn installed_selfie_seg_model_path(data_dir: &Path) -> Option<PathBuf> {
    if is_selfie_seg_model_installed(data_dir) {
        Some(selfie_seg_model_path(data_dir))
    } else {
        None
    }
}

/// Download the pinned selfie segmentation ONNX model if not already installed, verifying
/// HTTPS + HuggingFace host allowlist, byte cap, and SHA-256 checksum before atomic rename.
pub(crate) async fn ensure_selfie_seg_model<F>(
    ctx: &EngineContext,
    mut on_progress: F,
) -> Result<PathBuf, String>
where
    F: FnMut(u8) + Send,
{
    let dest = selfie_seg_model_path(&ctx.data_dir);
    if is_selfie_seg_model_installed(&ctx.data_dir) {
        on_progress(100);
        return Ok(dest);
    }
    if !SELFIE_SEG_MODEL_URL.starts_with("https://huggingface.co/") {
        return Err("refused non-allowlisted segmentation model URL".into());
    }
    if let Some(parent) = dest.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("create segmentation model dir: {e}"))?;
    }

    let client = build_hf_download_client()?;
    let mut resp = client
        .get(SELFIE_SEG_MODEL_URL)
        .send()
        .await
        .map_err(|e| format!("download segmentation model: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!(
            "download segmentation model failed: HTTP {}",
            resp.status()
        ));
    }
    if resp.url().scheme() != "https" || !resp.url().host_str().is_some_and(hf_host_allowed) {
        return Err("segmentation model final URL violated HTTPS / HuggingFace allowlist".into());
    }
    let content_len = resp.content_length().unwrap_or(0);
    if content_len > SELFIE_SEG_MAX_BYTES {
        return Err("segmentation model exceeds max allowed size".into());
    }

    let tmp_dest = dest.with_extension(format!("part.{}", nonce()));
    let cap = content_len.clamp(SELFIE_SEG_MODEL_BYTES, SELFIE_SEG_MAX_BYTES) as usize;
    let mut out_bytes = Vec::with_capacity(cap);
    let mut hasher = Sha256::new();
    let mut received: u64 = 0;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("read segmentation model: {e}"))?
    {
        received = received.saturating_add(chunk.len() as u64);
        if received > SELFIE_SEG_MAX_BYTES {
            let _ = tokio::fs::remove_file(&tmp_dest).await;
            return Err("segmentation model exceeded byte limit during download".into());
        }
        hasher.update(&chunk);
        out_bytes.extend_from_slice(&chunk);
        let total_est = if content_len > 0 {
            content_len
        } else {
            SELFIE_SEG_MODEL_BYTES
        };
        let pct = ((received as f32 / total_est as f32).clamp(0.0, 1.0) * 99.0).round() as u8;
        on_progress(pct.min(99));
    }

    if out_bytes.len() as u64 != SELFIE_SEG_MODEL_BYTES {
        return Err(format!(
            "unexpected segmentation model byte length: expected {SELFIE_SEG_MODEL_BYTES}, got {}",
            out_bytes.len()
        ));
    }

    let digest = hasher.finalize();
    let mut digest_hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut digest_hex, "{b:02x}");
    }
    if digest_hex != SELFIE_SEG_MODEL_SHA256 {
        return Err(format!(
            "SHA-256 mismatch for segmentation model: expected {SELFIE_SEG_MODEL_SHA256}, got {digest_hex}"
        ));
    }

    tokio::fs::write(&tmp_dest, &out_bytes)
        .await
        .map_err(|e| format!("write segmentation model: {e}"))?;
    if let Err(e) = tokio::fs::rename(&tmp_dest, &dest).await {
        let _ = tokio::fs::remove_file(&tmp_dest).await;
        return Err(format!("finalize segmentation model: {e}"));
    }
    on_progress(100);
    Ok(dest)
}

/// Validate a user-selected virtual background image (reject symlinks, non-regular files,
/// files `> 16 MiB`, and dimensions `> 4096x4096`), cover-crop/resize to `640x480`, and
/// store safely (`0600`) inside `<account_data_dir>/vbg_custom.png`.
pub(crate) fn validate_and_import_vbg_image(
    ctx: &EngineContext,
    src_path: &Path,
) -> Result<PathBuf, String> {
    let meta = std::fs::symlink_metadata(src_path)
        .map_err(|e| format!("cannot inspect background image: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("virtual background image must not be a symlink".into());
    }
    if !meta.is_file() {
        return Err("virtual background image must be a regular file".into());
    }
    if meta.len() == 0 {
        return Err("virtual background image is empty".into());
    }
    if meta.len() > MAX_VBG_FILE_BYTES {
        return Err("virtual background image exceeds 16 MiB limit".into());
    }

    let file =
        std::fs::File::open(src_path).map_err(|e| format!("cannot open background image: {e}"))?;
    let opened_meta = file
        .metadata()
        .map_err(|e| format!("cannot inspect opened background image: {e}"))?;
    if !opened_meta.is_file() || opened_meta.len() > MAX_VBG_FILE_BYTES {
        return Err("virtual background image failed size/type verification".into());
    }

    let mut bytes = Vec::with_capacity(opened_meta.len().min(MAX_VBG_FILE_BYTES) as usize);
    file.take(MAX_VBG_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("failed reading virtual background image: {e}"))?;
    if bytes.is_empty() || bytes.len() as u64 > MAX_VBG_FILE_BYTES {
        return Err("virtual background image exceeds 16 MiB limit".into());
    }

    let reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| format!("unsupported background image format: {e}"))?;
    let (w, h) = reader
        .into_dimensions()
        .map_err(|e| format!("invalid background image header: {e}"))?;
    if w == 0 || h == 0 {
        return Err("background image has zero dimensions".into());
    }
    if w > MAX_VBG_DIM || h > MAX_VBG_DIM {
        return Err(format!(
            "background image dimensions ({w}x{h}) exceed {MAX_VBG_DIM}x{MAX_VBG_DIM} limit"
        ));
    }

    let decoded = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .map_err(|e| format!("unsupported background image format: {e}"))?
        .decode()
        .map_err(|e| format!("failed to decode background image: {e}"))?;

    let (sw, sh) = decoded.dimensions();
    let (crop_x, crop_y, crop_w, crop_h) = if u64::from(sw) * u64::from(VBG_OUT_HEIGHT)
        > u64::from(sh) * u64::from(VBG_OUT_WIDTH)
    {
        let cw = ((u64::from(sh) * u64::from(VBG_OUT_WIDTH)) / u64::from(VBG_OUT_HEIGHT)) as u32;
        let cw = cw.clamp(1, sw);
        ((sw - cw) / 2, 0, cw, sh)
    } else {
        let ch = ((u64::from(sw) * u64::from(VBG_OUT_HEIGHT)) / u64::from(VBG_OUT_WIDTH)) as u32;
        let ch = ch.clamp(1, sh);
        (0, (sh - ch) / 2, sw, ch)
    };
    let cropped = decoded.crop_imm(crop_x, crop_y, crop_w, crop_h);
    let resized = cropped.resize_exact(
        VBG_OUT_WIDTH,
        VBG_OUT_HEIGHT,
        image::imageops::FilterType::Lanczos3,
    );

    let mut png_bytes = Vec::new();
    resized
        .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .map_err(|e| format!("failed encoding background PNG: {e}"))?;

    let acct_dir = ctx.try_account_data_dir()?;
    std::fs::create_dir_all(&acct_dir)
        .map_err(|e| format!("failed creating account directory: {e}"))?;
    let dest = acct_dir.join("vbg_custom.png");
    let tmp = acct_dir.join(format!("vbg_custom.part.{}", nonce()));
    write_restricted_file(&tmp, &png_bytes)?;
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("failed finalizing custom background: {e}"));
    }
    Ok(dest)
}

fn write_restricted_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| format!("failed creating background file: {e}"))?;
    f.write_all(bytes)
        .map_err(|e| format!("failed writing background file: {e}"))?;
    f.sync_all()
        .map_err(|e| format!("failed syncing background file: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::MediaService;
    use crate::media::tests::test_ctx;

    #[test]
    fn selfie_seg_model_path_and_installed_size_check() {
        let (ctx, dir) = test_ctx("vbg-model-path");
        let svc = MediaService::new(&ctx);
        let expected = dir.join("models").join("selfie_seg_v1").join("model.onnx");
        assert_eq!(svc.selfie_seg_model_path(), expected);
        assert!(!svc.is_selfie_seg_model_installed());

        std::fs::create_dir_all(expected.parent().unwrap()).unwrap();
        // Wrong/truncated size must report not installed.
        std::fs::write(&expected, vec![0u8; 128]).unwrap();
        assert!(!svc.is_selfie_seg_model_installed());

        // Exact pinned byte size reports installed.
        std::fs::write(&expected, vec![0u8; SELFIE_SEG_MODEL_BYTES as usize]).unwrap();
        assert!(svc.is_selfie_seg_model_installed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn validate_and_import_vbg_image_enforces_limits_and_crops_to_640x480() {
        let (ctx, dir) = test_ctx("vbg-import");
        ctx.ctx.lock().unwrap().uid = Some("u_vbg_1".into());
        let svc = MediaService::new(&ctx);

        // Non-regular directory rejected.
        let subdir = dir.join("subdir");
        std::fs::create_dir_all(&subdir).unwrap();
        assert!(svc.validate_and_import_vbg_image(&subdir).is_err());

        // > 16 MiB file rejected.
        let big = dir.join("huge.png");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_VBG_FILE_BYTES + 1).unwrap();
        assert!(svc.validate_and_import_vbg_image(&big).is_err());

        // > 4096x4096 dimensions rejected (tiny PNG header with 5000x10 dimensions).
        let wide_path = dir.join("too_wide.png");
        let wide_img = image::RgbaImage::new(4097, 4);
        wide_img.save(&wide_path).unwrap();
        assert!(svc.validate_and_import_vbg_image(&wide_path).is_err());

        // Symlink rejected on Unix.
        #[cfg(unix)]
        {
            let valid_src = dir.join("ok_src.png");
            let img = image::RgbImage::from_pixel(1280, 720, image::Rgb([30, 60, 90]));
            img.save(&valid_src).unwrap();
            let link = dir.join("link.png");
            std::os::unix::fs::symlink(&valid_src, &link).unwrap();
            assert!(svc.validate_and_import_vbg_image(&link).is_err());
        }

        // Valid 1280x720 image is cover-cropped & resized to 640x480 in account dir.
        let ok_src = dir.join("valid_16x9.png");
        let img = image::RgbImage::from_pixel(1280, 720, image::Rgb([40, 120, 200]));
        img.save(&ok_src).unwrap();
        let dest = svc.validate_and_import_vbg_image(&ok_src).unwrap();
        assert!(dest.ends_with("vbg_custom.png"));
        assert!(dest.starts_with(ctx.try_account_data_dir().unwrap()));
        let imported = image::open(&dest).unwrap();
        assert_eq!(imported.dimensions(), (640, 480));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
