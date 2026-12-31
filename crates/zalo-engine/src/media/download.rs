//! Image/file downloading, caching, thumbnail resizing, and local file saving.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use zalo_content::text::bank_card::{
    VIETQR_URI_SCHEME, vietqr_payload_from_uri, vietqr_safe_filename,
};
use zalo_domain::model::LocalFileRow;
use zalo_domain::model::media::MediaFailureKind;

use super::image_fetch::{ImgHit, img_cache_key, img_hit, img_record};
use super::{
    MAX_DOWNLOAD_IMAGE_BYTES, cache_key, infer_media_kind, is_safe_zasset_filename,
    legacy_cache_key, legacy_short_key_hash, local_saved_path, media_file_key, nonce,
    normalize_width, now_ms, sanitize_download_name, sanitize_thread_dir, short_key_hash,
};
use crate::context::EngineContext;

pub(crate) use super::download_guard::*;

pub(crate) fn map_http_download_error(
    lang: zalo_domain::i18n::Lang,
    status: reqwest::StatusCode,
    kind_label: &str,
) -> String {
    if matches!(
        status,
        reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
    ) {
        zalo_domain::model::DocumentPreviewError::Expired.localized(lang)
    } else {
        format!("{kind_label}: HTTP {status}")
    }
}

fn photo_raw_lock(ctx: &EngineContext, key: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut guard = ctx
        .media_download_locks
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if guard.len() > 2048 {
        guard.retain(|_, v| Arc::strong_count(v) > 1);
    }
    guard
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn is_native_image_bytes(b: &[u8]) -> bool {
    if b.len() < 12 {
        return false;
    }
    if b[0] == 0xFF && b[1] == 0xD8 && b[2] == 0xFF {
        return true;
    }
    if &b[..8] == b"\x89PNG\r\n\x1a\n" {
        return true;
    }
    if &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return true;
    }
    if &b[..6] == b"GIF89a" || &b[..6] == b"GIF87a" {
        return true;
    }
    if &b[..2] == b"BM" {
        return true;
    }
    false
}

pub(crate) fn saved_file(ctx: &EngineContext, title: &str, href: &str) -> Option<String> {
    let fk = media_file_key(href);
    if let Some(row) = ctx.db.lookup_local_file(&fk) {
        return Some(row.local_path);
    }
    let acct_dir = ctx.try_account_data_dir().ok()?;
    local_saved_path(&acct_dir, title, href)
}

