//! Media archive, chunked uploads, streaming downloads, thumbnail caching, voice encoding, and storage GC.

pub mod archive;
pub(crate) mod capture_worker;
pub mod document_preview;
pub mod download;
pub(crate) mod download_guard;
pub(crate) mod http_pool;
pub mod image_fetch;
pub mod ocr;
pub(crate) mod sticker_download;
pub mod storage_gc;
pub mod upload;
pub mod vbg_download;
pub mod voice;
pub mod voice_playback;

pub use image_fetch::{img_bucket, img_cache_key};
pub use zalo_media::image::ExportedScreenshot;
pub use zalo_media::video::mp4;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_document;
#[cfg(test)]
mod tests_more;

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use zalo_domain::model::{
    AccountStorageSummary, DocumentPreviewError, DocumentSource, MediaArchive, MentionSpan,
    ParsedDocument, PreparedVoiceAudio, SendPhotoGroupMeta, UploadError, UploadKind, UploadPlan,
};

use crate::context::EngineContext;

pub(crate) const MAX_DOWNLOAD_IMAGE_BYTES: usize = 32 * 1024 * 1024;
pub(crate) const DEFAULT_THUMB_WIDTH: u32 = 560;
pub(crate) const MIN_THUMB_WIDTH: u32 = 120;
pub(crate) const MAX_THUMB_WIDTH: u32 = 2400;

/// Size of each upload chunk (2 MiB).
pub const UPLOAD_CHUNK_BYTES: usize = 2 * 1024 * 1024;
/// Outbound size limits per media category.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
pub const MAX_VIDEO_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_VOICE_BYTES: u64 = 5 * 1024 * 1024;

/// Stable error message when voice upload transport capture is unavailable.
pub const UPLOAD_CAPTURE_TODO: &str =
    "voice upload transport capture is not yet implemented (up_file/media_store)";

/// Instance-owned media service backed by [`EngineContext`].
#[derive(Clone)]
pub struct MediaService<'a> {
    pub(crate) ctx: &'a EngineContext,
}

impl<'a> MediaService<'a> {
    pub(crate) fn new(ctx: &'a EngineContext) -> Self {
        Self { ctx }
    }

    pub fn thumbs_dir(&self) -> PathBuf {
        self.ctx
            .try_account_thumbs_dir()
            .unwrap_or_else(|_| self.ctx.account_thumbs_dir())
    }

    pub fn files_dir(&self) -> PathBuf {
        self.ctx
            .try_account_files_dir()
            .unwrap_or_else(|_| self.ctx.account_files_dir())
    }

    pub async fn thread_media(&self, thread_id: &str) -> Result<MediaArchive, String> {
        archive::thread_media(self.ctx, thread_id).await
    }

    pub fn media_cached(&self, thread_id: &str) -> Option<MediaArchive> {
        self.ctx.msg_caches.media_cached(thread_id)
    }

    pub fn saved_file(&self, title: &str, href: &str) -> Option<String> {
        download::saved_file(self.ctx, title, href)
    }

    pub async fn photo_raw(&self, url: &str) -> Result<Vec<u8>, String> {
        download::photo_raw(self.ctx, url).await
    }

    pub async fn photo_thumb(&self, url: &str, width: u32) -> Result<PathBuf, String> {
        download::photo_thumb(self.ctx, url, width).await
    }

    pub async fn photo_thumb_bytes(&self, url: &str, width: u32) -> Option<Vec<u8>> {
        download::photo_thumb_bytes(self.ctx, url, width).await
    }

    pub async fn image_data_uri(&self, url: &str, width: u32) -> Option<String> {
        download::image_data_uri(self.ctx, url, width).await
    }

    pub async fn sticker_sprite_raw(&self, id: i64) -> Result<(PathBuf, u32, u32), String> {
        download::sticker_sprite_raw(self.ctx, id).await
    }

    pub async fn save_for_thread(
        &self,
        thread_id: &str,
        msg_id: &str,
        kind: &str,
        url: &str,
        file_name: &str,
    ) -> Result<PathBuf, String> {
        download::save_for_thread(self.ctx, thread_id, msg_id, kind, url, file_name).await
    }

