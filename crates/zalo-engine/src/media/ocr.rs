//! Local PP-OCRv5 model pack downloader (HTTPS + SHA-256 verified) and annotated screenshot export.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest as _, Sha256};
use zalo_domain::model::{AnnotationItem, CropRect, OcrLanguagePack, OcrPackStatus, OcrResult};
use zalo_media::image::{ExportedScreenshot, export_annotated_screenshot};
use zalo_media::ocr::{
    DET_MODEL_ARTIFACTS, OcrModelArtifact, det_model_dir, image_likely_has_text, is_pack_installed,
    rec_model_artifacts, rec_model_dir, recognize_image_bytes_ppocr,
};

use crate::context::EngineContext;

const MAX_MODEL_REDIRECTS: usize = 6;

pub(crate) fn ocr_models_root(ctx: &EngineContext) -> PathBuf {
    ctx.data_dir.join("ocr_models")
}

pub(crate) fn hf_host_allowed(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "huggingface.co" || h.ends_with(".huggingface.co") || h == "hf.co" || h.ends_with(".hf.co")
}

pub(crate) fn build_hf_download_client() -> Result<reqwest::Client, String> {
    zalo_protocol::ensure_tls_provider();
    let policy = reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= MAX_MODEL_REDIRECTS {
            return attempt.error("too many redirects downloading model");
        }
        let u = attempt.url();
        if u.scheme() == "https" && u.host_str().is_some_and(hf_host_allowed) {
            attempt.follow()
        } else {
            attempt.error("model redirect blocked by HTTPS / HuggingFace allowlist")
        }
    });
    let builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(300))
        .pool_max_idle_per_host(2)
        .pool_idle_timeout(Duration::from_secs(30))
        .redirect(policy);
    zalo_protocol::proxy::apply_proxy(builder)
        .map_err(|e| format!("configure proxy for model client: {e}"))?
        .build()
        .map_err(|e| format!("build model client: {e}"))
}

fn build_ocr_download_client() -> Result<reqwest::Client, String> {
    build_hf_download_client()
}

/// Snapshot installed status for all 5 PP-OCRv5 language packs (called off-UI-thread and cached
/// in `SettingsStore`, avoiding per-frame disk I/O).
pub(crate) fn ocr_pack_statuses(ctx: &EngineContext) -> BTreeMap<OcrLanguagePack, OcrPackStatus> {
    let root = ocr_models_root(ctx);
    let mut map = BTreeMap::new();
    for pack in OcrLanguagePack::ALL {
        let status = if is_pack_installed(&root, pack) {
            OcrPackStatus::Installed
        } else {
            OcrPackStatus::NotInstalled
        };
        map.insert(pack, status);
    }
    map
}

