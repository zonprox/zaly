//! Authenticated HTTP client and encrypted PC GET/POST helpers.

use crate::context::Context;
use crate::crypto::{decode_aes_secret, encode_aes_secret};
use crate::error::{Result, ZaloApiError};
use crate::http::endpoints::{is_trusted_zalo_service_host, zalo_https_redirect_policy};

/// Hard limit on raw HTTP response bodies for PC API and sticker catalog requests (`32 MiB`).
pub(crate) const MAX_HTTP_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Hard limit on gzip-decompressed HTTP JSON bodies (`32 MiB`).
pub(crate) const MAX_HTTP_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

fn validate_pc_host(host: &str) -> Result<()> {
    if !is_trusted_zalo_service_host(host) {
        return Err(ZaloApiError::Message(
            "blocked HTTP request to untrusted or non-HTTPS host".into(),
        ));
    }
    Ok(())
}

pub(crate) async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        return Err(ZaloApiError::Message(format!(
            "{label}: response size {len} exceeds limit {max_bytes} bytes"
        )));
    }
    let init_cap = resp
        .content_length()
        .map(|l| (l as usize).min(max_bytes))
        .unwrap_or(0);
    let mut out = Vec::with_capacity(init_cap);
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| ZaloApiError::Message(format!("{label} bytes: {}", e.without_url())))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(ZaloApiError::Message(format!(
                "{label}: response body exceeds limit {max_bytes} bytes"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn decompress_gzip_bounded(raw: &[u8], max_bytes: usize, label: &str) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let mut out = Vec::new();
    let n = flate2::read::GzDecoder::new(raw)
        .take((max_bytes as u64) + 1)
        .read_to_end(&mut out)
        .map_err(|e| ZaloApiError::Message(format!("{label} gzip: {e}")))?;
    if n > max_bytes {
        return Err(ZaloApiError::Message(format!(
            "{label} gzip exceeds limit {max_bytes} bytes"
        )));
    }
    Ok(out)
}

fn shared_client() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<std::result::Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    let res = CLIENT.get_or_init(|| {
        crate::ensure_tls_provider();
        let builder = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .pool_max_idle_per_host(6)
            .pool_idle_timeout(std::time::Duration::from_secs(45))
            .http1_only()
            .redirect(zalo_https_redirect_policy())
            .user_agent(crate::context::PC_USER_AGENT);
        crate::proxy::apply_proxy(builder)
            .map_err(|e| e.to_string())?
            .build()
            .map_err(|e| e.to_string())
    });
    match res {
        Ok(c) => Ok(c),
        Err(e) => Err(ZaloApiError::Message(e.clone())),
    }
}

fn parse_retry_after_secs(resp: &reqwest::Response) -> Option<u64> {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn decode_json_bytes(
    label: &str,
    status: reqwest::StatusCode,
    raw: &[u8],
) -> Result<serde_json::Value> {
    if raw.is_empty() {
        return Err(ZaloApiError::Message(format!(
            "{label}: HTTP {} empty body",
            status.as_u16()
        )));
    }
    let decoded: Vec<u8> = if raw.starts_with(&[0x1f, 0x8b]) {
        decompress_gzip_bounded(raw, MAX_HTTP_DECOMPRESSED_BYTES, label)?
    } else {
        raw.to_vec()
    };
    match serde_json::from_slice::<serde_json::Value>(&decoded) {
        Ok(v) => Ok(v),
        Err(e) => {
            if status.as_u16() == 429 {
                return Err(ZaloApiError::Message(format!(
                    "{label}: HTTP 429 Too Many Requests"
                )));
            }
            if !status.is_success() {
                return Err(ZaloApiError::Message(format!(
                    "{label}: HTTP {}",
                    status.as_u16()
                )));
            }
            let raw_str = String::from_utf8_lossy(&decoded);
            let trimmed = raw_str.trim_start();
            if trimmed.starts_with('<') {
                return Err(ZaloApiError::Message(format!(
                    "{label}: unexpected HTML response (HTTP {})",
                    status.as_u16()
                )));
            }
            let preview: String = trimmed
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(100)
                .collect();
            Err(ZaloApiError::Message(format!(
                "{label}: invalid JSON (HTTP {}): {e}: {preview}",
                status.as_u16()
            )))
        }
    }
}

async fn send_get_json_retry(
    url: url::Url,
    cookie: Option<&str>,
    label: &str,
) -> Result<serde_json::Value> {
    if !crate::http::endpoints::is_trusted_zalo_url(&url) {
        return Err(ZaloApiError::Message(format!(
            "{label}: blocked untrusted or non-HTTPS URL"
        )));
    }
    let client = shared_client()?;
    let backoffs = [0u64, 300, 750];
    let mut last_err = None;
    let mut retried_429 = false;
    for (attempt, delay_ms) in backoffs.iter().enumerate() {
        if *delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(*delay_ms)).await;
        }
        let mut req = client
            .get(url.clone())
            .header("origin", "https://chat.zalo.me")
            .header("referer", "https://chat.zalo.me/")
            .header("accept", "application/json, text/plain, */*");
        if let Some(c) = cookie.filter(|c| !c.is_empty()) {
            req = req.header("cookie", c);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                let retry_after = parse_retry_after_secs(&resp);
                let bytes = match read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES, label).await {
                    Ok(b) => b,
                    Err(e) => {
                        last_err = Some(e);
                        continue;
                    }
                };
                if status.as_u16() == 429 {
                    if !retried_429
                        && let Some(secs) = retry_after
                        && secs <= 5
                    {
                        retried_429 = true;
                        tokio::time::sleep(std::time::Duration::from_secs(secs.max(1))).await;
                        continue;
                    }
                    return Err(ZaloApiError::Message(format!(
                        "{label}: HTTP 429 Too Many Requests"
                    )));
                }
                let retryable_status = matches!(status.as_u16(), 502..=504);
                if (retryable_status || bytes.is_empty()) && attempt + 1 < backoffs.len() {
                    last_err = Some(ZaloApiError::Message(format!(
                        "{label}: HTTP {} ({} bytes)",
                        status.as_u16(),
                        bytes.len()
                    )));
                    continue;
                }
                return decode_json_bytes(label, status, &bytes);
            }
            Err(e) => {
                last_err = Some(ZaloApiError::Message(format!(
                    "{label}: {}",
                    e.without_url()
                )));
                if attempt + 1 >= backoffs.len() {
                    break;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| ZaloApiError::Message(format!("{label}: failed"))))
}

