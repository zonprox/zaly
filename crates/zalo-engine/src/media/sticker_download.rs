//! Animated Zalo sticker asset fetcher and bounded disk cache.
//!
//! Zalo distributes animated stickers in multiple wire formats depending on pack generation:
//! 1. Horizontal sprite sheets (`/api/emoticon/sprite?eid=<id>&size=130`, `width / height >= 2`).
//! 2. Binary-wrapped ZIP archives (`/api/emoticon/sticker?eid=<id>&size=130`) containing either
//!    an animated WebP (`fss_<id>.webp`), a sequence of PNG frames (`01.png..NN.png`), or a static
//!    frame plus `metadata` JSON.
//! 3. Direct ZIP archives or animated WebP/APNG/GIF images from `/api/emoticon/sticker/webpc`
//!    or custom `stickerWebpUrl` / `stickerSpriteUrl` metadata.

use std::io::{Cursor, Read as _};
use std::path::{Path, PathBuf};

use zalo_domain::model::sticker::{
    StickerAsset, StickerFetchHint, sticker_archive_url, sticker_sprite_url, sticker_url,
};

use super::download_guard::{
    MediaSendError, normalize_and_validate_media_url, read_bounded_response,
    send_media_with_redirects, validate_media_payload_not_html,
};
use super::nonce;
use crate::context::{EngineContext, SessionGuard};

const MAX_STICKER_ASSET_BYTES: usize = 12 * 1024 * 1024;
const MAX_STICKER_ZIP_ENTRIES: usize = 128;
const MAX_STICKER_ZIP_ENTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_STICKER_ZIP_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_TRANSIENT_ERRORS_PER_FETCH: u8 = 2;
const ZIP_HEADER_SCAN_LIMIT: usize = 64;

enum FetchOutcome {
    Ok(Vec<u8>),
    NotFound,
    TransientErr,
}

pub(crate) fn is_animated_webp(bytes: &[u8]) -> bool {
    if bytes.len() < 30 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return false;
    }
    &bytes[12..16] == b"VP8X" && (bytes[20] & 0x02) != 0
}

pub(crate) fn is_apng(bytes: &[u8]) -> bool {
    if bytes.len() < 33 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return false;
    }
    let mut off = 8usize;
    while off + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
            as usize;
        let kind = &bytes[off + 4..off + 8];
        if kind == b"acTL" {
            return true;
        }
        if kind == b"IDAT" || kind == b"IEND" {
            return false;
        }
        let Some(next) = off.checked_add(12).and_then(|v| v.checked_add(len)) else {
            return false;
        };
        off = next;
    }
    false
}

pub(crate) fn is_gif(bytes: &[u8]) -> bool {
    bytes.len() >= 10 && (&bytes[..6] == b"GIF89a" || &bytes[..6] == b"GIF87a")
}

pub(crate) fn is_animated_image_bytes(bytes: &[u8]) -> bool {
    is_animated_webp(bytes) || is_apng(bytes) || is_gif(bytes)
}

pub(crate) fn find_zip_offset(bytes: &[u8]) -> Option<usize> {
    let limit = bytes.len().min(ZIP_HEADER_SCAN_LIMIT);
    if limit < 4 {
        return None;
    }
    bytes[..limit].windows(4).position(|w| w == b"PK\x03\x04")
}

pub(crate) fn detect_image_ext(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() < 12 {
        return None;
    }
    if &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("webp");
    }
    if &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some("png");
    }
    if bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some("jpg");
    }
    if is_gif(bytes) {
        return Some("gif");
    }
    if &bytes[..2] == b"BM" {
        return Some("bmp");
    }
    None
}

pub(crate) fn sniff_image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
        .filter(|&(w, h)| w > 0 && h > 0)
}

