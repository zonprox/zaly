//! URL validation, HTTPS upgrading, and HTML-error-page sniffing guards for media downloads.

use std::path::Path;

use super::photo_host_allowed;

pub(crate) const MAX_STREAM_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;
pub(crate) const HTML_SNIFF_LIMIT: usize = 512;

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

pub(crate) fn validate_media_response_url(url: &url::Url) -> Result<(), String> {
    if is_loopback_test_url(url) {
        return Ok(());
    }
    if url.scheme() != "https" || !photo_host_allowed(url.host_str().unwrap_or("")) {
        return Err("media redirect violated HTTPS / host allowlist".into());
    }
    Ok(())
}

pub(crate) fn validate_media_payload_not_html(
    content_type: Option<&str>,
    bytes: &[u8],
) -> Result<(), String> {
    if let Some(ct) = content_type {
        let lower_ct = ct.to_ascii_lowercase();
        if lower_ct.contains("text/html") || lower_ct.contains("application/xhtml+xml") {
            return Err("CDN returned an HTML error page instead of media".into());
        }
    }
    let trimmed = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let idx = trimmed
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(trimmed.len());
    let head = &trimmed[idx..trimmed.len().min(idx + 32)];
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
        return Err("CDN returned an HTML error page instead of media".into());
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

pub(crate) async fn read_bounded_response(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(format!(
            "response exceeds maximum size of {max_bytes} bytes"
        ));
    }
    let mut buf = Vec::with_capacity(
        resp.content_length()
            .and_then(|l| usize::try_from(l).ok())
            .map_or(0, |l| l.min(max_bytes).min(64 * 1024)),
    );
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!(
                "response exceeds maximum size of {max_bytes} bytes"
            ));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}