    pub async fn save_original(&self, url: &str, file_name: &str) -> Result<PathBuf, String> {
        download::save_for_thread(self.ctx, "", "", "", url, file_name).await
    }

    pub async fn export_media_to_path(
        &self,
        thread_id: &str,
        url: &str,
        dest_path: &Path,
    ) -> Result<PathBuf, String> {
        download::export_media_to_path(self.ctx, thread_id, url, dest_path).await
    }

    pub async fn save_media_to_cloud(
        &self,
        cloud_id: &str,
        url: &str,
        filename: &str,
    ) -> Result<String, String> {
        let guard = self.ctx.session_guard();
        let tmp_root = self.ctx.try_account_data_dir()?.join("tmp");
        let dir = tmp_root.join(format!("zaly-cloud-{}", nonce()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .map_err(|e| e.to_string())?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        let downloaded = download::save_original_to_dir(self.ctx, url, filename, &dir).await;
        match downloaded {
            Ok(path) => {
                if !self.ctx.check_session_guard(&guard) {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err("session changed".into());
                }
                let p_str = path.to_string_lossy().to_string();
                let res = self.send_file(cloud_id, &p_str).await;
                let _ = std::fs::remove_dir_all(&dir);
                res
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                Err(e)
            }
        }
    }

    pub async fn send_file(&self, thread_id: &str, path: &str) -> Result<String, String> {
        self.send_file_with_caption(thread_id, path, "").await
    }

    pub async fn send_file_with_caption(
        &self,
        thread_id: &str,
        path: &str,
        caption: &str,
    ) -> Result<String, String> {
        self.send_file_with_options(thread_id, path, caption, None)
            .await
    }

    pub async fn send_file_with_options(
        &self,
        thread_id: &str,
        path: &str,
        caption: &str,
        photo_group: Option<&SendPhotoGroupMeta>,
    ) -> Result<String, String> {
        upload::send_file_with_options(self.ctx, thread_id, path, caption, photo_group, None).await
    }

    pub async fn send_file_with_caption_and_mentions(
        &self,
        thread_id: &str,
        path: &str,
        caption: &str,
        photo_group: Option<&SendPhotoGroupMeta>,
        mentions: Option<&[MentionSpan]>,
    ) -> Result<String, String> {
        upload::send_file_with_options(self.ctx, thread_id, path, caption, photo_group, mentions)
            .await
    }

    pub async fn send_voice(&self, thread_id: &str, path: &str) -> Result<String, String> {
        voice::send_voice(self.ctx, thread_id, path).await
    }

    pub async fn prepare_voice_audio(
        &self,
        url: &str,
        raw_msg: &str,
    ) -> Result<PreparedVoiceAudio, String> {
        voice_playback::prepare_voice_audio(self.ctx, url, raw_msg).await
    }

    pub fn cleanup_voice_temp(&self, path: &Path) {
        voice_playback::cleanup_voice_temp(path);
    }

    pub fn cleanup_stale_voice_temps(&self) {
        voice_playback::cleanup_stale_voice_temps(self.ctx);
    }

    pub fn migrate_legacy_downloads(&self) -> usize {
        storage_gc::migrate_legacy_downloads(self.ctx)
    }

    pub fn storage_summary(&self) -> AccountStorageSummary {
        storage_gc::storage_summary(self.ctx)
    }

    pub fn clear_account_storage(
        &self,
        thread_ids: &[String],
        scope: &str,
        clear_thumbs: bool,
        clear_legacy: bool,
    ) -> (usize, u64) {
        storage_gc::clear_account_storage(self.ctx, thread_ids, scope, clear_thumbs, clear_legacy)
    }

    pub fn run_background_storage_maintenance(&self) {
        storage_gc::run_background_storage_maintenance(self.ctx);
    }

    pub async fn load_document_preview(
        &self,
        source: DocumentSource,
    ) -> Result<ParsedDocument, DocumentPreviewError> {
        document_preview::load_document_preview(self.ctx, source).await
    }

    pub fn ocr_pack_statuses(
        &self,
    ) -> std::collections::BTreeMap<
        zalo_domain::model::OcrLanguagePack,
        zalo_domain::model::OcrPackStatus,
    > {
        ocr::ocr_pack_statuses(self.ctx)
    }

    pub async fn download_ocr_pack<F>(
        &self,
        pack: zalo_domain::model::OcrLanguagePack,
        on_progress: F,
    ) -> Result<(), String>
    where
        F: FnMut(u8) + Send,
    {
        ocr::download_ocr_pack(self.ctx, pack, on_progress).await
    }

    pub fn delete_ocr_pack(&self, pack: zalo_domain::model::OcrLanguagePack) -> Result<(), String> {
        ocr::delete_ocr_pack(self.ctx, pack)
    }

    pub fn recognize_ppocr_bytes(
        &self,
        pack: zalo_domain::model::OcrLanguagePack,
        image_bytes: &[u8],
    ) -> Result<zalo_domain::model::OcrResult, String> {
        ocr::recognize_ppocr_bytes(self.ctx, pack, image_bytes)
    }

    pub fn detect_likely_text_in_image(&self, image_bytes: &[u8]) -> bool {
        ocr::detect_likely_text_in_image(image_bytes)
    }

    pub fn read_bounded_image_for_ocr(&self, path: &Path) -> Result<Vec<u8>, String> {
        ocr::read_bounded_image_for_ocr(path)
    }

    pub fn export_screenshot_annotated(
        &self,
        src_rgba: &[u8],
        src_w: u32,
        src_h: u32,
        crop: zalo_domain::model::CropRect,
        annotations: &[zalo_domain::model::AnnotationItem],
    ) -> Result<ExportedScreenshot, String> {
        ocr::export_screenshot_annotated(src_rgba, src_w, src_h, crop, annotations)
    }

    pub fn selfie_seg_model_path(&self) -> PathBuf {
        vbg_download::selfie_seg_model_path(&self.ctx.data_dir)
    }

    pub fn is_selfie_seg_model_installed(&self) -> bool {
        vbg_download::is_selfie_seg_model_installed(&self.ctx.data_dir)
    }

    pub async fn ensure_selfie_seg_model<F>(&self, on_progress: F) -> Result<PathBuf, String>
    where
        F: FnMut(u8) + Send,
    {
        vbg_download::ensure_selfie_seg_model(self.ctx, on_progress).await
    }

    pub fn validate_and_import_vbg_image(&self, src_path: &Path) -> Result<PathBuf, String> {
        vbg_download::validate_and_import_vbg_image(self.ctx, src_path)
    }
}

pub const fn upload_kind_size_limit(kind: UploadKind) -> u64 {
    match kind {
        UploadKind::Image => MAX_IMAGE_BYTES,
        UploadKind::Video => MAX_VIDEO_BYTES,
        UploadKind::Voice => MAX_VOICE_BYTES,
        UploadKind::File => MAX_FILE_BYTES,
    }
}

/// Check whether a file path is a static image eligible for album grouping.
pub fn is_groupable_image_path(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "bmp" | "heic" | "heif" | "avif" | "jxl"
    )
}

/// Detect upload type by file extension (no content sniffing).
pub fn kind_of(path: &Path) -> Result<UploadKind, String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .ok_or_else(|| "file is missing an extension".to_string())?;
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" => Ok(UploadKind::Image),
        "mp4" | "mov" | "avi" | "mkv" | "webm" => Ok(UploadKind::Video),
        "opus" | "ogg" | "mp3" | "m4a" | "wav" | "amr" => Ok(UploadKind::Voice),
        _ => Ok(UploadKind::File),
    }
}

