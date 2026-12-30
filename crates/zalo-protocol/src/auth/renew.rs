//! Proactive session renewal via `POST {aext}/api/exta/rnw` using `zpw_kt`.

use crate::auth::qr::{MAX_AUTH_RESPONSE_BYTES, hostname};
use crate::context::Context;
use crate::crypto::{decode_aes_secret, encode_aes_secret};
use crate::http::client::read_bounded_bytes;
use crate::http::endpoints::{is_trusted_zalo_auth_url, zalo_auth_redirect_policy};

const DEFAULT_AEXT_HOST: &str = "https://aext.chat.zalo.me";
const RENEW_PATH: &str = "/api/exta/rnw";

/// Outcome of a session renewal attempt against `/api/exta/rnw`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenewOutcome {
    Renewed {
        zpw_sek: String,
        refresh_token: Option<String>,
        session_end_ts: Option<i64>,
    },
    NoToken,
    Rejected {
        code: i64,
        message: String,
    },
    TransientError(String),
}

/// Normalizes a raw Unix timestamp to seconds (`>= 10_000_000_000` is treated as milliseconds).
pub fn normalize_unix_ts_seconds(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    if raw >= 10_000_000_000 {
        Some(raw / 1000)
    } else {
        Some(raw)
    }
}

fn parse_ts_value(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok()))
            .and_then(normalize_unix_ts_seconds),
        serde_json::Value::String(s) => s
            .trim()
            .parse::<i64>()
            .ok()
            .and_then(normalize_unix_ts_seconds),
        _ => None,
    }
}

/// Extracts `end_ts` (normalized to Unix seconds) from `getLoginInfo` or `exta/rnw` payloads.
pub fn extract_session_end_ts(info: &serde_json::Value) -> Option<i64> {
    [
        info.pointer("/settings/authen/end_ts"),
        info.pointer("/setttings/authen/end_ts"),
        info.pointer("/authen/end_ts"),
        info.get("end_ts"),
    ]
    .into_iter()
    .flatten()
    .find_map(parse_ts_value)
}

