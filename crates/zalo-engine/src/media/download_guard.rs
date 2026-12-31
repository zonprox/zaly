//! URL validation, HTTPS upgrading, and HTML-error-page sniffing guards for media downloads.

use std::path::Path;
use std::time::Duration;

use super::http_pool::MAX_MEDIA_REDIRECTS;
use super::{is_zalo_cookie_host, photo_host_allowed};
use crate::context::EngineContext;

pub(crate) const MAX_STREAM_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub(crate) const HTML_SNIFF_LIMIT: usize = 512;
pub(crate) const MEDIA_EXPIRED_ERR: &str = "__zaly_media_expired__:";
pub(crate) const ZALO_MEDIA_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) ZaloPC/26.0 Chrome/126.0.0.0 Safari/537.36";

#[derive(Debug)]
pub(crate) enum MediaSendError {
    RedirectBlocked(String),
    Transport(String),
}

impl MediaSendError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::RedirectBlocked(m) | Self::Transport(m) => m,
        }
    }
}

fn is_loopback_test_url(url: &url::Url) -> bool {
    cfg!(test)
        && url.scheme() == "http"
        && matches!(
            url.host_str().map(str::to_ascii_lowercase).as_deref(),
            Some("127.0.0.1" | "localhost" | "[::1]")
        )
}

fn is_upgradable_zalo_cdn_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    matches!(h.as_str(), "zadn.vn" | "zalo.me")
        || h.ends_with(".zadn.vn")
        || h.ends_with(".zalo.me")
}

pub(crate) fn normalize_and_validate_media_url(raw_url: &str) -> Result<url::Url, String> {
    let mut parsed = url::Url::parse(raw_url.trim()).map_err(|e| e.to_string())?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("media URL must not contain userinfo".into());
    }
    match parsed.scheme() {
        "https" => {
            if !photo_host_allowed(parsed.host_str().unwrap_or("")) {
                return Err("invalid image host".into());
            }
            Ok(parsed)
        }
        "http" => {
            if is_loopback_test_url(&parsed) {
                return Ok(parsed);
            }
            let host = parsed.host_str().unwrap_or("").to_string();
            if is_upgradable_zalo_cdn_host(&host) {
                parsed
                    .set_scheme("https")
                    .map_err(|()| "failed upgrading Zalo CDN URL to https".to_string())?;
                if !photo_host_allowed(parsed.host_str().unwrap_or("")) {
                    return Err("invalid image host".into());
                }
                return Ok(parsed);
            }
            Err("only https image downloads are allowed".into())
        }
        _ => Err("only https image downloads are allowed".into()),
    }
}

pub(crate) fn validate_media_response_url(
    init: &url::Url,
    final_url: &url::Url,
) -> Result<(), String> {
    if is_loopback_test_url(final_url) {
        return Ok(());
    }
    if super::http_pool::media_redirect_allowed(init, final_url) {
        Ok(())
    } else {
        Err("media redirect violated HTTPS / host allowlist".into())
    }
}

pub(crate) fn validate_media_payload_not_html(
    content_type: Option<&str>,
    bytes: &[u8],
) -> Result<(), String> {
    if let Some(ct) = content_type {
        let lower_ct = ct
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if lower_ct == "text/html" || lower_ct.contains("application/xhtml+xml") {
            return Err(format!(
                "{MEDIA_EXPIRED_ERR} CDN returned an HTML error page instead of media"
            ));
        }
        if lower_ct.starts_with("text/")
            || lower_ct.contains("application/json")
            || lower_ct.contains("problem+json")
        {
            return Err(format!(
                "{MEDIA_EXPIRED_ERR} CDN returned a JSON/text error payload instead of media"
            ));
        }
    }
    let trimmed = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let idx = trimmed
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(trimmed.len());
    let post_ws = &trimmed[idx..];
    let head = &post_ws[..post_ws.len().min(32)];
    let head_lower: Vec<u8> = head.iter().map(u8::to_ascii_lowercase).collect();
    if [
        b"<!doctype".as_slice(),
        b"<html".as_slice(),
        b"<head".as_slice(),
        b"<title".as_slice(),
        b"<body".as_slice(),
        b"<script".as_slice(),
    ]
    .iter()
    .any(|sig| head_lower.starts_with(sig))
    {
        return Err(format!(
            "{MEDIA_EXPIRED_ERR} CDN returned an HTML error page instead of media"
        ));
    }
    if post_ws.starts_with(b"{") || post_ws.starts_with(b"[") {
        let json_head = &post_ws[..post_ws.len().min(256)];
        let json_lower = String::from_utf8_lossy(json_head).to_ascii_lowercase();
        if json_head.starts_with(b"{\"")
            || json_head.starts_with(b"[{\"")
            || [
                "\"error\"",
                "\"error_code\"",
                "\"message\"",
                "\"status\"",
                "\"code\"",
            ]
            .iter()
            .any(|k| json_lower.contains(k))
        {
            return Err(format!(
                "{MEDIA_EXPIRED_ERR} CDN returned a JSON error payload instead of media"
            ));
        }
    }
    Ok(())
}