/// Validate a local file and compute its size, chunk count, MD5 digests, and image dimensions.
pub fn plan_upload(path: &Path) -> Result<UploadPlan, String> {
    plan_upload_with_mode(path, false)
}

/// Validate a local file attachment for regular file/media sending: audio files (`.mp3`, `.wav`,
/// `.m4a`, `.ogg`, `.opus`, `.amr`, `.flac`, `.aac`) are routed as [`UploadKind::File`] with
/// [`MAX_FILE_BYTES`] (`100 MiB`) instead of requiring `send_voice`, and oversized files return
/// structured [`UploadError::FileTooLarge`] strings for bilingual MB formatting.
pub fn plan_file_upload(path: &Path) -> Result<UploadPlan, String> {
    plan_upload_with_mode(path, true)
}

fn plan_upload_with_mode(path: &Path, audio_as_file: bool) -> Result<UploadPlan, String> {
    let md = std::fs::metadata(path).map_err(|e| format!("failed to read file: {e}"))?;
    if !md.is_file() {
        return Err("path is not a regular file".into());
    }
    let size = md.len();
    if size == 0 {
        return Err(if audio_as_file {
            UploadError::EmptyFile.to_wire_string()
        } else {
            "file is empty".into()
        });
    }
    let mut kind = kind_of(path).map_err(|e| {
        if audio_as_file {
            UploadError::MissingExtension.to_wire_string()
        } else {
            e
        }
    })?;
    if audio_as_file && kind == UploadKind::Voice {
        kind = UploadKind::File;
    }
    let limit = upload_kind_size_limit(kind);
    if size > limit {
        return Err(if audio_as_file {
            UploadError::FileTooLarge {
                actual_bytes: size,
                max_bytes: limit,
                kind,
            }
            .to_wire_string()
        } else {
            format!(
                "file too large ({size} bytes, limit {limit} for {})",
                kind.as_str()
            )
        });
    }
    use md5::Digest as _;
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| format!("failed to read file: {e}"))?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut total_ctx = md5::Md5::new();
    let mut chunk_ctx = md5::Md5::new();
    let mut chunk_md5 = Vec::new();
    let mut chunk_filled = 0usize;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("failed to read file: {e}"))?;
        if n == 0 {
            break;
        }
        total_ctx.update(&buf[..n]);
        let mut offset = 0usize;
        while offset < n {
            let take = (UPLOAD_CHUNK_BYTES - chunk_filled).min(n - offset);
            chunk_ctx.update(&buf[offset..offset + take]);
            chunk_filled += take;
            offset += take;
            if chunk_filled == UPLOAD_CHUNK_BYTES {
                chunk_md5.push(encode_hex(&chunk_ctx.finalize_reset()));
                chunk_filled = 0;
            }
        }
    }
    if chunk_filled > 0 {
        chunk_md5.push(encode_hex(&chunk_ctx.finalize()));
    }
    let md5 = encode_hex(&total_ctx.finalize());
    let chunks = chunk_md5.len() as u64;
    let (width, height) = if kind == UploadKind::Image {
        image_dimensions(path)
    } else {
        (None, None)
    };
    Ok(UploadPlan {
        kind,
        size,
        chunks,
        md5,
        chunk_md5,
        width,
        height,
    })
}