fn sprite_frame_count(w: u32, h: u32, declared: u32) -> u32 {
    if h == 0 || w == 0 {
        return 1;
    }
    let ratio = ((w as f64) / (h as f64)).round().max(1.0) as u32;
    if ratio >= 2 {
        ratio
    } else if declared >= 2 && w > h {
        declared
    } else {
        1
    }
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

/// Inspect a bounded Zalo sticker ZIP archive to determine whether it contains animation
/// (an animated WebP entry or `>= 2` root-level frame images).
pub(crate) fn zip_has_animation(zip_bytes: &[u8]) -> bool {
    if zip_bytes.len() > MAX_STICKER_ASSET_BYTES {
        return false;
    }
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(zip_bytes)) else {
        return false;
    };
    let count = archive.len().min(MAX_STICKER_ZIP_ENTRIES);
    let mut img_count = 0usize;
    for i in 0..count {
        let Ok(mut entry) = archive.by_index(i) else {
            continue;
        };
        if entry.is_dir() || entry.is_symlink() {
            continue;
        }
        let Ok(name) = entry.name() else {
            continue;
        };
        let name = name.into_owned();
        if !is_root_image_entry(&name) {
            continue;
        }
        img_count += 1;
        if img_count >= 2 {
            return true;
        }
        let low = name.to_ascii_lowercase();
        if low.ends_with(".webp") || low.ends_with(".png") || low.ends_with(".gif") {
            let mut head = Vec::with_capacity(4096);
            let _ = (&mut entry).take(4096).read_to_end(&mut head);
            if is_animated_image_bytes(&head) {
                return true;
            }
        }
    }
    false
}

/// Extract the first frame image from a Zalo sticker ZIP archive (used for static thumbnails
/// when `/sticker/webpc` returns a ZIP directly, e.g., `eid=41000`).
pub(crate) fn extract_first_image_from_sticker_zip(bytes: &[u8]) -> Option<Vec<u8>> {
    let off = find_zip_offset(bytes)?;
    let zip_slice = &bytes[off..];
    if zip_slice.len() > MAX_STICKER_ASSET_BYTES {
        return None;
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(zip_slice)).ok()?;
    let count = archive.len().min(MAX_STICKER_ZIP_ENTRIES);
    let mut candidates: Vec<(usize, String)> = Vec::new();
    for i in 0..count {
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
        if is_root_image_entry(&name) {
            candidates.push((i, name));
        }
    }
    candidates.sort_by_key(|(_, name)| natural_frame_sort_key(name));
    let mut total_uncompressed = 0usize;
    for (idx, _) in candidates {
        let Ok(entry) = archive.by_index(idx) else {
            continue;
        };
        if entry.is_symlink() || entry.size() > MAX_STICKER_ZIP_ENTRY_BYTES as u64 {
            continue;
        }
        let remaining = MAX_STICKER_ZIP_TOTAL_BYTES.saturating_sub(total_uncompressed);
        if remaining == 0 {
            break;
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
        if buf.len() <= read_cap && detect_image_ext(&buf).is_some() {
            return Some(buf);
        }
        if total_uncompressed >= MAX_STICKER_ZIP_TOTAL_BYTES {
            break;
        }
    }
    None
}

pub(crate) async fn read_bounded_cache_file(path: &Path) -> Option<Vec<u8>> {
    let md = tokio::fs::symlink_metadata(path).await.ok()?;
    if !md.file_type().is_file() || md.len() == 0 || md.len() > MAX_STICKER_ASSET_BYTES as u64 {
        return None;
    }
    let bytes = tokio::fs::read(path).await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_STICKER_ASSET_BYTES {
        return None;
    }
    Some(bytes)
}

pub(crate) async fn write_cache_atomic(path: &Path, bytes: &[u8]) {
    let tmp = path.with_extension(format!("part.{}", nonce()));
    if tokio::fs::write(&tmp, bytes).await.is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = tokio::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)).await;
    }
    if tokio::fs::rename(&tmp, path).await.is_err() {
        let _ = tokio::fs::remove_file(&tmp).await;
    }
}

async fn fetch_url_with_retry(
    ctx: &EngineContext,
    client: &reqwest::Client,
    url: &str,
    max_attempts: usize,
) -> FetchOutcome {
    let Ok(parsed) = normalize_and_validate_media_url(url) else {
        return FetchOutcome::NotFound;
    };
    let attempts = max_attempts.clamp(1, 2);
    for attempt in 0..attempts {
        match send_media_with_redirects(
            ctx,
            client,
            reqwest::Method::GET,
            &parsed,
            false,
            false,
            None,
        )
        .await
        {
            Ok(resp) => {
                let status = resp.status();
                if status == reqwest::StatusCode::NOT_FOUND || status == reqwest::StatusCode::GONE {
                    return FetchOutcome::NotFound;
                }
                if !status.is_success() {
                    if status.is_server_error() && attempt + 1 < attempts {
                        continue;
                    }
                    return FetchOutcome::TransientErr;
                }
                let ctype = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                if validate_media_payload_not_html(ctype.as_deref(), &[]).is_err() {
                    return FetchOutcome::NotFound;
                }
                match read_bounded_response(resp, MAX_STICKER_ASSET_BYTES).await {
                    Ok(bytes)
                        if !bytes.is_empty()
                            && validate_media_payload_not_html(ctype.as_deref(), &bytes)
                                .is_ok() =>
                    {
                        return FetchOutcome::Ok(bytes);
                    }
                    Ok(_) => return FetchOutcome::NotFound,
                    Err(_) if attempt + 1 < attempts => continue,
                    Err(_) => return FetchOutcome::TransientErr,
                }
            }
            Err(MediaSendError::RedirectBlocked(_)) => return FetchOutcome::NotFound,
            Err(MediaSendError::Transport(_)) if attempt + 1 < attempts => continue,
            Err(MediaSendError::Transport(_)) => return FetchOutcome::TransientErr,
        }
    }
    FetchOutcome::TransientErr
}