pub(crate) fn cached_file_is_valid_non_html(path: &Path) -> bool {
    use std::io::Read as _;
    let Ok(md) = std::fs::metadata(path) else {
        return false;
    };
    if !md.is_file() || md.len() == 0 {
        return false;
    }
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut head = [0u8; 64];
    let n = f.read(&mut head).unwrap_or(0);
    validate_media_payload_not_html(None, &head[..n]).is_ok()
}

pub(crate) async fn send_media_with_redirects(
    ctx: &EngineContext,
    client: &reqwest::Client,
    method: reqwest::Method,
    init_url: &url::Url,
    extra_range_zero: bool,
    attach_zalo_headers: bool,
    per_hop_timeout: Option<Duration>,
) -> Result<reqwest::Response, MediaSendError> {
    let cookie_hdr = if attach_zalo_headers {
        ctx.session_parts()
            .ok()
            .map(|p| p.cookies.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut cur_url = init_url.clone();
    let mut cur_method = method;

    for hop in 0..=MAX_MEDIA_REDIRECTS {
        let mut req = client
            .request(cur_method.clone(), cur_url.clone())
            .header("User-Agent", ZALO_MEDIA_UA);
        if attach_zalo_headers && is_zalo_cookie_host(cur_url.host_str().unwrap_or("")) {
            req = req.header("Referer", "https://chat.zalo.me/");
            if !cookie_hdr.is_empty() {
                req = req.header("Cookie", &cookie_hdr);
            }
        }
        if extra_range_zero && cur_method == reqwest::Method::GET {
            req = req.header(reqwest::header::RANGE, "bytes=0-0");
        }
        let resp = match per_hop_timeout {
            Some(dur) => tokio::time::timeout(dur, req.send())
                .await
                .map_err(|_| MediaSendError::Transport("media request timed out".into()))?
                .map_err(|e| MediaSendError::Transport(e.to_string()))?,
            None => req
                .send()
                .await
                .map_err(|e| MediaSendError::Transport(e.to_string()))?,
        };
        let status = resp.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            if hop >= MAX_MEDIA_REDIRECTS {
                return Err(MediaSendError::RedirectBlocked("too many redirects".into()));
            }
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    MediaSendError::RedirectBlocked("redirect response missing Location".into())
                })?;
            let next_url = cur_url.join(loc).map_err(|e| {
                MediaSendError::RedirectBlocked(format!("invalid redirect URL: {e}"))
            })?;
            validate_media_response_url(init_url, &next_url)
                .map_err(MediaSendError::RedirectBlocked)?;
            if status == reqwest::StatusCode::SEE_OTHER
                || (matches!(status.as_u16(), 301 | 302) && cur_method != reqwest::Method::HEAD)
            {
                cur_method = reqwest::Method::GET;
            }
            cur_url = next_url;
            continue;
        }
        validate_media_response_url(init_url, resp.url())
            .map_err(MediaSendError::RedirectBlocked)?;
        return Ok(resp);
    }
    Err(MediaSendError::RedirectBlocked("too many redirects".into()))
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

pub(crate) async fn read_bounded_response(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let expected_len = resp.content_length();
    if let Some(len) = expected_len
        && len > max_bytes as u64
    {
        return Err(format!(
            "response exceeds maximum size of {max_bytes} bytes"
        ));
    }
    let mut buf = Vec::with_capacity(
        expected_len
            .and_then(|l| usize::try_from(l).ok())
            .map_or(0, |l| l.min(max_bytes).min(64 * 1024)),
    );
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if buf.len().saturating_add(chunk.len()) > max_bytes {
                    return Err(format!(
                        "response exceeds maximum size of {max_bytes} bytes"
                    ));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => {
                if let Some(expected) = expected_len
                    && (buf.len() as u64) < expected
                {
                    return Err(format!(
                        "media download truncated ({e}): received {} of {expected} bytes",
                        buf.len()
                    ));
                }
                return Err(e.to_string());
            }
        }
    }
    if let Some(expected) = expected_len
        && (buf.len() as u64) != expected
    {
        return Err(format!(
            "media download truncated: received {} of {expected} bytes",
            buf.len()
        ));
    }
    Ok(buf)
}