/// Cache directory for thumbnails (`<data_dir>/thumbs`).
pub fn thumbs_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("thumbs")
}

/// Check whether `host` belongs to an official Zalo domain eligible to receive session cookies.
pub fn is_zalo_cookie_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    matches!(
        h.as_str(),
        "zalo.me" | "zdn.vn" | "zadn.vn" | "zaloapp.com" | "zalo.ai"
    ) || h.ends_with(".zalo.me")
        || h.ends_with(".zdn.vn")
        || h.ends_with(".zadn.vn")
        || h.ends_with(".zaloapp.com")
        || h.ends_with(".zalo.ai")
}

/// Check whether `host` belongs to an official Zalo or trusted media CDN domain.
pub fn photo_host_allowed(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    is_zalo_cookie_host(&h)
        || matches!(
            h.as_str(),
            "dlfl.vn"
                | "dlmd.me"
                | "zedcdn.me"
                | "bmcdn.me"
                | "giphy.com"
                | "tenor.com"
                | "tile.openstreetmap.org"
        )
        || h.ends_with(".dlfl.vn")
        || h.ends_with(".dlmd.me")
        || h.ends_with(".zedcdn.me")
        || h.ends_with(".bmcdn.me")
        || h.ends_with(".giphy.com")
        || h.ends_with(".tenor.com")
}

