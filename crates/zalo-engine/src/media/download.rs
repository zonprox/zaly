//! Image/file downloading, caching, thumbnail resizing, and local file saving.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use zalo_content::text::bank_card::{
    VIETQR_URI_SCHEME, vietqr_payload_from_uri, vietqr_safe_filename,
};
use zalo_domain::model::LocalFileRow;

use super::image_fetch::{ImgHit, img_cache_key, img_hit, img_record};
use super::{
    MAX_DOWNLOAD_IMAGE_BYTES, cache_key, infer_media_kind, is_safe_zasset_filename,
    is_zalo_cookie_host, legacy_cache_key, legacy_short_key_hash, local_saved_path, media_file_key,
    nonce, normalize_width, now_ms, photo_host_allowed, sanitize_download_name,
    sanitize_thread_dir, short_key_hash,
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

    // Offline fallback: if this URL is already saved in the account's local file vault
    // (including pinned anti-recall media), read directly from local disk before touching CDN.
    let fk = media_file_key(url);
    if let Some(local_row) = ctx.db.lookup_local_file(&fk)
        && let Ok(bytes) = tokio::fs::read(&local_row.local_path).await
        && !bytes.is_empty()
    {
        if is_native_image_bytes(&bytes) {
            return Ok(bytes);
        }
        if zalo_media::video::mp4::is_supported_video_header(&bytes) {
            let local_p = PathBuf::from(&local_row.local_path);
            if let Ok(Ok(png)) = tokio::task::spawn_blocking(move || {
                zalo_media::video::mp4::extract_mp4_poster_png(&local_p, 720)
                    .map_err(|e| e.to_string())
            })
            .await
            {
                return Ok(png);
            }
        }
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

    // Offline fallback: if this URL is already saved in the account's local file vault
    // (including pinned anti-recall media), read directly from local disk before touching CDN.
    let fk = media_file_key(url);
    if let Some(local_row) = ctx.db.lookup_local_file(&fk)
        && let Ok(bytes) = tokio::fs::read(&local_row.local_path).await
        && !bytes.is_empty()
    {
        if is_native_image_bytes(&bytes) {
            return Ok(bytes);
        }
        if zalo_media::video::mp4::is_supported_video_header(&bytes) {
            let local_p = PathBuf::from(&local_row.local_path);
            if let Ok(Ok(png)) = tokio::task::spawn_blocking(move || {
                zalo_media::video::mp4::extract_mp4_poster_png(&local_p, 720)
                    .map_err(|e| e.to_string())
            })
            .await
            {
                return Ok(png);
            }
        }
    }

    let _ = tokio::fs::create_dir_all(&dir).await;

    let client = ctx.http_pool.media_download()?;
    let resp = client
        .get(fetch_url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(map_http_download_error(
            ctx.lang(),
            resp.status(),
            "image download failed",
        ));
    }
    validate_media_response_url(resp.url())?;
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
            zalo_media::image::encode_fast_png_bytes(&img).map_err(|e| e.to_string())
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
    let out = dir.join(format!("{key}-{w}.png"));
    if let Ok(md) = tokio::fs::metadata(&out).await
        && md.len() > 0
    {
        return Ok(out);
    }
    let legacy_out = dir.join(format!("{legacy_key}-{w}.png"));
    if let Ok(md) = tokio::fs::metadata(&legacy_out).await
        && md.len() > 0
    {
        return Ok(legacy_out);
    }

    let client = ctx.http_pool.media_download()?;
    let resp = client
        .get(fetch_url)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(map_http_download_error(
            ctx.lang(),
            resp.status(),
            "image download failed",
        ));
    }
    validate_media_response_url(resp.url())?;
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
    let out_tmp = dir.join(format!("{key}-{w}-{}.png.tmp", nonce()));
    let tmp_for_task = tmp.clone();
    let out_for_task = out_tmp.clone();
    let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        if is_mp4 {
            let png = zalo_media::video::mp4::extract_mp4_poster_png(&tmp_for_task, w)
                .map_err(|e| e.to_string())?;
            return std::fs::write(&out_for_task, png).map_err(|e| e.to_string());
        }
        let img = zalo_media::image::decode_image_path(&tmp_for_task).map_err(|e| e.to_string())?;
        let final_img = if img.width() <= w {
            img
        } else {
            let filter = if w <= 256 {
                image::imageops::FilterType::Triangle
            } else {
                image::imageops::FilterType::CatmullRom
            };
            img.resize(w, u32::MAX, filter)
        };
        let png =
            zalo_media::image::encode_fast_png_bytes(&final_img).map_err(|e| e.to_string())?;
        std::fs::write(&out_for_task, png).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?;

    let _ = tokio::fs::remove_file(&tmp).await;
    if let Err(e) = res {
        let _ = tokio::fs::remove_file(&out_tmp).await;
        return Err(e);
    }

    tokio::fs::rename(&out_tmp, &out)
        .await
        .map_err(|e| e.to_string())?;
    Ok(out)
}