/// Encrypted PC GET API: `?zpw_ver&zpw_type&params=<AES(secret)>`, response decrypted with the same key.
pub async fn pc_get(
    ctx: &Context,
    secret_b64: &str,
    host: &str,
    path: &str,
    payload: &serde_json::Value,
) -> Result<serde_json::Value> {
    pc_get_with_cookies(ctx, secret_b64, host, path, payload, None).await
}

/// Sticker store: `category/list/v2` -> `dataUrl` (`getAllCate`, possibly gzipped) -> pack array.
pub async fn fetch_sticker_catalog(
    ctx: &Context,
    secret_b64: &str,
    cookie: &str,
) -> Result<serde_json::Value> {
    let host = "https://tt-sticker-wpa.chat.zalo.me";
    let v = pc_get_raw(
        ctx,
        secret_b64,
        host,
        "/api/message/sticker/category/list/v2",
        "",
        Some(cookie),
    )
    .await?;
    let data = v
        .get("data")
        .and_then(|x| x.as_str())
        .ok_or_else(|| ZaloApiError::Message("sticker store: missing data".into()))?;
    let pt = crate::crypto::decrypt_resp(secret_b64, data)?;
    let url = pt
        .pointer("/data/dataUrl")
        .and_then(|x| x.as_str())
        .ok_or_else(|| ZaloApiError::Message("sticker store: missing dataUrl".into()))?
        .to_string();
    if !is_trusted_zalo_service_host(&url) {
        return Err(ZaloApiError::Message(
            "sticker store: blocked untrusted or non-HTTPS dataUrl".into(),
        ));
    }
    let resp = shared_client()?
        .get(&url)
        .send()
        .await
        .map_err(|e| ZaloApiError::Message(format!("catalog: {}", e.without_url())))?;
    let raw = read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES, "catalog").await?;
    if raw.starts_with(&[0x1f, 0x8b]) {
        let decompressed = decompress_gzip_bounded(&raw, MAX_HTTP_DECOMPRESSED_BYTES, "catalog")?;
        Ok(serde_json::from_slice(&decompressed)?)
    } else {
        Ok(serde_json::from_slice(&raw)?)
    }
}