async fn render_vietqr_png_async(url: &str, target_px: u32) -> Result<Vec<u8>, String> {
    let payload =
        vietqr_payload_from_uri(url).ok_or_else(|| "invalid offline VietQR URI".to_string())?;
    tokio::task::spawn_blocking(move || {
        zalo_media::image::render_qr_png(&payload, target_px).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn write_bytes_atomic(dest_path: &Path, bytes: &[u8]) -> Result<u64, String> {
    if let Some(parent) = dest_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    let tmp = dest_path.with_extension(format!("part.{}", nonce()));
    tokio::fs::write(&tmp, bytes)
        .await
        .map_err(|e| e.to_string())?;
    if let Err(e) = tokio::fs::rename(&tmp, dest_path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e.to_string());
    }
    Ok(bytes.len() as u64)
}

async fn try_read_local_vault_image(ctx: &EngineContext, url: &str) -> Option<Vec<u8>> {
    let fk = media_file_key(url);
    let local_row = ctx.db.lookup_local_file(&fk)?;
    let bytes = tokio::fs::read(&local_row.local_path).await.ok()?;
    if bytes.is_empty() {
        return None;
    }
    if is_native_image_bytes(&bytes) {
        return Some(bytes);
    }
    if zalo_media::video::mp4::is_supported_video_header(&bytes) {
        let local_p = PathBuf::from(&local_row.local_path);
        if let Ok(Ok(png)) = tokio::task::spawn_blocking(move || {
            zalo_media::video::mp4::extract_mp4_poster_png(&local_p, 720).map_err(|e| e.to_string())
        })
        .await
        {
            return Some(png);
        }
    }
    None
}

pub(crate) async fn photo_raw(ctx: &EngineContext, url: &str) -> Result<Vec<u8>, String> {
    if url.trim().starts_with(VIETQR_URI_SCHEME) {
        return render_vietqr_png_async(url, 512).await;
    }
    let parsed = normalize_and_validate_media_url(url)?;
    if parsed.path().ends_with("/default") {
        return Err("default avatar is empty".into());
    }
    let fetch_url = parsed.as_str();

    let dir = ctx.try_account_thumbs_dir()?;
    let key = cache_key(fetch_url, 0);
    let legacy_key = legacy_cache_key(fetch_url, 0);
    let cache_path = dir.join(format!("{key}-orig.bin"));
    let legacy_acct_path = dir.join(format!("{legacy_key}-orig.bin"));

    for cand in [&cache_path, &legacy_acct_path] {
        if let Ok(bytes) = tokio::fs::read(cand).await
            && !bytes.is_empty()
        {
            return Ok(bytes);
        }
    }
    if let Some(bytes) = try_read_local_vault_image(ctx, url).await {
        return Ok(bytes);
    }

    let lock = photo_raw_lock(ctx, &key);
    let _guard = lock.lock().await;

    for cand in [&cache_path, &legacy_acct_path] {
        if let Ok(bytes) = tokio::fs::read(cand).await
            && !bytes.is_empty()
        {
            return Ok(bytes);
        }
    }
    if let Some(bytes) = try_read_local_vault_image(ctx, url).await {
        return Ok(bytes);
    }

    let _ = tokio::fs::create_dir_all(&dir).await;

    let client = ctx.http_pool.media_download()?;
    let resp = send_media_with_redirects(
        ctx,
        &client,
        reqwest::Method::GET,
        &parsed,
        false,
        true,
        None,
    )
    .await
    .map_err(MediaSendError::into_message)?;
    if !resp.status().is_success() {
        return Err(map_http_download_error(
            ctx.lang(),
            resp.status(),
            "image download failed",
        ));
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    validate_media_payload_not_html(ctype.as_deref(), &[])?;
    let raw = read_bounded_response(resp, MAX_DOWNLOAD_IMAGE_BYTES).await?;
    if raw.is_empty() {
        return Err("image is empty".into());
    }
    validate_media_payload_not_html(ctype.as_deref(), &raw)?;

    let final_bytes: Vec<u8> = if is_native_image_bytes(&raw) {
        raw.to_vec()
    } else if super::sticker_download::find_zip_offset(&raw).is_some()
        && fetch_url.contains("/emoticon/sticker")
    {
        let raw_vec = raw.to_vec();
        tokio::task::spawn_blocking(move || {
            super::sticker_download::extract_first_image_from_sticker_zip(&raw_vec)
                .ok_or_else(|| "failed to extract preview frame from sticker archive".to_string())
        })
        .await
        .map_err(|e| e.to_string())??
    } else if zalo_media::video::mp4::is_supported_video_header(&raw) {
        let raw_vec = raw.to_vec();
        tokio::task::spawn_blocking(move || {
            zalo_media::video::mp4::extract_mp4_poster_png_from_bytes(raw_vec, 720)
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??
    } else {
        let dir_bg = dir.clone();
        let key_bg = key.clone();
        let raw_vec = raw.to_vec();
        tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
            let tmp = dir_bg.join(format!("{key_bg}-{}.src", nonce()));
            std::fs::write(&tmp, &raw_vec).map_err(|e| e.to_string())?;
            let decoded = zalo_media::image::decode_image_path(&tmp).map_err(|e| e.to_string());
            let _ = std::fs::remove_file(&tmp);
            let img = decoded?;
            super::thumb_cache::encode_photo_for_disk(&img)
        })
        .await
        .map_err(|e| e.to_string())??
    };

    let tmp_out = dir.join(format!("{key}-{}.bin.tmp", nonce()));
    if tokio::fs::write(&tmp_out, &final_bytes).await.is_ok()
        && tokio::fs::rename(&tmp_out, &cache_path).await.is_err()
    {
        let _ = tokio::fs::remove_file(&tmp_out).await;
    }

    Ok(final_bytes)
}

pub(crate) async fn photo_thumb(
    ctx: &EngineContext,
    url: &str,
    width: u32,
) -> Result<PathBuf, String> {
    let w = normalize_width(width);
    if url.trim().starts_with(VIETQR_URI_SCHEME) {
        let dir = ctx.try_account_thumbs_dir()?;
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| e.to_string())?;
        let key = cache_key(url, w);
        let out = dir.join(format!("{key}-{w}.png"));
        if let Ok(md) = tokio::fs::metadata(&out).await
            && md.len() > 0
        {
            return Ok(out);
        }
        let png = render_vietqr_png_async(url, w).await?;
        write_bytes_atomic(&out, &png).await?;
        return Ok(out);
    }
    let parsed = normalize_and_validate_media_url(url)?;
    if parsed.path().ends_with("/default") {
        return Err("default avatar is empty".into());
    }
    let fetch_url = parsed.as_str();

    let dir = ctx.try_account_thumbs_dir()?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| e.to_string())?;
    let key = cache_key(fetch_url, w);
    let legacy_key = legacy_cache_key(fetch_url, w);
    if let Some(existing) = super::thumb_cache::find_existing_thumb_path(&dir, &key, &legacy_key, w)
    {
        return Ok(existing);
    }

    let client = ctx.http_pool.media_download()?;
    let resp = send_media_with_redirects(
        ctx,
        &client,
        reqwest::Method::GET,
        &parsed,
        false,
        true,
        None,
    )
    .await
    .map_err(MediaSendError::into_message)?;
    if !resp.status().is_success() {
        return Err(map_http_download_error(
            ctx.lang(),
            resp.status(),
            "image download failed",
        ));
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    validate_media_payload_not_html(ctype.as_deref(), &[])?;
    let bytes = read_bounded_response(resp, MAX_DOWNLOAD_IMAGE_BYTES).await?;
    validate_media_payload_not_html(ctype.as_deref(), &bytes)?;

    let tmp = dir.join(format!("{key}-{w}-{}.src", nonce()));
    tokio::fs::write(&tmp, &bytes)
        .await
        .map_err(|e| e.to_string())?;

    let is_mp4 = zalo_media::video::mp4::is_supported_video_header(&bytes);
    let out_tmp = dir.join(format!("{key}-{w}-{}.thumb.tmp", nonce()));
    let tmp_for_task = tmp.clone();
    let out_for_task = out_tmp.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<&'static str, String> {
        if is_mp4 {
            let png = zalo_media::video::mp4::extract_mp4_poster_png(&tmp_for_task, w)
                .map_err(|e| e.to_string())?;
            std::fs::write(&out_for_task, png).map_err(|e| e.to_string())?;
            return Ok("png");
        }
        let img = zalo_media::decode_image_path(&tmp_for_task).map_err(|e| e.to_string())?;
        let final_img = zalo_media::resize_thumbnail_exact_simd(&img, w);
        let (ext, encoded) = super::thumb_cache::encode_thumb_for_disk(&final_img)?;
        std::fs::write(&out_for_task, encoded).map_err(|e| e.to_string())?;
        Ok(ext)
    })
    .await
    .map_err(|e| e.to_string())?;

    let _ = tokio::fs::remove_file(&tmp).await;
    let ext = match res {
        Ok(ext) => ext,
        Err(e) => {
            let _ = tokio::fs::remove_file(&out_tmp).await;
            return Err(e);
        }
    };

    let (jpg_out, png_out, _) = super::thumb_cache::thumb_cache_paths(&dir, &key, &legacy_key, w);
    let out = if ext == "jpg" { jpg_out } else { png_out };
    tokio::fs::rename(&out_tmp, &out)
        .await
        .map_err(|e| e.to_string())?;
    Ok(out)
}