/// Validate that a `zasset://localhost/thumb/<name>` suffix is a single safe filename component
/// with no traversal, path separators, NUL bytes, or root/UNC prefixes.
pub fn is_safe_zasset_filename(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 200
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
        || trimmed.contains("..")
        || trimmed.starts_with('.')
    {
        return false;
    }
    let mut comps = Path::new(trimmed).components();
    matches!(comps.next(), Some(std::path::Component::Normal(_))) && comps.next().is_none()
}

/// Check whether a character is a Unicode bidirectional formatting or invisible spoofing control.
fn is_bidi_or_spoof_control(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

/// Look up a legacy downloaded file in `<data_dir>/downloads/` by `(title, href)`.
pub fn local_saved_path(data_dir: &Path, title: &str, href: &str) -> Option<String> {
    let url_path = url::Url::parse(href)
        .ok()
        .map(|u| u.path().to_string())
        .unwrap_or_default();
    let safe_name = sanitize_download_name(title, &url_path);
    if safe_name.is_empty() {
        return None;
    }
    let cand = data_dir.join("downloads").join(&safe_name);
    cand.is_file().then(|| cand.to_string_lossy().to_string())
}

/// Sanitize a filename for local saving (strips traversal, BiDi spoofing, reserved chars,
/// and Windows device names while preserving the true final extension across truncation).
pub fn sanitize_download_name(name: &str, url_path: &str) -> String {
    let mut base = name
        .chars()
        .filter(|&c| !is_bidi_or_spoof_control(c))
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 || c == '\u{007F}' => '_',
            c => c,
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .replace("..", "__");

    let url_ext = url_path
        .rsplit_once('.')
        .and_then(|(_, e)| {
            let e = e.split(['?', '#']).next().unwrap_or("");
            let ok = !e.is_empty()
                && e.len() <= 8
                && e.chars().all(|c| c.is_ascii_alphanumeric())
                && !e.chars().all(|c| c.is_ascii_digit());
            ok.then(|| e.to_ascii_lowercase())
        })
        .unwrap_or_default();

    if !url_ext.is_empty() {
        let has_ext = base.rsplit_once('.').is_some_and(|(b, e)| {
            !b.is_empty()
                && !e.is_empty()
                && e.len() <= 8
                && e.chars().all(|c| c.is_ascii_alphanumeric())
                && !e.chars().all(|c| c.is_ascii_digit())
        });
        if !has_ext {
            if !base.is_empty() {
                base = format!("{base}.{url_ext}");
            } else {
                base = format!("media.{url_ext}");
            }
        }
    }

    if base.is_empty() {
        return String::new();
    }
    const MAX_CHARS: usize = 120;
    const MAX_BYTES: usize = 200;
    let truncate_utf8 = |s: &str, max_chars: usize, max_bytes: usize| -> String {
        let mut end = 0usize;
        for (chars, (idx, ch)) in s.char_indices().enumerate() {
            let next_end = idx + ch.len_utf8();
            if chars >= max_chars || next_end > max_bytes {
                break;
            }
            end = next_end;
        }
        s[..end].to_string()
    };
    let cut = if base.chars().count() <= MAX_CHARS && base.len() <= MAX_BYTES {
        base
    } else if let Some((stem, ext)) = base.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 8
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
        && !ext.chars().all(|c| c.is_ascii_digit())
    {
        // Truncate only the stem (respecting both char and UTF-8 byte limits on char boundaries)
        // so the verified final extension is never sliced off and filenames stay <= NAME_MAX.
        let keep_chars = MAX_CHARS.saturating_sub(ext.len() + 1).max(1);
        let keep_bytes = MAX_BYTES.saturating_sub(ext.len() + 1).max(1);
        let stem_cut = truncate_utf8(stem, keep_chars, keep_bytes);
        let stem_clean = stem_cut.trim_end_matches(['.', ' ']);
        let stem_final = if stem_clean.is_empty() {
            "file"
        } else {
            stem_clean
        };
        format!("{stem_final}.{ext}")
    } else {
        truncate_utf8(&base, MAX_CHARS, MAX_BYTES)
    };
    let cleaned = cut.trim_matches(['.', ' ']).to_string();
    if cleaned.is_empty() {
        return String::new();
    }
    let stem = cleaned.split('.').next().unwrap_or("").trim();
    if is_windows_reserved_device_name(stem) {
        format!("_{cleaned}")
    } else {
        cleaned
    }
}

/// Generate a collision-free destination path (`name (1).ext`, `name (2).ext`, ...) inside `dir`.
pub fn next_available_download_path(dir: &Path, desired_name: &str) -> PathBuf {
    let safe = sanitize_download_name(desired_name, "");
    let base_name = if safe.is_empty() {
        "download".to_string()
    } else {
        safe
    };
    let first = dir.join(&base_name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match base_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && e.len() <= 8 => (s, Some(e)),
        _ => (base_name.as_str(), None),
    };
    for n in 1..=9999u32 {
        let cand_name = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let cand = dir.join(&cand_name);
        if !cand.exists() {
            return cand;
        }
    }
    dir.join(format!("{stem} ({})", nonce()))
}

/// Suggest a collision-free filename inside `dir`.
pub fn next_download_file_name(dir: &Path, desired_name: &str) -> String {
    next_available_download_path(dir, desired_name)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| desired_name.to_string())
}