/// Extracts a non-empty refresh token (`zpw_kt`) from `getLoginInfo` data.
pub(crate) fn extract_refresh_token(info: &serde_json::Value) -> Option<String> {
    info.get("zpw_kt")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn encode_form_value(s: &str) -> String {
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

fn sanitize_error_message(
    raw: &str,
    refresh_token: &str,
    secret_key: &str,
    cookies: &str,
) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut secrets: Vec<&str> = Vec::new();
    for secret in [refresh_token.trim(), secret_key.trim(), cookies.trim()] {
        if !secret.is_empty() {
            secrets.push(secret);
        }
    }
    for segment in cookies.split(';') {
        let seg = segment.trim();
        if !seg.is_empty() {
            secrets.push(seg);
            if let Some((_, val)) = seg.split_once('=') {
                let val = val.trim();
                if val.len() >= 4 {
                    secrets.push(val);
                }
            }
        }
    }
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    secrets.dedup();

    let mut out = String::with_capacity(cleaned.len());
    let mut rest = cleaned.as_str();
    while !rest.is_empty() {
        if let Some(matched) = secrets.iter().find(|&&s| rest.starts_with(s)) {
            out.push_str("<redacted>");
            rest = &rest[matched.len()..];
        } else if let Some(c) = rest.chars().next() {
            out.push(c);
            rest = &rest[c.len_utf8()..];
        } else {
            break;
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn resolve_renew_base_url(service_map: &serde_json::Value) -> Result<url::Url, String> {
    let mut saw_candidate = false;
    for key in ["aext", "authen_extra"] {
        let Some(val) = service_map.get(key) else {
            continue;
        };
        let candidates: Vec<&str> = match val {
            serde_json::Value::Array(arr) => arr.iter().filter_map(|v| v.as_str()).collect(),
            serde_json::Value::String(s) => vec![s.as_str()],
            _ => Vec::new(),
        };
        for raw in candidates {
            let trimmed = raw.trim().trim_end_matches('/');
            if trimmed.is_empty() {
                continue;
            }
            saw_candidate = true;
            if let Ok(parsed) = url::Url::parse(trimmed)
                && is_trusted_zalo_auth_url(&parsed)
            {
                return Ok(parsed);
            }
        }
    }

    if saw_candidate {
        return Err("blocked untrusted or non-HTTPS auth host".into());
    }

    let fallback = url::Url::parse(DEFAULT_AEXT_HOST)
        .map_err(|e| format!("invalid default renew host: {e}"))?;
    if !is_trusted_zalo_auth_url(&fallback) {
        return Err("default renew host failed trust check".into());
    }
    Ok(fallback)
}

fn build_renew_client() -> Result<reqwest::Client, String> {
    crate::ensure_tls_provider();
    let builder = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .http1_only()
        .pool_max_idle_per_host(2)
        .pool_idle_timeout(std::time::Duration::from_secs(15))
        .redirect(zalo_auth_redirect_policy())
        .cookie_store(false)
        .user_agent(crate::context::PC_USER_AGENT);
    crate::proxy::apply_proxy(builder)
        .map_err(|e| e.to_string())?
        .build()
        .map_err(|e| e.to_string())
}

/// Renews the active session using `refresh_token` (`zpw_kt`) via `POST {aext}/api/exta/rnw`.
pub async fn renew_session(
    ctx: &Context,
    service_map: &serde_json::Value,
    refresh_token: &str,
    cookies: &str,
) -> RenewOutcome {
    if refresh_token.trim().is_empty() {
        return RenewOutcome::NoToken;
    }

    let base_url = match resolve_renew_base_url(service_map) {
        Ok(u) => u,
        Err(msg) => return RenewOutcome::TransientError(msg),
    };
    let client = match build_renew_client() {
        Ok(c) => c,
        Err(msg) => return RenewOutcome::TransientError(msg),
    };

    renew_session_with_client(ctx, &client, &base_url, refresh_token, cookies).await
}

async fn renew_session_with_client(
    ctx: &Context,
    client: &reqwest::Client,
    base_url: &url::Url,
    refresh_token: &str,
    cookies: &str,
) -> RenewOutcome {
    let token = refresh_token.trim();
    if token.is_empty() {
        return RenewOutcome::NoToken;
    }

    let Some(secret_key) = ctx
        .secret_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return RenewOutcome::TransientError("missing session secret_key".into());
    };

    let mut url = match base_url.join(RENEW_PATH) {
        Ok(u) => u,
        Err(e) => return RenewOutcome::TransientError(format!("invalid renew url: {e}")),
    };
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("zpw_ver", &ctx.api_version.to_string());
        pairs.append_pair("zpw_type", &ctx.api_type.to_string());
    }

    let payload = serde_json::json!({
        "token": token,
        "imei": ctx.imei.as_deref().unwrap_or_default(),
        "computer_name": hostname(),
    });
    let payload_bytes = match serde_json::to_vec(&payload) {
        Ok(b) => b,
        Err(e) => return RenewOutcome::TransientError(format!("serialize renew params: {e}")),
    };
    let encrypted = match encode_aes_secret(secret_key, &payload_bytes) {
        Ok(s) => s,
        Err(_) => return RenewOutcome::TransientError("failed to encrypt renew params".into()),
    };
    let form_body = format!("params={}", encode_form_value(&encrypted));

    let mut req = client
        .post(url)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header("accept", "application/json, text/plain, */*")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(form_body);
    if !cookies.trim().is_empty() {
        req = req.header("cookie", cookies.trim());
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            return RenewOutcome::TransientError(format!("exta/rnw http: {}", e.without_url()));
        }
    };

    let status = resp.status();
    let bytes = match read_bounded_bytes(resp, MAX_AUTH_RESPONSE_BYTES, "exta/rnw").await {
        Ok(b) => b,
        Err(e) => return RenewOutcome::TransientError(e.to_string()),
    };

    let outer: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(_) => {
            return RenewOutcome::TransientError(format!(
                "exta/rnw: HTTP {} invalid json",
                status.as_u16()
            ));
        }
    };

    if let Some(code) = outer.get("error_code").and_then(|c| c.as_i64())
        && code != 0
    {
        let raw_msg = outer
            .get("error_message")
            .and_then(|m| m.as_str())
            .unwrap_or("");
        return RenewOutcome::Rejected {
            code,
            message: sanitize_error_message(raw_msg, token, secret_key, cookies),
        };
    }

    if !status.is_success() {
        return RenewOutcome::TransientError(format!("exta/rnw: HTTP {}", status.as_u16()));
    }

    let inner: serde_json::Value = match outer.get("data") {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => {
            let pt = match decode_aes_secret(secret_key, s) {
                Ok(pt) => pt,
                Err(_) => {
                    return RenewOutcome::TransientError("exta/rnw: failed to decrypt data".into());
                }
            };
            match serde_json::from_str(&pt) {
                Ok(v) => v,
                Err(_) => {
                    return RenewOutcome::TransientError("exta/rnw: invalid decrypted json".into());
                }
            }
        }
        Some(obj @ serde_json::Value::Object(_)) => obj.clone(),
        _ => return RenewOutcome::TransientError("exta/rnw: missing data".into()),
    };

    if let Some(code) = inner.get("error_code").and_then(|c| c.as_i64())
        && code != 0
    {
        let raw_msg = inner
            .get("error_message")
            .and_then(|m| m.as_str())
            .unwrap_or("");
        return RenewOutcome::Rejected {
            code,
            message: sanitize_error_message(raw_msg, token, secret_key, cookies),
        };
    }

    let data_obj = inner
        .get("data")
        .filter(|d| d.is_object())
        .unwrap_or(&inner);
    let Some(zpw_sek) = data_obj
        .get("zpw_sek")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    else {
        return RenewOutcome::TransientError("exta/rnw: missing zpw_sek".into());
    };

    let next_refresh_token = data_obj
        .get("zpw_kt")
        .or_else(|| data_obj.get("token"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let session_end_ts =
        extract_session_end_ts(data_obj).or_else(|| extract_session_end_ts(&inner));

    RenewOutcome::Renewed {
        zpw_sek,
        refresh_token: next_refresh_token,
        session_end_ts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    fn test_context(secret_key: &str) -> Context {
        let mut ctx = crate::context::create_pc_context(None);
        ctx.imei = Some("test-imei-123".into());
        ctx.secret_key = Some(secret_key.into());
        ctx
    }

    #[test]
    fn end_ts_normalizes_seconds_and_milliseconds_and_typo_key() {
        assert_eq!(
            normalize_unix_ts_seconds(1_750_000_000),
            Some(1_750_000_000)
        );
        assert_eq!(
            normalize_unix_ts_seconds(1_750_000_000_123),
            Some(1_750_000_000)
        );
        assert_eq!(normalize_unix_ts_seconds(0), None);
        assert_eq!(normalize_unix_ts_seconds(-5), None);

        assert_eq!(
            extract_session_end_ts(&json!({
                "settings": {"authen": {"end_ts": 1_760_000_000_000i64}}
            })),
            Some(1_760_000_000)
        );
        assert_eq!(
            extract_session_end_ts(&json!({
                "setttings": {"authen": {"end_ts": "1761234567"}}
            })),
            Some(1_761_234_567)
        );
        assert_eq!(
            extract_session_end_ts(&json!({"end_ts": 1_762_000_000i64})),
            Some(1_762_000_000)
        );
    }

    #[tokio::test]
    async fn renew_session_rejects_untrusted_service_map_hosts_and_empty_token() {
        let key = B64.encode([9u8; 16]);
        let ctx = test_context(&key);

        assert_eq!(
            renew_session(&ctx, &json!({}), "   ", "zpw_sek=old").await,
            RenewOutcome::NoToken
        );

        for smap in [
            json!({"aext": ["http://aext.chat.zalo.me"]}),
            json!({"aext": ["https://evil.example.com"]}),
            json!({"authen_extra": ["https://f.zdn.vn"]}),
            json!({"aext": ["https://user:pass@aext.chat.zalo.me"]}),
        ] {
            let outcome = renew_session(&ctx, &smap, "secret-kt-token", "zpw_sek=old").await;
            match outcome {
                RenewOutcome::TransientError(msg) => {
                    assert!(
                        msg.contains("untrusted"),
                        "expected untrusted error, got: {msg}"
                    );
                    assert!(!msg.contains("secret-kt-token"));
                }
                other => panic!("expected TransientError for {smap}, got {other:?}"),
            }
        }

        assert_eq!(
            resolve_renew_base_url(&json!({})).unwrap().as_str(),
            "https://aext.chat.zalo.me/"
        );
        assert_eq!(
            resolve_renew_base_url(&json!({"authen_extra": ["https://aext2.chat.zalo.me/"]}))
                .unwrap()
                .as_str(),
            "https://aext2.chat.zalo.me/"
        );
    }

    async fn spawn_mock_renew_server(
        expected_secret_key: String,
        expected_refresh_token: String,
        expected_cookie: String,
        response_json: serde_json::Value,
    ) -> (url::Url, tokio::task::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            let header_end;
            loop {
                let n = sock.read(&mut tmp).await.unwrap();
                assert!(n > 0, "unexpected EOF reading request");
                buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = pos + 4;
                    break;
                }
            }
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            let content_len = head
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            while buf.len() < header_end + content_len {
                let n = sock.read(&mut tmp).await.unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }

            let body_str =
                String::from_utf8_lossy(&buf[header_end..header_end + content_len]).to_string();
            assert!(head.starts_with("POST /api/exta/rnw?zpw_ver=690&zpw_type=23 "));
            assert!(
                head.to_ascii_lowercase()
                    .contains(&format!("cookie: {}", expected_cookie.to_ascii_lowercase()))
            );

            let params_val = url::form_urlencoded::parse(body_str.as_bytes())
                .find_map(|(k, v)| (k == "params").then(|| v.into_owned()))
                .expect("missing params form field");
            let decrypted = decode_aes_secret(&expected_secret_key, &params_val).unwrap();
            let req_json: serde_json::Value = serde_json::from_str(&decrypted).unwrap();
            assert_eq!(req_json["token"], expected_refresh_token);
            assert_eq!(req_json["imei"], "test-imei-123");

            let resp_body = serde_json::to_string(&response_json).unwrap();
            let http_resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp_body.len(),
                resp_body
            );
            sock.write_all(http_resp.as_bytes()).await.unwrap();
            head
        });
        (url::Url::parse(&format!("http://{addr}")).unwrap(), handle)
    }

    #[tokio::test]
    async fn loopback_renew_session_succeeds_and_parses_rotated_tokens() {
        let key = B64.encode([5u8; 16]);
        let ctx = test_context(&key);
        let refresh = "SUPER_SECRET_REFRESH_TOKEN";
        let cookie = "zpw_sek=OLD_COOKIE_SEK";

        let inner = json!({
            "zpw_sek": "NEW_ROTATED_SEK_VALUE",
            "token": "ROTATED_KT_TOKEN",
            "settings": {"authen": {"end_ts": 1_780_000_000_000i64}},
        });
        let enc_data =
            encode_aes_secret(&key, serde_json::to_string(&inner).unwrap().as_bytes()).unwrap();
        let (base_url, srv) = spawn_mock_renew_server(
            key.clone(),
            refresh.into(),
            cookie.into(),
            json!({"error_code": 0, "data": enc_data}),
        )
        .await;

        let client = build_renew_client().unwrap();
        let outcome = renew_session_with_client(&ctx, &client, &base_url, refresh, cookie).await;
        srv.await.unwrap();

        assert_eq!(
            outcome,
            RenewOutcome::Renewed {
                zpw_sek: "NEW_ROTATED_SEK_VALUE".into(),
                refresh_token: Some("ROTATED_KT_TOKEN".into()),
                session_end_ts: Some(1_780_000_000),
            }
        );
    }

    #[tokio::test]
    async fn loopback_renew_session_handles_266_and_redacts_secrets() {
        let key = B64.encode([11u8; 16]);
        let ctx = test_context(&key);
        let refresh = "SENSITIVE_KT_SECRET";
        let cookie = "zpw_sek=SENSITIVE_COOKIE_SEK";

        let (base_url, srv) = spawn_mock_renew_server(
            key.clone(),
            refresh.into(),
            cookie.into(),
            json!({
                "error_code": 266,
                "error_message": format!("token expired: {refresh} key={key} ck={cookie}\n"),
            }),
        )
        .await;

        let client = build_renew_client().unwrap();
        let outcome = renew_session_with_client(&ctx, &client, &base_url, refresh, cookie).await;
        srv.await.unwrap();

        match outcome {
            RenewOutcome::Rejected { code, message } => {
                assert_eq!(code, 266);
                assert!(
                    !message.contains(refresh),
                    "leaked refresh token: {message}"
                );
                assert!(!message.contains(&key), "leaked secret key: {message}");
                assert!(!message.contains(cookie), "leaked cookies: {message}");
                assert!(message.contains("<redacted>"));
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn loopback_renew_session_redacts_individual_cookie_segments_in_error_message() {
        let key = B64.encode([13u8; 16]);
        let ctx = test_context(&key);
        let refresh = "SENSITIVE_KT_MULTI";
        let sek_cookie = "zpw_sek=SENSITIVE_MULTI_COOKIE_SEK";
        let cookie_header = format!("{sek_cookie}; zpw_uid=500001; __zi=TRACKING_ID");

        let (base_url, srv) = spawn_mock_renew_server(
            key.clone(),
            refresh.into(),
            cookie_header.clone(),
            json!({
                "error_code": 266,
                "error_message": format!("rejected cookie {sek_cookie} for uid=500001"),
            }),
        )
        .await;

        let client = build_renew_client().unwrap();
        let outcome =
            renew_session_with_client(&ctx, &client, &base_url, refresh, &cookie_header).await;
        srv.await.unwrap();

        match outcome {
            RenewOutcome::Rejected { code, message } => {
                assert_eq!(code, 266);
                assert!(
                    !message.contains("SENSITIVE_MULTI_COOKIE_SEK"),
                    "leaked individual cookie segment secret in error message: {message}"
                );
                assert!(message.contains("<redacted>"));
            }
            other => panic!("expected Rejected, got {other:?}"),
        }
    }
}