pub(crate) async fn photo_thumb_bytes_checked(
    ctx: &EngineContext,
    url: &str,
    width: u32,
) -> Result<Vec<u8>, MediaFailureKind> {
    let url = url.trim();
    if url.is_empty() || url.split('?').next().unwrap_or(url).ends_with("/default") {
        return Err(MediaFailureKind::Expired);
    }
    if url.starts_with(VIETQR_URI_SCHEME) {
        let px = if width == 0 {
            512
        } else {
            width.clamp(180, 768)
        };
        return render_vietqr_png_async(url, px)
            .await
            .map_err(|_| MediaFailureKind::Transient);
    }
    if let Some(name) = url
        .strip_prefix("zasset://localhost/thumb/")
        .or_else(|| url.strip_prefix("/zasset/thumb/"))
    {
        if !is_safe_zasset_filename(name) {
            return Err(MediaFailureKind::Expired);
        }
        let base = ctx
            .try_account_thumbs_dir()
            .map_err(|_| MediaFailureKind::Transient)?;
        let candidate = base.join(name);
        let meta = tokio::fs::symlink_metadata(&candidate)
            .await
            .map_err(|_| MediaFailureKind::Expired)?;
        if !meta.file_type().is_file() || meta.len() > MAX_DOWNLOAD_IMAGE_BYTES as u64 {
            return Err(MediaFailureKind::Expired);
        }
        return tokio::fs::read(&candidate)
            .await
            .map_err(|_| MediaFailureKind::Transient);
    }
    if let Some(raw_local) = url.strip_prefix("file://") {
        let acct_root = ctx
            .try_account_data_dir()
            .map_err(|_| MediaFailureKind::Transient)?;
        let canonical_root =
            std::fs::canonicalize(&acct_root).map_err(|_| MediaFailureKind::Expired)?;
        let canonical_file =
            std::fs::canonicalize(Path::new(raw_local)).map_err(|_| MediaFailureKind::Expired)?;
        if !canonical_file.starts_with(&canonical_root) || !canonical_file.is_file() {
            return Err(MediaFailureKind::Expired);
        }
        let bytes = tokio::fs::read(&canonical_file)
            .await
            .map_err(|_| MediaFailureKind::Transient)?;
        if bytes.is_empty() || bytes.len() > MAX_DOWNLOAD_IMAGE_BYTES {
            return Err(MediaFailureKind::Expired);
        }
        if is_native_image_bytes(&bytes) {
            return Ok(bytes);
        }
        if zalo_media::video::mp4::is_supported_video_header(&bytes) {
            let target_w = if width == 0 {
                720
            } else {
                width.clamp(180, 1280)
            };
            return tokio::task::spawn_blocking(move || {
                zalo_media::video::mp4::extract_mp4_poster_png(&canonical_file, target_w)
                    .map_err(|_| MediaFailureKind::Transient)
            })
            .await
            .map_err(|_| MediaFailureKind::Transient)?;
        }
        return Err(MediaFailureKind::Expired);
    }
    let validated =
        normalize_and_validate_media_url(url).map_err(|e| MediaFailureKind::from_error_str(&e))?;
    photo_raw(ctx, validated.as_str())
        .await
        .map_err(|e| MediaFailureKind::from_error_str(&e))
}