/// Stable URL key for files/media (strips transient signature query parameters).
pub fn media_file_key(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (base, kept) = canonical_cache_url_parts(trimmed);
    if kept.is_empty() {
        base.to_string()
    } else {
        let q: Vec<String> = kept.into_iter().map(|(k, v)| format!("{k}={v}")).collect();
        format!("{base}?{}", q.join("&"))
    }
}

/// Parse PNG/WebP dimensions directly from raw file headers without decoding pixels.
pub fn image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    let png_sig: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() >= 24 && bytes[..8] == png_sig {
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 25 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let tag = &bytes[12..16];
        if tag == b"VP8X" && bytes.len() >= 30 {
            let u24 = |b: &[u8]| b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16;
            let w = u24(&bytes[24..27]) + 1;
            let h = u24(&bytes[27..30]) + 1;
            return (w > 0 && h > 0).then_some((w, h));
        }
        if tag == b"VP8L" && bytes.len() >= 25 && bytes[20] == 0x2f {
            let bits = u32::from_le_bytes(bytes[21..25].try_into().ok()?);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            return (w > 0 && h > 0).then_some((w, h));
        }
        if tag == b"VP8 " && bytes.len() >= 30 && &bytes[23..26] == b"\x9d\x01\x2a" {
            let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
            let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
            return (w > 0 && h > 0).then_some((w, h));
        }
    }
    None
}

pub(crate) fn normalize_width(width: u32) -> u32 {
    if width == 0 {
        DEFAULT_THUMB_WIDTH
    } else {
        width.clamp(MIN_THUMB_WIDTH, MAX_THUMB_WIDTH)
    }
}

pub(crate) fn canonical_cache_url_parts(url: &str) -> (&str, Vec<(&str, &str)>) {
    let (base, query_opt) = match url.split_once('?') {
        Some((b, q)) => (b, Some(q.split('#').next().unwrap_or(q))),
        None => (url.split('#').next().unwrap_or(url), None),
    };
    let mut kept: Vec<(&str, &str)> = Vec::new();
    if let Some(q) = query_opt {
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let kl = k.to_ascii_lowercase();
            if matches!(
                kl.as_str(),
                "key"
                    | "time"
                    | "t"
                    | "ts"
                    | "expires"
                    | "expire"
                    | "sig"
                    | "signature"
                    | "token"
                    | "_"
            ) {
                continue;
            }
            kept.push((k, v));
        }
        kept.sort_unstable();
    }
    (base, kept)
}