pub(crate) async fn photo_thumb_bytes(
    ctx: &EngineContext,
    url: &str,
    width: u32,
) -> Option<Vec<u8>> {
    let url = url.trim();
    if url.is_empty() || url.split('?').next().unwrap_or(url).ends_with("/default") {
        return None;
    }
    if url.starts_with(VIETQR_URI_SCHEME) {
        let px = if width == 0 {
            512
        } else {
            width.clamp(180, 768)
        };
        return render_vietqr_png_async(url, px).await.ok();
    }
    if let Some(name) = url
        .strip_prefix("zasset://localhost/thumb/")
        .or_else(|| url.strip_prefix("/zasset/thumb/"))
    {
        if !is_safe_zasset_filename(name) {
            return None;
        }
        let base = ctx.try_account_thumbs_dir().ok()?;
        let candidate = base.join(name);
        let meta = tokio::fs::symlink_metadata(&candidate).await.ok()?;
        if !meta.file_type().is_file() || meta.len() > MAX_DOWNLOAD_IMAGE_BYTES as u64 {
            return None;
        }
        return tokio::fs::read(&candidate).await.ok();
    }
    if let Some(raw_local) = url.strip_prefix("file://") {
        let acct_root = ctx.try_account_data_dir().ok()?;
        let canonical_root = std::fs::canonicalize(&acct_root).ok()?;
        let canonical_file = std::fs::canonicalize(Path::new(raw_local)).ok()?;
        if !canonical_file.starts_with(&canonical_root) || !canonical_file.is_file() {
            return None;
        }
        let bytes = tokio::fs::read(&canonical_file).await.ok()?;
        if bytes.is_empty() || bytes.len() > MAX_DOWNLOAD_IMAGE_BYTES {
            return None;
        }
        if is_native_image_bytes(&bytes) {
            return Some(bytes);
        }
        if zalo_media::video::mp4::is_supported_video_header(&bytes) {
            let target_w = if width == 0 {
                720
            } else {
                width.clamp(180, 1280)
            };
            return tokio::task::spawn_blocking(move || {
                zalo_media::video::mp4::extract_mp4_poster_png(&canonical_file, target_w).ok()
            })
            .await
            .ok()
            .flatten();
        }
        return None;
    }
    let validated = normalize_and_validate_media_url(url).ok()?;
    photo_raw(ctx, validated.as_str()).await.ok()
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
            let mut out = String::from("data:image/png;base64,");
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

pub(crate) async fn sticker_sprite_raw(
    ctx: &EngineContext,
    id: i64,
) -> Result<(PathBuf, u32, u32), String> {
    if id <= 0 {
        return Err("invalid sticker id".into());
    }
    let guard = ctx.session_guard();
    let dir = ctx.try_account_thumbs_dir()?;
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| e.to_string())?;
    for ext in ["webp", "png", "jpg", "gif"] {
        let existing = dir.join(format!("stk-sprite-{id}.{ext}"));
        if let Some(bytes) = super::sticker_download::read_bounded_cache_file(&existing).await
            && let Some((w, h)) = super::sticker_download::sniff_image_dims(&bytes)
        {
            return Ok((existing, w, h));
        }
    }
    let url = format!("https://zalo-api.zadn.vn/api/emoticon/sprite?eid={id}&size=130");
    let client = ctx.http_pool.sticker_download()?;
    let resp = client.get(&url).send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("sprite HTTP {}", resp.status()));
    }
    if resp.url().scheme() != "https" || !photo_host_allowed(resp.url().host_str().unwrap_or("")) {
        return Err("sprite redirect violated HTTPS / host allowlist".into());
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = read_bounded_response(resp, MAX_DOWNLOAD_IMAGE_BYTES).await?;
    if bytes.is_empty() {
        return Err("sprite is empty".into());
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed during sticker sprite fetch".into());
    }
    let ext =
        super::sticker_download::detect_image_ext(&bytes).unwrap_or(if ctype.contains("webp") {
            "webp"
        } else {
            "png"
        });
    let out = dir.join(format!("stk-sprite-{id}.{ext}"));
    let dims = super::sticker_download::sniff_image_dims(&bytes);
    match dims {
        Some((w, h)) if w > 0 && h > 0 => {
            super::sticker_download::write_cache_atomic(&out, &bytes).await;
            Ok((out, w, h))
        }
        _ => Err("invalid sprite dimensions".into()),
    }
}