pub(crate) async fn photo_thumb_bytes(
    ctx: &EngineContext,
    url: &str,
    width: u32,
) -> Option<Vec<u8>> {
    photo_thumb_bytes_checked(ctx, url, width).await.ok()
}

pub(crate) async fn image_data_uri(ctx: &EngineContext, url: &str, width: u32) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if let Some(name) = url
        .strip_prefix("zasset://localhost/thumb/")
        .or_else(|| url.strip_prefix("/zasset/thumb/"))
    {
        return is_safe_zasset_filename(name).then(|| url.to_string());
    }
    if url.starts_with("data:image/") && url.len() <= MAX_DOWNLOAD_IMAGE_BYTES {
        return Some(url.to_string());
    }
    if url.split('?').next().unwrap_or(url).ends_with("/default") {
        return None;
    }
    let normalized_url;
    let url = if url.starts_with(VIETQR_URI_SCHEME) {
        url
    } else {
        normalized_url = normalize_and_validate_media_url(url).ok()?.to_string();
        &normalized_url
    };

    let key = img_cache_key(url, width);
    if let Ok(cache) = ctx.image_fetch_cache.entries.lock() {
        match img_hit(&cache, &key, Instant::now()) {
            ImgHit::Ready(uri) => return uri,
            ImgHit::Miss => {}
        }
    }

    let lease = ctx.image_fetch_cache.acquire_lock(&key);
    let _guard = lease.lock.lock().await;
    if let Ok(cache) = ctx.image_fetch_cache.entries.lock() {
        match img_hit(&cache, &key, Instant::now()) {
            ImgHit::Ready(uri) => return uri,
            ImgHit::Miss => {}
        }
    }

    let result = match photo_thumb(ctx, url, width).await {
        Ok(path) => tokio::fs::read(&path).await.ok().map(|bytes| {
            let prefix = super::thumb_cache::data_uri_mime_for_path_and_bytes(&path, &bytes);
            let mut out = String::from(prefix);
            base64::engine::general_purpose::STANDARD.encode_string(bytes, &mut out);
            out
        }),
        Err(e) => {
            tracing::debug!("[img] failed fetching thumbnail {url}: {e}");
            None
        }
    };
    if let Ok(mut cache) = ctx.image_fetch_cache.entries.lock() {
        img_record(&mut cache, &key, result.clone(), Instant::now());
    }
    result
}