/// Like `pc_get_with_cookies` but encrypts raw plaintext (some APIs send `""`).
pub async fn pc_get_raw(
    ctx: &Context,
    secret_b64: &str,
    host: &str,
    path: &str,
    plaintext: &str,
    cookie: Option<&str>,
) -> Result<serde_json::Value> {
    validate_pc_host(host)?;
    let body = encode_aes_secret(secret_b64, plaintext.as_bytes())?;
    let mut url = url::Url::parse(&format!("{}{}", host.trim_end_matches('/'), path))
        .map_err(|e| ZaloApiError::Message(format!("bad host: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("zpw_ver", &ctx.api_version.to_string());
        pairs.append_pair("zpw_type", &ctx.api_type.to_string());
        pairs.append_pair("params", &body);
    }
    send_get_json_retry(url, cookie, &format!("pc api {path}")).await
}

pub async fn pc_get_with_cookies(
    ctx: &Context,
    secret_b64: &str,
    host: &str,
    path: &str,
    payload: &serde_json::Value,
    cookie: Option<&str>,
) -> Result<serde_json::Value> {
    validate_pc_host(host)?;
    let body = encode_aes_secret(secret_b64, serde_json::to_string(payload)?.as_bytes())?;
    let mut url = url::Url::parse(&format!("{}{}", host.trim_end_matches('/'), path))
        .map_err(|e| ZaloApiError::Message(format!("bad host: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("zpw_ver", &ctx.api_version.to_string());
        pairs.append_pair("zpw_type", &ctx.api_type.to_string());
        pairs.append_pair("params", &body);
    }
    let v = send_get_json_retry(url, cookie, &format!("pc api {path}")).await?;
    pc_decode_envelope(secret_b64, &v)
}

/// PC GET API without `params=` (`zpw_ver` + `zpw_type` only, e.g. `/api/group/getlg/v4`).
pub async fn pc_get_plain(
    ctx: &Context,
    secret_b64: &str,
    host: &str,
    path: &str,
    cookie: Option<&str>,
) -> Result<serde_json::Value> {
    validate_pc_host(host)?;
    let mut url = url::Url::parse(&format!("{}{}", host.trim_end_matches('/'), path))
        .map_err(|e| ZaloApiError::Message(format!("bad host: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("zpw_ver", &ctx.api_version.to_string());
        pairs.append_pair("zpw_type", &ctx.api_type.to_string());
    }
    let v = send_get_json_retry(url, cookie, &format!("pc api {path}")).await?;
    pc_decode_envelope(secret_b64, &v)
}

/// PC POST API placing `params=<AES(secret)>` in query string, empty body (e.g. `sendGif`).
pub async fn pc_post_query(
    ctx: &Context,
    secret_b64: &str,
    host: &str,
    path: &str,
    payload: &serde_json::Value,
    cookie: Option<&str>,
) -> Result<serde_json::Value> {
    validate_pc_host(host)?;
    let body = encode_aes_secret(secret_b64, serde_json::to_string(payload)?.as_bytes())?;
    let mut url = url::Url::parse(&format!("{}{}", host.trim_end_matches('/'), path))
        .map_err(|e| ZaloApiError::Message(format!("bad host: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("zpw_ver", &ctx.api_version.to_string());
        pairs.append_pair("zpw_type", &ctx.api_type.to_string());
        pairs.append_pair("params", &body);
    }
    let mut req = shared_client()?
        .post(url)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header("accept", "application/json, text/plain, */*");
    if let Some(c) = cookie.filter(|c| !c.is_empty()) {
        req = req.header("cookie", c);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ZaloApiError::Message(format!("pc post {path}: {}", e.without_url())))?;
    let status = resp.status();
    let bytes =
        read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES, &format!("pc post {path}")).await?;
    let v = decode_json_bytes(&format!("pc post {path}"), status, &bytes)?;
    pc_decode_envelope(secret_b64, &v)
}

/// Form POST `params=<AES(secret)>` (`message/sms`, ...) + optional cookies.
pub async fn pc_post(
    ctx: &Context,
    secret_b64: &str,
    host: &str,
    path: &str,
    payload: &serde_json::Value,
    cookie: Option<&str>,
) -> Result<serde_json::Value> {
    validate_pc_host(host)?;
    let body = encode_aes_secret(secret_b64, serde_json::to_string(payload)?.as_bytes())?;
    let form = format!("params={}", urlencoding(&body));
    let mut url = url::Url::parse(&format!("{}{}", host.trim_end_matches('/'), path))
        .map_err(|e| ZaloApiError::Message(format!("bad host: {e}")))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("zpw_ver", &ctx.api_version.to_string());
        pairs.append_pair("zpw_type", &ctx.api_type.to_string());
        pairs.append_pair("nretry", "0");
    }
    let mut req = shared_client()?
        .post(url)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header("accept", "application/json, text/plain, */*")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form);
    if let Some(c) = cookie.filter(|c| !c.is_empty()) {
        req = req.header("cookie", c);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ZaloApiError::Message(format!("pc post {path}: {}", e.without_url())))?;
    let status = resp.status();
    let bytes =
        read_bounded_bytes(resp, MAX_HTTP_RESPONSE_BYTES, &format!("pc post {path}")).await?;
    let v = decode_json_bytes(&format!("pc post {path}"), status, &bytes)?;
    pc_decode_envelope(secret_b64, &v)
}

fn urlencoding(s: &str) -> String {
    let mut o = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            o.push(b as char);
        } else {
            o.push_str(&format!("%{b:02X}"));
        }
    }
    o
}

/// Decrypts envelope `{"error_code":0,"data":"<b64>"}` using session secret.
pub fn pc_decode_envelope(secret_b64: &str, v: &serde_json::Value) -> Result<serde_json::Value> {
    if v.get("error_code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(ZaloApiError::Coded {
            message: v
                .get("error_message")
                .and_then(|m| m.as_str())
                .unwrap_or("pc api error")
                .to_string(),
            code: v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1),
        });
    }
    match v.get("data") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => {
            let pt = decode_aes_secret(secret_b64, s)?;
            Ok(serde_json::from_slice(pt.as_bytes())?)
        }
        other => Ok(other.cloned().unwrap_or(serde_json::Value::Null)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD as B64};

    #[test]
    fn gzip_decompression_rejects_oversized_payloads() {
        use std::io::Write as _;
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&vec![b'a'; 4096]).unwrap();
        let gz = enc.finish().unwrap();

        assert!(decompress_gzip_bounded(&gz, 1024, "test").is_err());
        assert_eq!(
            decompress_gzip_bounded(&gz, 4096, "test").unwrap().len(),
            4096
        );
    }

    #[tokio::test]
    async fn pc_helpers_reject_untrusted_or_http_hosts() {
        let ctx = crate::context::create_pc_context(None);
        let key = B64.encode([7u8; 16]);
        let payload = serde_json::json!({"x": 1});

        for bad_host in [
            "http://wpa.chat.zalo.me",
            "https://evil.example.com",
            "https://127.0.0.1:8080",
            "https://attacker@wpa.chat.zalo.me",
        ] {
            assert!(
                pc_get_raw(&ctx, &key, bad_host, "/api/test", "", Some("z=1"))
                    .await
                    .is_err(),
                "pc_get_raw must reject {bad_host}"
            );
            assert!(
                pc_get_with_cookies(&ctx, &key, bad_host, "/api/test", &payload, Some("z=1"))
                    .await
                    .is_err(),
                "pc_get_with_cookies must reject {bad_host}"
            );
            assert!(
                pc_get_plain(&ctx, &key, bad_host, "/api/test", Some("z=1"))
                    .await
                    .is_err(),
                "pc_get_plain must reject {bad_host}"
            );
            assert!(
                pc_post_query(&ctx, &key, bad_host, "/api/test", &payload, Some("z=1"))
                    .await
                    .is_err(),
                "pc_post_query must reject {bad_host}"
            );
            assert!(
                pc_post(&ctx, &key, bad_host, "/api/test", &payload, Some("z=1"))
                    .await
                    .is_err(),
                "pc_post must reject {bad_host}"
            );
        }
    }

    #[tokio::test]
    async fn read_bounded_bytes_enforces_limit_on_headers_and_stream() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            for _ in 0..2 {
                if let Ok((mut sock, _)) = listener.accept().await {
                    let mut req = [0u8; 512];
                    let _ = sock.read(&mut req).await;
                    let hdr =
                        "HTTP/1.1 200 OK\r\nContent-Length: 4096\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&vec![b'x'; 4096]).await;
                }
            }
        });

        let c = reqwest::Client::new();
        let r1 = c.get(format!("http://{addr}/1")).send().await.unwrap();
        assert!(read_bounded_bytes(r1, 1024, "hdr").await.is_err());

        let r2 = c.get(format!("http://{addr}/2")).send().await.unwrap();
        assert_eq!(
            read_bounded_bytes(r2, 4096, "ok").await.unwrap().len(),
            4096
        );
        let _ = srv.await;
    }
}
