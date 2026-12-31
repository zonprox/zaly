//! Pre-dialog media availability probes and video poster frame extraction.

use std::io::Read as _;
use std::path::Path;
use std::time::Duration;

use zalo_content::text::bank_card::VIETQR_URI_SCHEME;
use zalo_domain::model::media::MediaFailureKind;

use super::download_guard::{
    MediaSendError, normalize_and_validate_media_url, send_media_with_redirects,
    validate_media_payload_not_html,
};
use super::media_file_key;
use crate::context::EngineContext;

const PROBE_TIMEOUT: Duration = Duration::from_secs(12);

/// Probe whether a remote media URL is currently downloadable before opening Save As dialogs.
///
/// Local/in-memory URIs (`local_files`, `file://`, `zasset://`, `data:`, `vietqr://`) skip
/// remote probing and return `Ok(())`.
pub(crate) async fn check_media_available(
    ctx: &EngineContext,
    raw_url: &str,
) -> Result<(), MediaFailureKind> {
    let url = raw_url.trim();
    if url.is_empty() {
        return Err(MediaFailureKind::Expired);
    }
    if url.starts_with(VIETQR_URI_SCHEME)
        || url.starts_with("data:")
        || url.starts_with("zasset://")
        || url.starts_with("/zasset/")
        || url.starts_with("file://")
    {
        return Ok(());
    }
    let fk = media_file_key(url);
    if !fk.is_empty()
        && let Some(row) = ctx.db.lookup_local_file(&fk)
        && Path::new(&row.local_path).is_file()
    {
        return Ok(());
    }

    let parsed =
        normalize_and_validate_media_url(url).map_err(|e| MediaFailureKind::from_error_str(&e))?;
    let client = ctx
        .http_pool
        .media_download()
        .map_err(|_| MediaFailureKind::Transient)?;

    let map_send_err = |err: MediaSendError| match err {
        MediaSendError::RedirectBlocked(_) => MediaFailureKind::Expired,
        MediaSendError::Transport(_) => MediaFailureKind::Transient,
    };

    let mut resp = send_media_with_redirects(
        ctx,
        &client,
        reqwest::Method::HEAD,
        &parsed,
        false,
        true,
        Some(PROBE_TIMEOUT),
    )
    .await
    .map_err(map_send_err)?;

    if matches!(
        resp.status(),
        reqwest::StatusCode::METHOD_NOT_ALLOWED
            | reqwest::StatusCode::NOT_IMPLEMENTED
            | reqwest::StatusCode::FORBIDDEN
    ) {
        resp = send_media_with_redirects(
            ctx,
            &client,
            reqwest::Method::GET,
            &parsed,
            true,
            true,
            Some(PROBE_TIMEOUT),
        )
        .await
        .map_err(map_send_err)?;
    }

    let status = resp.status();
    if matches!(
        status,
        reqwest::StatusCode::NOT_FOUND | reqwest::StatusCode::GONE
    ) {
        return Err(MediaFailureKind::Expired);
    }
    if !status.is_success() {
        return Err(MediaFailureKind::Transient);
    }

    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if validate_media_payload_not_html(ctype.as_deref(), &[]).is_err() {
        return Err(MediaFailureKind::Expired);
    }
    Ok(())
}

/// Extract a PNG poster frame from a local video file (works for both `account_data_dir` and
/// user-chosen `Save As` paths).
pub(crate) async fn extract_video_poster_png(
    path: &Path,
    target_w: u32,
) -> Result<Vec<u8>, MediaFailureKind> {
    let path_buf = path.to_path_buf();
    let w = target_w.clamp(120, 1280);
    tokio::task::spawn_blocking(move || -> Result<Vec<u8>, MediaFailureKind> {
        let mut file = std::fs::File::open(&path_buf).map_err(|_| MediaFailureKind::Expired)?;
        let md = file.metadata().map_err(|_| MediaFailureKind::Expired)?;
        if !md.is_file() || md.len() == 0 {
            return Err(MediaFailureKind::Expired);
        }
        let mut head = [0u8; 32];
        let n = file
            .read(&mut head)
            .map_err(|_| MediaFailureKind::Transient)?;
        if !zalo_media::video::mp4::is_supported_video_header(&head[..n]) {
            return Err(MediaFailureKind::Expired);
        }
        zalo_media::video::mp4::extract_mp4_poster_png(&path_buf, w)
            .map_err(|_| MediaFailureKind::Transient)
    })
    .await
    .map_err(|_| MediaFailureKind::Transient)?
}