pub(crate) use super::sticker_download::sticker_sprite_raw;

pub(crate) async fn save_for_thread(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    kind: &str,
    url: &str,
    file_name: &str,
) -> Result<PathBuf, String> {
    save_for_thread_with_progress(ctx, thread_id, msg_id, kind, url, file_name, |_, _| {}).await
}

pub(crate) async fn save_for_thread_with_progress<F>(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    kind: &str,
    url: &str,
    file_name: &str,
    on_progress: F,
) -> Result<PathBuf, String>
where
    F: Fn(u64, Option<u64>) + Send + Sync,
{
    let guard = ctx.session_guard();
    let url = url.trim();
    if url.is_empty() {
        return Err("message has no link to save".into());
    }
    if url.starts_with(VIETQR_URI_SCHEME) {
        let name =
            vietqr_safe_filename(url).ok_or_else(|| "invalid offline VietQR URI".to_string())?;
        let fk = media_file_key(url);
        let thread_seg = sanitize_thread_dir(thread_id);
        let key_seg = short_key_hash(&fk);
        let dest_path = ctx
            .try_account_files_dir()?
            .join(&thread_seg)
            .join(&key_seg)
            .join(&name);
        let png = render_vietqr_png_async(url, 512).await?;
        let size_bytes = write_bytes_atomic(&dest_path, &png).await?;
        on_progress(size_bytes, Some(size_bytes));
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        let now = now_ms();
        ctx.db.upsert_local_file(&LocalFileRow {
            file_key: fk,
            thread_id: thread_id.trim().to_string(),
            msg_id: msg_id.trim().to_string(),
            kind: "image".to_string(),
            file_name: name,
            local_path: dest_path.to_string_lossy().to_string(),
            size_bytes,
            downloaded_at: now,
            last_accessed_at: now,
        });
        return Ok(dest_path);
    }
    let parsed = normalize_and_validate_media_url(url)?;
    let fetch_url = parsed.as_str();

    let fk = media_file_key(fetch_url);
    if let Some(existing) = ctx.db.lookup_local_file(&fk) {
        let existing_p = PathBuf::from(&existing.local_path);
        if cached_file_is_valid_non_html(&existing_p) {
            return Ok(existing_p);
        }
        let _ = std::fs::remove_file(&existing_p);
    }

    let name = sanitize_download_name(file_name, parsed.path());
    if name.is_empty() {
        return Err("invalid filename".into());
    }
    let thread_seg = sanitize_thread_dir(thread_id);
    let key_seg = short_key_hash(&fk);
    let legacy_key_seg = legacy_short_key_hash(&fk);
    let files_dir = ctx.try_account_files_dir()?;
    let dest_dir = files_dir.join(&thread_seg).join(&key_seg);
    let legacy_dest_path = files_dir
        .join(&thread_seg)
        .join(&legacy_key_seg)
        .join(&name);
    let (final_path, size_bytes) = if cached_file_is_valid_non_html(&legacy_dest_path) {
        let sz = std::fs::metadata(&legacy_dest_path)
            .map(|m| m.len())
            .unwrap_or(0);
        (legacy_dest_path, sz)
    } else {
        let dest_path = dest_dir.join(&name);
        let sz = if cached_file_is_valid_non_html(&dest_path) {
            std::fs::metadata(&dest_path).map(|m| m.len()).unwrap_or(0)
        } else {
            let _ = std::fs::remove_file(&dest_path);
            stream_download_to_path_with_progress(
                ctx,
                fetch_url,
                &dest_path,
                MAX_STREAM_DOWNLOAD_BYTES,
                on_progress,
            )
            .await?
        };
        (dest_path, sz)
    };

    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let now = now_ms();
    let resolved_kind = if kind.trim().is_empty() {
        infer_media_kind(&name, parsed.path())
    } else {
        kind.trim()
    };
    ctx.db.upsert_local_file(&LocalFileRow {
        file_key: fk,
        thread_id: thread_id.trim().to_string(),
        msg_id: msg_id.trim().to_string(),
        kind: resolved_kind.to_string(),
        file_name: name,
        local_path: final_path.to_string_lossy().to_string(),
        size_bytes,
        downloaded_at: now,
        last_accessed_at: now,
    });

    Ok(final_path)
}