pub(crate) fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(crate) fn cache_key(url: &str, width: u32) -> String {
    let (base, kept) = canonical_cache_url_parts(url);
    let mut hasher = Sha256::new();
    hasher.update(base.as_bytes());
    if !kept.is_empty() {
        hasher.update(b"?");
        for (k, v) in kept {
            hasher.update(k.as_bytes());
            hasher.update(b"=");
            hasher.update(v.as_bytes());
            hasher.update(b"&");
        }
    }
    hasher.update(b"|w=");
    hasher.update(width.to_le_bytes());
    let digest = hasher.finalize();
    encode_hex(&digest[..12])
}

pub(crate) fn legacy_cache_key(url: &str, width: u32) -> String {
    let (base, kept) = canonical_cache_url_parts(url);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    base.hash(&mut h);
    if !kept.is_empty() {
        b'?'.hash(&mut h);
        for (k, v) in kept {
            k.hash(&mut h);
            b'='.hash(&mut h);
            v.hash(&mut h);
            b'&'.hash(&mut h);
        }
    }
    width.hash(&mut h);
    format!("{:016x}", h.finish())
}

pub(crate) fn short_key_hash(key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(key.as_bytes());
    let digest = hasher.finalize();
    encode_hex(&digest[..6])
}

pub(crate) fn legacy_short_key_hash(key: &str) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    key.hash(&mut h);
    format!("{:012x}", h.finish() & 0xffff_ffff_ffff)
}

pub(crate) fn sanitize_thread_dir(thread_id: &str) -> String {
    let clean: String = thread_id
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
        .take(64)
        .collect();
    if clean.is_empty() {
        "_general".to_string()
    } else {
        clean
    }
}

pub(crate) fn infer_media_kind(name: &str, url_path: &str) -> &'static str {
    let check = |s: &str| {
        s.rsplit_once('.')
            .map(|(_, e)| {
                e.split(['?', '#'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
            })
            .unwrap_or_default()
    };
    let ext = {
        let e = check(name);
        if e.is_empty() { check(url_path) } else { e }
    };
    match ext.as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "heic" | "heif" | "avif" | "jxl" => {
            "image"
        }
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" => "video",
        _ => "file",
    }
}

pub(crate) fn image_dimensions(path: &Path) -> (Option<i32>, Option<i32>) {
    match zalo_media::image::image_dimensions_from_path(path) {
        Some((w, h)) if w > 0 && h > 0 => (Some(w as i32), Some(h as i32)),
        _ => (None, None),
    }
}

pub(crate) fn nonce() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn pct_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub(crate) fn is_windows_reserved_device_name(stem: &str) -> bool {
    let up = stem.to_ascii_uppercase();
    matches!(
        up.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(crate) fn build_legacy_download_thread_map(
    ctx: &EngineContext,
) -> HashMap<String, (String, String)> {
    let mut map: HashMap<String, (String, String)> = HashMap::new();
    let rows = ctx.db.legacy_download_message_rows();
    for (tid, text, content) in rows {
        if tid.trim().is_empty() {
            continue;
        }
        let c =
            serde_json::from_str::<serde_json::Value>(&content).unwrap_or(serde_json::Value::Null);
        let href = c.get("href").and_then(|x| x.as_str()).unwrap_or("");
        let thumb = c.get("thumb").and_then(|x| x.as_str()).unwrap_or("");
        let title = c
            .get("title")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&text);

        for url_cand in [href, thumb] {
            if url_cand.is_empty() {
                continue;
            }
            let url_path = url::Url::parse(url_cand)
                .ok()
                .map(|u| u.path().to_string())
                .unwrap_or_default();
            let by_title = sanitize_download_name(title, &url_path);
            if !by_title.is_empty() {
                map.entry(by_title)
                    .or_insert_with(|| (tid.clone(), url_cand.to_string()));
            }
            if let Some(seg) = url_path.rsplit('/').next().filter(|s| !s.is_empty()) {
                let by_seg = sanitize_download_name(seg, &url_path);
                if !by_seg.is_empty() {
                    map.entry(by_seg)
                        .or_insert_with(|| (tid.clone(), url_cand.to_string()));
                }
            }
        }
    }
    map
}