async fn try_read_disk_cache(dir: &Path, id: i64, hint: &StickerFetchHint) -> Option<StickerAsset> {
    let anim_zip = dir.join(format!("stk-anim-{id}.zip"));
    if let Some(bytes) = read_bounded_cache_file(&anim_zip).await
        && find_zip_offset(&bytes) == Some(0)
    {
        return Some(StickerAsset::ZipArchive { bytes });
    }
    for ext in ["webp", "png", "gif"] {
        let p = dir.join(format!("stk-anim-{id}.{ext}"));
        if let Some(bytes) = read_bounded_cache_file(&p).await {
            return Some(StickerAsset::ImageBytes {
                bytes,
                animation_fetch_failed: false,
            });
        }
    }
    for ext in ["webp", "png", "jpg", "gif"] {
        let p = dir.join(format!("stk-sprite-{id}.{ext}"));
        if let Some(bytes) = read_bounded_cache_file(&p).await
            && let Some((w, h)) = sniff_image_dims(&bytes)
        {
            let frames = sprite_frame_count(w, h, hint.total_frames);
            if frames >= 2 {
                return Some(StickerAsset::SpriteSheet {
                    bytes,
                    frames,
                    duration_ms: hint.duration_ms,
                });
            }
        }
    }
    for ext in ["webp", "png", "jpg", "gif"] {
        let p = dir.join(format!("stk-static-{id}.{ext}"));
        if let Some(bytes) = read_bounded_cache_file(&p).await {
            return Some(StickerAsset::ImageBytes {
                bytes,
                animation_fetch_failed: false,
            });
        }
    }
    None
}

async fn classify_and_cache_response(
    ctx: &EngineContext,
    guard: &SessionGuard,
    dir: &Path,
    id: i64,
    bytes: Vec<u8>,
    hint: &StickerFetchHint,
    allow_sprite_check: bool,
) -> Result<StickerAsset, Option<Vec<u8>>> {
    if !ctx.check_session_guard(guard) {
        return Err(None);
    }
    if let Some(off) = find_zip_offset(&bytes) {
        let zip_vec = bytes[off..].to_vec();
        let has_anim = tokio::task::spawn_blocking({
            let z = zip_vec.clone();
            move || zip_has_animation(&z)
        })
        .await
        .unwrap_or(false);
        if has_anim {
            if ctx.check_session_guard(guard) {
                write_cache_atomic(&dir.join(format!("stk-anim-{id}.zip")), &zip_vec).await;
            }
            return Ok(StickerAsset::ZipArchive { bytes: zip_vec });
        }
        let first_img =
            tokio::task::spawn_blocking(move || extract_first_image_from_sticker_zip(&zip_vec))
                .await
                .ok()
                .flatten();
        return Err(first_img);
    }
    if is_animated_image_bytes(&bytes) {
        let ext = detect_image_ext(&bytes).unwrap_or("webp");
        if ctx.check_session_guard(guard) {
            write_cache_atomic(&dir.join(format!("stk-anim-{id}.{ext}")), &bytes).await;
        }
        return Ok(StickerAsset::ImageBytes {
            bytes,
            animation_fetch_failed: false,
        });
    }
    if allow_sprite_check && let Some((w, h)) = sniff_image_dims(&bytes) {
        let frames = sprite_frame_count(w, h, hint.total_frames);
        if frames >= 2 {
            let ext = detect_image_ext(&bytes).unwrap_or("png");
            if ctx.check_session_guard(guard) {
                write_cache_atomic(&dir.join(format!("stk-sprite-{id}.{ext}")), &bytes).await;
            }
            return Ok(StickerAsset::SpriteSheet {
                bytes,
                frames,
                duration_ms: hint.duration_ms,
            });
        }
    }
    if detect_image_ext(&bytes).is_some() {
        return Err(Some(bytes));
    }
    Err(None)
}