pub(crate) async fn export_media_to_path(
    ctx: &EngineContext,
    thread_id: &str,
    url: &str,
    dest_path: &Path,
) -> Result<PathBuf, String> {
    let guard = ctx.session_guard();
    let url = url.trim();
    if url.is_empty() {
        return Err("message has no link to download".into());
    }
    if url.starts_with(VIETQR_URI_SCHEME) {
        let png = render_vietqr_png_async(url, 512).await?;
        let _ = write_bytes_atomic(dest_path, &png).await?;
        return Ok(dest_path.to_path_buf());
    }
    let parsed = normalize_and_validate_media_url(url)?;
    let fetch_url = parsed.as_str();
    if let Some(parent) = dest_path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    let fk = media_file_key(fetch_url);
    let mut copied_size: Option<u64> = None;
    if let Some(existing) = ctx.db.lookup_local_file(&fk) {
        let src = PathBuf::from(&existing.local_path);
        if cached_file_is_valid_non_html(&src) {
            if src != dest_path {
                let tmp = dest_path.with_extension(format!("part.{}", nonce()));
                tokio::fs::copy(&src, &tmp)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Err(e) = tokio::fs::rename(&tmp, dest_path).await {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(e.to_string());
                }
            }
            copied_size = std::fs::metadata(dest_path).ok().map(|m| m.len());
        }
    }
    let size_bytes = match copied_size {
        Some(sz) => sz,
        None => stream_download_to_path(ctx, fetch_url, dest_path).await?,
    };

    let files_root = ctx.try_account_files_dir()?;
    if dest_path.starts_with(&files_root) {
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        let now = now_ms();
        let fname = dest_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let kind = infer_media_kind(&fname, parsed.path());
        ctx.db.upsert_local_file(&LocalFileRow {
            file_key: fk,
            thread_id: thread_id.trim().to_string(),
            msg_id: String::new(),
            kind: kind.to_string(),
            file_name: fname,
            local_path: dest_path.to_string_lossy().to_string(),
            size_bytes,
            downloaded_at: now,
            last_accessed_at: now,
        });
    }

    Ok(dest_path.to_path_buf())
}