/// Download the universal PP-OCRv5 detector (if missing) plus the requested language pack over
/// HTTPS with strict byte caps and SHA-256 verification.
pub(crate) async fn download_ocr_pack<F>(
    ctx: &EngineContext,
    pack: OcrLanguagePack,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(u8) + Send,
{
    let root = ocr_models_root(ctx);
    let det_dir = det_model_dir(&root);
    let rec_dir = rec_model_dir(&root, pack);
    let mut jobs: Vec<(PathBuf, OcrModelArtifact)> = Vec::new();
    for &art in DET_MODEL_ARTIFACTS {
        let dest = det_dir.join(art.file_name);
        if !dest.is_file() {
            jobs.push((dest, art));
        }
    }
    for &art in rec_model_artifacts(pack) {
        let dest = rec_dir.join(art.file_name);
        if !dest.is_file() {
            jobs.push((dest, art));
        }
    }
    if jobs.is_empty() {
        on_progress(100);
        return Ok(());
    }

    let client = build_ocr_download_client()?;
    let total_jobs = jobs.len() as f32;
    for (idx, (dest, art)) in jobs.into_iter().enumerate() {
        if !art.url.starts_with("https://huggingface.co/PaddlePaddle/") {
            return Err("refused non-allowlisted OCR model URL".into());
        }
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent)
                .await
                .map_err(|e| format!("create ocr model dir: {e}"))?;
        }
        let mut resp = client
            .get(art.url)
            .send()
            .await
            .map_err(|e| format!("download {}: {e}", art.file_name))?;
        if !resp.status().is_success() {
            return Err(format!(
                "download {} failed: HTTP {}",
                art.file_name,
                resp.status()
            ));
        }
        let content_len = resp.content_length().unwrap_or(0);
        if content_len > art.max_bytes {
            return Err(format!("{} exceeds max allowed model size", art.file_name));
        }

        let tmp_dest = dest.with_extension("part");
        let mut out_bytes = Vec::with_capacity(content_len.min(art.max_bytes) as usize);
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;

        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("read {}: {e}", art.file_name))?
        {
            received = received.saturating_add(chunk.len() as u64);
            if received > art.max_bytes {
                let _ = tokio::fs::remove_file(&tmp_dest).await;
                return Err(format!(
                    "{} exceeded byte limit during download",
                    art.file_name
                ));
            }
            hasher.update(&chunk);
            out_bytes.extend_from_slice(&chunk);
            let frac = if content_len > 0 {
                (received as f32 / content_len as f32).clamp(0.0, 1.0)
            } else {
                0.5
            };
            let overall = (((idx as f32 + frac) / total_jobs) * 99.0).round() as u8;
            on_progress(overall.min(99));
        }

        let digest = hasher.finalize();
        let mut digest_hex = String::with_capacity(digest.len() * 2);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut digest_hex, "{b:02x}");
        }
        if digest_hex != art.sha256 {
            return Err(format!(
                "SHA-256 mismatch for {}: expected {}, got {}",
                art.file_name, art.sha256, digest_hex
            ));
        }

        tokio::fs::write(&tmp_dest, &out_bytes)
            .await
            .map_err(|e| format!("write {}: {e}", art.file_name))?;
        tokio::fs::rename(&tmp_dest, &dest)
            .await
            .map_err(|e| format!("finalize {}: {e}", art.file_name))?;
    }
    on_progress(100);
    Ok(())
}

/// Remove a downloaded PP-OCRv5 language pack from disk.
pub(crate) fn delete_ocr_pack(ctx: &EngineContext, pack: OcrLanguagePack) -> Result<(), String> {
    let dir = rec_model_dir(&ocr_models_root(ctx), pack);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("remove OCR pack: {e}"))?;
    }
    Ok(())
}

/// Run local PP-OCRv5 inference off-thread for Linux/Windows.
pub(crate) fn recognize_ppocr_bytes(
    ctx: &EngineContext,
    pack: OcrLanguagePack,
    image_bytes: &[u8],
) -> Result<OcrResult, String> {
    let root = ocr_models_root(ctx);
    recognize_image_bytes_ppocr(&root, pack, image_bytes).map_err(|e| e.to_string())
}

/// Fast local check whether encoded image bytes likely contain legible text.
pub(crate) fn detect_likely_text_in_image(image_bytes: &[u8]) -> bool {
    image_likely_has_text(image_bytes)
}

/// Export an annotated screenshot with Zaly's embedded Inter font for crisp Vietnamese text.
pub(crate) fn export_screenshot_annotated(
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    crop: CropRect,
    annotations: &[AnnotationItem],
) -> Result<ExportedScreenshot, String> {
    export_annotated_screenshot(
        src_rgba,
        src_w,
        src_h,
        crop,
        annotations,
        Some(zaly_assets::fonts::INTER_REGULAR_TTF),
    )
    .map_err(|e| e.to_string())
}

/// Helper to read image file bytes bounded to 16 MiB for OCR.
pub(crate) fn read_bounded_image_for_ocr(path: &Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    const MAX_OCR_IMAGE_BYTES: u64 = 16 * 1024 * 1024;
    let file = std::fs::File::open(path).map_err(|e| format!("open image: {e}"))?;
    let mut buf = Vec::new();
    file.take(MAX_OCR_IMAGE_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read image: {e}"))?;
    if buf.len() as u64 > MAX_OCR_IMAGE_BYTES {
        return Err("image too large for OCR (>16 MiB)".into());
    }
    Ok(buf)
}

/// Unload any cached local PP-OCRv5 model immediately to reclaim memory.
pub fn unload_ocr_model() -> bool {
    zalo_media::ocr::unload_ocr_model()
}

/// Unload the cached local PP-OCRv5 model if it has remained idle for at least `max_idle`.
pub fn unload_ocr_model_if_idle(max_idle: Duration) -> bool {
    zalo_media::ocr::unload_ocr_model_if_idle(max_idle)
}