/// Download and cache the best available sticker asset (animated sprite, animated WebP/APNG/GIF,
/// Zalo sticker ZIP archive, or static fallback) for `id`.
pub(crate) async fn fetch_sticker_asset(
    ctx: &EngineContext,
    id: i64,
    size: u32,
    hint: &StickerFetchHint,
) -> Option<StickerAsset> {
    if id <= 0 {
        return None;
    }
    let guard = ctx.session_guard();
    let dir: PathBuf = ctx.try_account_thumbs_dir().ok()?;
    let _ = tokio::fs::create_dir_all(&dir).await;

    let lease = ctx
        .image_fetch_cache
        .acquire_lock(&format!("stk-asset:{id}"));
    let _guard = lease.lock.lock().await;
    if !ctx.check_session_guard(&guard) {
        return None;
    }

    if let Some(hit) = try_read_disk_cache(&dir, id, hint).await {
        return Some(hit);
    }

    let client = ctx.http_pool.sticker_download().ok()?;
    let mut transient_errors = 0u8;
    let mut single_fallback: Option<Vec<u8>> = None;

    // 1. Try explicit hint URLs from Zalo `sticker_detail` (`stickerWebpUrl`, `stickerSpriteUrl`)
    //    when they differ from the standard fallback URLs queried below.
    let sprite_url = sticker_sprite_url(id, 130);
    let archive_url = sticker_archive_url(id, 130);
    let cdn_size = if matches!(size, 100 | 130 | 240) {
        size
    } else {
        130
    };
    let webpc_url = sticker_url(id, cdn_size);

    for (url_cand, allow_sprite) in [
        (hint.webp_url.trim(), false),
        (hint.sprite_url.trim(), true),
    ] {
        if transient_errors >= MAX_TRANSIENT_ERRORS_PER_FETCH {
            break;
        }
        if url_cand.is_empty()
            || url_cand == sprite_url
            || url_cand == archive_url
            || url_cand == webpc_url
        {
            continue;
        }
        let max_attempts = if transient_errors == 0 { 2 } else { 1 };
        match fetch_url_with_retry(ctx, &client, url_cand, max_attempts).await {
            FetchOutcome::Ok(bytes) => {
                if !ctx.check_session_guard(&guard) {
                    return None;
                }
                match classify_and_cache_response(ctx, &guard, &dir, id, bytes, hint, allow_sprite)
                    .await
                {
                    Ok(asset) => return Some(asset),
                    Err(Some(img)) if single_fallback.is_none() => single_fallback = Some(img),
                    Err(_) => {}
                }
            }
            FetchOutcome::TransientErr => transient_errors = transient_errors.saturating_add(1),
            FetchOutcome::NotFound => {}
        }
    }

    // 2. Try Zalo horizontal sprite endpoint (`/api/emoticon/sprite?eid=<id>&size=130`).
    if transient_errors < MAX_TRANSIENT_ERRORS_PER_FETCH {
        let max_attempts = if transient_errors == 0 { 2 } else { 1 };
        match fetch_url_with_retry(ctx, &client, &sprite_url, max_attempts).await {
            FetchOutcome::Ok(bytes) => {
                if !ctx.check_session_guard(&guard) {
                    return None;
                }
                match classify_and_cache_response(ctx, &guard, &dir, id, bytes, hint, true).await {
                    Ok(asset) => return Some(asset),
                    Err(Some(img)) if single_fallback.is_none() => single_fallback = Some(img),
                    Err(_) => {}
                }
            }
            FetchOutcome::TransientErr => transient_errors = transient_errors.saturating_add(1),
            FetchOutcome::NotFound => {}
        }
    }

    // 3. Try Zalo full sticker archive endpoint (`/api/emoticon/sticker?eid=<id>&size=130`),
    //    which carries animated WebP (`fss_<id>.webp`) and multi-frame PNG ZIP packs.
    if transient_errors < MAX_TRANSIENT_ERRORS_PER_FETCH {
        let max_attempts = if transient_errors == 0 { 2 } else { 1 };
        match fetch_url_with_retry(ctx, &client, &archive_url, max_attempts).await {
            FetchOutcome::Ok(bytes) => {
                if !ctx.check_session_guard(&guard) {
                    return None;
                }
                match classify_and_cache_response(ctx, &guard, &dir, id, bytes, hint, false).await {
                    Ok(asset) => return Some(asset),
                    Err(Some(img)) => {
                        let had_transient = transient_errors > 0;
                        if !had_transient && ctx.check_session_guard(&guard) {
                            let ext = detect_image_ext(&img).unwrap_or("png");
                            write_cache_atomic(&dir.join(format!("stk-static-{id}.{ext}")), &img)
                                .await;
                        }
                        return Some(StickerAsset::ImageBytes {
                            bytes: img,
                            animation_fetch_failed: had_transient,
                        });
                    }
                    Err(None) => {}
                }
            }
            FetchOutcome::TransientErr => transient_errors = transient_errors.saturating_add(1),
            FetchOutcome::NotFound => {}
        }
    }

    // 4. Fallback to `/api/emoticon/sticker/webpc?eid=<id>&size=<size>` (may itself be a ZIP or image).
    if transient_errors < MAX_TRANSIENT_ERRORS_PER_FETCH {
        match fetch_url_with_retry(ctx, &client, &webpc_url, 1).await {
            FetchOutcome::Ok(bytes) => {
                if !ctx.check_session_guard(&guard) {
                    return None;
                }
                match classify_and_cache_response(ctx, &guard, &dir, id, bytes, hint, false).await {
                    Ok(asset) => return Some(asset),
                    Err(Some(img)) => {
                        let had_transient = transient_errors > 0;
                        if !had_transient && ctx.check_session_guard(&guard) {
                            let ext = detect_image_ext(&img).unwrap_or("png");
                            write_cache_atomic(&dir.join(format!("stk-static-{id}.{ext}")), &img)
                                .await;
                        }
                        return Some(StickerAsset::ImageBytes {
                            bytes: img,
                            animation_fetch_failed: had_transient,
                        });
                    }
                    Err(None) => {}
                }
            }
            FetchOutcome::TransientErr => transient_errors = transient_errors.saturating_add(1),
            FetchOutcome::NotFound => {}
        }
    }

    if !ctx.check_session_guard(&guard) {
        return None;
    }
    single_fallback.map(|bytes| StickerAsset::ImageBytes {
        bytes,
        animation_fetch_failed: transient_errors > 0,
    })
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
        if let Some(bytes) = read_bounded_cache_file(&existing).await
            && let Some((w, h)) = sniff_image_dims(&bytes)
        {
            return Ok((existing, w, h));
        }
    }
    let url = format!("https://zalo-api.zadn.vn/api/emoticon/sprite?eid={id}&size=130");
    let parsed = normalize_and_validate_media_url(&url)?;
    let client = ctx.http_pool.sticker_download()?;
    let resp = send_media_with_redirects(
        ctx,
        &client,
        reqwest::Method::GET,
        &parsed,
        false,
        false,
        None,
    )
    .await
    .map_err(MediaSendError::into_message)?;
    if !resp.status().is_success() {
        return Err(format!("sprite HTTP {}", resp.status()));
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = read_bounded_response(resp, super::MAX_DOWNLOAD_IMAGE_BYTES).await?;
    if bytes.is_empty() {
        return Err("sprite is empty".into());
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed during sticker sprite fetch".into());
    }
    let ext = detect_image_ext(&bytes).unwrap_or(if ctype.contains("webp") {
        "webp"
    } else {
        "png"
    });
    let out = dir.join(format!("stk-sprite-{id}.{ext}"));
    match sniff_image_dims(&bytes) {
        Some((w, h)) if w > 0 && h > 0 => {
            write_cache_atomic(&out, &bytes).await;
            Ok((out, w, h))
        }
        _ => Err("invalid sprite dimensions".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    fn make_png(rgba: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba(rgba));
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut out, image::ImageFormat::Png)
            .expect("encode png");
        out.into_inner()
    }

    fn make_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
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

    fn make_vp8x_webp_header(animated: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&32u32.to_le_bytes());
        buf.extend_from_slice(b"WEBP");
        buf.extend_from_slice(b"VP8X");
        buf.extend_from_slice(&10u32.to_le_bytes());
        buf.push(if animated { 0x02 } else { 0x00 });
        buf.extend_from_slice(&[0u8; 9]);
        if animated {
            buf.extend_from_slice(b"ANIM");
            buf.extend_from_slice(&6u32.to_le_bytes());
            buf.extend_from_slice(&[0u8; 6]);
        }
        buf
    }

    #[test]
    fn find_zip_offset_detects_plain_and_zalo_21_byte_prefixed_archives() {
        let raw_zip = make_zip(&[("1.png", &make_png([255, 0, 0, 255]))]);
        assert_eq!(find_zip_offset(&raw_zip), Some(0));

        let mut prefixed = vec![0xAAu8; 21];
        prefixed.extend_from_slice(&raw_zip);
        assert_eq!(find_zip_offset(&prefixed), Some(21));

        let mut too_far = vec![0xBBu8; 70];
        too_far.extend_from_slice(&raw_zip);
        assert_eq!(find_zip_offset(&too_far), None);
    }

    #[test]
    fn animation_sniffers_and_magic_ext_distinguish_formats() {
        let anim_webp = make_vp8x_webp_header(true);
        let static_webp = make_vp8x_webp_header(false);
        assert_eq!(detect_image_ext(&anim_webp), Some("webp"));
        assert!(is_animated_webp(&anim_webp));
        assert!(!is_animated_webp(&static_webp));

        let static_png = make_png([10, 20, 30, 255]);
        assert_eq!(detect_image_ext(&static_png), Some("png"));
        assert!(!is_apng(&static_png));

        let mut fake_apng = Vec::new();
        fake_apng.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        fake_apng.extend_from_slice(&13u32.to_be_bytes());
        fake_apng.extend_from_slice(b"IHDR");
        fake_apng.extend_from_slice(&[0u8; 17]);
        fake_apng.extend_from_slice(&8u32.to_be_bytes());
        fake_apng.extend_from_slice(b"acTL");
        fake_apng.extend_from_slice(&[0u8; 12]);
        assert!(is_apng(&fake_apng));

        assert_eq!(
            detect_image_ext(&[
                0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01
            ]),
            Some("jpg")
        );
    }

    #[test]
    fn zip_has_animation_and_first_frame_extract_respect_natural_order_and_ignore_subdirs() {
        let red = make_png([255, 0, 0, 255]);
        let green = make_png([0, 255, 0, 255]);
        let blue = make_png([0, 0, 255, 255]);
        let sub = make_png([128, 128, 128, 255]);

        let multi_zip = make_zip(&[
            ("android/1.png", &sub),
            ("10.png", &blue),
            ("2.png", &green),
            ("1.png", &red),
        ]);
        assert!(zip_has_animation(&multi_zip));
        let mut prefixed = vec![0u8; 21];
        prefixed.extend_from_slice(&multi_zip);
        let first = extract_first_image_from_sticker_zip(&prefixed).expect("first frame");
        assert_eq!(
            first, red,
            "must select 1.png rather than 10.png or android/1.png"
        );

        let single_static_zip = make_zip(&[("1.png", &red), ("android/2.png", &sub)]);
        assert!(!zip_has_animation(&single_static_zip));

        let anim_webp_zip = make_zip(&[("fss_50405.webp", &make_vp8x_webp_header(true))]);
        assert!(zip_has_animation(&anim_webp_zip));
    }

    #[test]
    fn sprite_frame_count_handles_wide_strips_and_single_frames() {
        assert_eq!(sprite_frame_count(5850, 130, 0), 45);
        assert_eq!(sprite_frame_count(8450, 130, 0), 65);
        assert_eq!(sprite_frame_count(130, 130, 0), 1);
        assert_eq!(sprite_frame_count(1170, 130, 9), 9);
    }

    #[test]
    fn zip_helpers_skip_symlinks_and_enforce_cumulative_decompression_budget() {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .add_symlink("1.png", "/etc/passwd", SimpleFileOptions::default())
                .expect("add symlink");
            writer.finish().expect("finish symlink zip");
        }
        let symlink_zip = cursor.into_inner();
        assert!(!zip_has_animation(&symlink_zip));
        assert!(extract_first_image_from_sticker_zip(&symlink_zip).is_none());

        // 5 deflated 4 MiB non-image entries exceed the 16 MiB cumulative budget, so a valid
        // PNG placed later in sort order must not be reached after the cap is hit.
        let zeros = vec![0u8; MAX_STICKER_ZIP_ENTRY_BYTES];
        let red = make_png([255, 0, 0, 255]);
        let mut cur = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cur);
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for i in 1..=5 {
                writer
                    .start_file(format!("{i}.png"), opts)
                    .expect("start entry");
                writer.write_all(&zeros).expect("write zeros");
            }
            writer.start_file("99.png", opts).expect("start valid png");
            writer.write_all(&red).expect("write valid png");
            writer.finish().expect("finish zip");
        }
        assert!(extract_first_image_from_sticker_zip(&cur.into_inner()).is_none());
    }
}