pub(crate) async fn save_original_to_dir(
    ctx: &EngineContext,
    url: &str,
    file_name: &str,
    dir: &Path,
) -> Result<PathBuf, String> {
    if url.trim().starts_with(VIETQR_URI_SCHEME) {
        let name =
            vietqr_safe_filename(url).ok_or_else(|| "invalid offline VietQR URI".to_string())?;
        let out = dir.join(&name);
        let png = render_vietqr_png_async(url, 512).await?;
        write_bytes_atomic(&out, &png).await?;
        return Ok(out);
    }
    let parsed = normalize_and_validate_media_url(url)?;
    let fetch_url = parsed.as_str();
    let name = sanitize_download_name(file_name, parsed.path());
    if name.is_empty() {
        return Err("invalid filename".into());
    }
    let out = dir.join(&name);
    if cached_file_is_valid_non_html(&out) {
        return Ok(out);
    }
    let _ = std::fs::remove_file(&out);
    let _ = stream_download_to_path(ctx, fetch_url, &out).await?;
    Ok(out)
}

pub(crate) async fn export_media_to_path_bounded(
    ctx: &EngineContext,
    url: &str,
    dest_path: &Path,
    max_bytes: u64,
) -> Result<u64, String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("message has no link to download".into());
    }
    if url.starts_with(VIETQR_URI_SCHEME) {
        let png = render_vietqr_png_async(url, 512).await?;
        if (png.len() as u64) > max_bytes {
            return Err(format!(
                "media download exceeds maximum size of {max_bytes} bytes"
            ));
        }
        return write_bytes_atomic(dest_path, &png).await;
    }
    let parsed = normalize_and_validate_media_url(url)?;
    let fetch_url = parsed.as_str();
    let fk = media_file_key(fetch_url);
    if let Some(existing) = ctx.db.lookup_local_file(&fk) {
        let src = PathBuf::from(&existing.local_path);
        if cached_file_is_valid_non_html(&src) {
            let sz = std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0);
            if sz > max_bytes {
                return Err(format!(
                    "media download exceeds maximum size of {max_bytes} bytes"
                ));
            }
            if let Some(parent) = dest_path.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            if src != dest_path {
                let tmp = dest_path.with_extension(format!("part.{}", nonce()));
                tokio::fs::copy(&src, &tmp)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Err(e) = tokio::fs::rename(&tmp, dest_path).await {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(e.to_string());
                }
            }
            return Ok(sz);
        }
    }
    stream_download_to_path_with_progress(ctx, fetch_url, dest_path, max_bytes, |_, _| {}).await
}

async fn stream_download_to_path(
    ctx: &EngineContext,
    url: &str,
    dest_path: &Path,
) -> Result<u64, String> {
    stream_download_to_path_with_progress(ctx, url, dest_path, MAX_STREAM_DOWNLOAD_BYTES, |_, _| {})
        .await
}