pub(crate) async fn save_for_thread(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    kind: &str,
    url: &str,
    file_name: &str,
) -> Result<PathBuf, String> {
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
            stream_download_to_path(ctx, fetch_url, &dest_path).await?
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

async fn stream_download_to_path(
    ctx: &EngineContext,
    url: &str,
    dest_path: &Path,
) -> Result<u64, String> {
    use tokio::io::AsyncWriteExt as _;

    let parent = dest_path
        .parent()
        .ok_or_else(|| "invalid destination path".to_string())?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| e.to_string())?;

    let parsed = normalize_and_validate_media_url(url)?;
    let send_cookies = is_zalo_cookie_host(parsed.host_str().unwrap_or(""));
    let cookie_hdr = if send_cookies {
        ctx.session_parts()
            .ok()
            .map(|p| p.cookies.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let client = ctx.http_pool.media_download()?;
    let mut req = client
        .get(parsed)
        .header("Referer", "https://chat.zalo.me/")
        .header(
            "User-Agent",
            "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) ZaloPC/26.0 Chrome/126.0.0.0 Safari/537.36",
        );
    if !cookie_hdr.is_empty() {
        req = req.header("Cookie", cookie_hdr);
    }
    let mut resp = req.send().await.map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(map_http_download_error(
            ctx.lang(),
            resp.status(),
            "media download failed",
        ));
    }
    validate_media_response_url(resp.url())?;
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    validate_media_payload_not_html(ctype.as_deref(), &[])?;

    if let Some(len) = resp.content_length()
        && len > MAX_STREAM_DOWNLOAD_BYTES
    {
        return Err(format!(
            "media download exceeds maximum size of {MAX_STREAM_DOWNLOAD_BYTES} bytes"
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

    loop {
        let next_chunk = tokio::time::timeout(Duration::from_secs(60), resp.chunk())
            .await
            .map_err(|_| "media download timed out".to_string())?;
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
                    if post_bom.len().saturating_sub(ws_end) >= 16
                        || sniff_buf.len() >= HTML_SNIFF_LIMIT
                    {
                        sniffed_non_html = true;
                    }
                }
                let next_total = total.saturating_add(chunk.len() as u64);
                if next_total > MAX_STREAM_DOWNLOAD_BYTES {
                    drop(writer);
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(format!(
                        "media download exceeds maximum size of {MAX_STREAM_DOWNLOAD_BYTES} bytes"
                    ));
                }
                if let Err(e) = writer.write_all(&chunk).await {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(e.to_string());
                }
                total = next_total;
            }
            Ok(None) => break,
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(e.to_string());
            }
        }
    }
    if total == 0 {
        drop(writer);
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err("media download returned empty body".into());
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
    Ok(total)
}