async fn stream_download_to_path_with_progress<F>(
    ctx: &EngineContext,
    url: &str,
    dest_path: &Path,
    max_bytes: u64,
    on_progress: F,
) -> Result<u64, String>
where
    F: Fn(u64, Option<u64>) + Send + Sync,
{
    use tokio::io::AsyncWriteExt as _;

    let parent = dest_path
        .parent()
        .ok_or_else(|| "invalid destination path".to_string())?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| e.to_string())?;

    let parsed = normalize_and_validate_media_url(url)?;
    let client = ctx.http_pool.media_download()?;
    let mut resp = send_media_with_redirects(
        ctx,
        &client,
        reqwest::Method::GET,
        &parsed,
        false,
        true,
        None,
    )
    .await
    .map_err(MediaSendError::into_message)?;
    if !resp.status().is_success() {
        return Err(map_http_download_error(
            ctx.lang(),
            resp.status(),
            "media download failed",
        ));
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    validate_media_payload_not_html(ctype.as_deref(), &[])?;

    let expected_len = resp.content_length();
    if let Some(len) = expected_len
        && len > max_bytes
    {
        return Err(format!(
            "media download exceeds maximum size of {max_bytes} bytes"
        ));
    }

    let tmp = parent.join(format!(".{}.part", nonce()));
    let file = tokio::fs::File::create(&tmp)
        .await
        .map_err(|e| e.to_string())?;
    let mut writer = tokio::io::BufWriter::with_capacity(64 * 1024, file);
    let mut total: u64 = 0;
    let mut sniff_buf: Vec<u8> = Vec::with_capacity(HTML_SNIFF_LIMIT);
    let mut sniffed_non_html = false;
    let mut last_progress = Instant::now() - Duration::from_millis(200);
    on_progress(0, expected_len);

    loop {
        let next_chunk = match tokio::time::timeout(Duration::from_secs(60), resp.chunk()).await {
            Ok(res) => res,
            Err(_) => {
                drop(writer);
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err("media download timed out".to_string());
            }
        };
        match next_chunk {
            Ok(Some(chunk)) => {
                if !sniffed_non_html && !chunk.is_empty() {
                    let take = (HTML_SNIFF_LIMIT - sniff_buf.len()).min(chunk.len());
                    sniff_buf.extend_from_slice(&chunk[..take]);
                    if let Err(err) = validate_media_payload_not_html(None, &sniff_buf) {
                        drop(writer);
                        let _ = tokio::fs::remove_file(&tmp).await;
                        return Err(err);
                    }
                    let post_bom = sniff_buf
                        .strip_prefix(b"\xEF\xBB\xBF")
                        .unwrap_or(&sniff_buf);
                    let ws_end = post_bom
                        .iter()
                        .position(|b| !b.is_ascii_whitespace())
                        .unwrap_or(post_bom.len());
                    let post_ws = &post_bom[ws_end..];
                    let starts_json_like = post_ws.starts_with(b"{") || post_ws.starts_with(b"[");
                    if (!starts_json_like && post_ws.len() >= 16)
                        || sniff_buf.len() >= HTML_SNIFF_LIMIT
                    {
                        sniffed_non_html = true;
                    }
                }
                let next_total = total.saturating_add(chunk.len() as u64);
                if next_total > max_bytes {
                    drop(writer);
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(format!(
                        "media download exceeds maximum size of {max_bytes} bytes"
                    ));
                }
                if let Err(e) = writer.write_all(&chunk).await {
                    drop(writer);
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(e.to_string());
                }
                total = next_total;
                if last_progress.elapsed() >= Duration::from_millis(100) {
                    on_progress(total, expected_len);
                    last_progress = Instant::now();
                }
            }
            Ok(None) => break,
            Err(e) => {
                drop(writer);
                let _ = tokio::fs::remove_file(&tmp).await;
                if let Some(expected) = expected_len
                    && total < expected
                {
                    return Err(format!(
                        "media download truncated ({e}): received {total} of {expected} bytes"
                    ));
                }
                return Err(e.to_string());
            }
        }
    }
    if total == 0 {
        drop(writer);
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err("media download returned empty body".into());
    }
    if let Some(expected) = expected_len
        && total != expected
    {
        drop(writer);
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(format!(
            "media download truncated: received {total} of {expected} bytes"
        ));
    }
    if !sniffed_non_html && let Err(err) = validate_media_payload_not_html(None, &sniff_buf) {
        drop(writer);
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }
    if let Err(e) = writer.flush().await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e.to_string());
    }
    drop(writer);
    if let Err(e) = tokio::fs::rename(&tmp, dest_path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e.to_string());
    }
    on_progress(total, expected_len);
    Ok(total)
}
