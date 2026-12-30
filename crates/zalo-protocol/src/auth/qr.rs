//! QR code login flow for desktop sessions (`reqqr` -> `pc-status` -> `getLoginInfo`).
//!
//! Flow:
//! 1. `GET wpa.chat.zalo.me/api/login/reqqr?zcid&zcid_ext&enc_ver&params`
//!    (`params` = AES-128-CBC JSON `{computer_name, imei, language, ts}` with a
//!    per-request key derived from `(zcid, zcid_ext)`, same `ParamsEncryptor` math
//!    as chat; response `data` decrypts with the same key).
//!    Inner: `{base64_qr, token_id, qr_timeout, qr_retry, chk_wait_scan, ...}`.
//! 2. Poll `GET qr.id.zalo.me/polling/qr/pc-status?src=pc&code=<token_id>`
//!    until `data` carries `uid` (scanned+confirmed).
//! 3. `GET .../api/login/getServerInfo` (unsigned, then signed with
//!    `signkey=MD5("zsecure"+"getserverinfo"+values)`), then
//!    `GET .../api/login/getLoginInfo?...&params=` (per-request key again)
//!    -> `loginInfo {uid, zpw_enk, zpw_ws, zpw_service_map_v3, ...}`.
//!
//! Session decryption key is `zpw_enk` (AES-128-CBC, IV = 0 for API payload bodies).

use crate::auth::login::encrypt_params;
use crate::auth::qr_sync::parse_sync_bool;
pub use crate::auth::qr_sync::{MobileSyncIntent, detect_mobile_sync_intent};
use crate::auth::webqr::WebQrCookieJar;
use crate::context::Context;
use crate::crypto::aes_cbc_decrypt_request_key;
use crate::error::{Result, ZaloApiError};
use crate::http::client::read_bounded_bytes;
use crate::http::endpoints::{is_trusted_zalo_auth_url, zalo_auth_redirect_policy};
use crate::utils::make_url;
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};
use zalo_domain::config::ZaloCoreConfig;

pub const REQQR_URL: &str = "https://wpa.chat.zalo.me/api/login/reqqr";
pub const GET_SERVER_INFO_URL: &str = "https://wpa.chat.zalo.me/api/login/getServerInfo";
pub const GET_LOGIN_INFO_URL: &str = "https://wpa.chat.zalo.me/api/login/getLoginInfo";

pub(crate) const MAX_AUTH_RESPONSE_BYTES: usize = 2 * 1024 * 1024;

fn validate_auth_url(url_str: &str, label: &str) -> Result<url::Url> {
    let parsed = url::Url::parse(url_str.trim())
        .map_err(|e| ZaloApiError::Message(format!("{label}: invalid URL ({e})")))?;
    if !is_trusted_zalo_auth_url(&parsed) {
        return Err(ZaloApiError::Message(format!(
            "{label}: blocked untrusted or non-HTTPS URL"
        )));
    }
    Ok(parsed)
}

async fn read_bounded_auth_json(resp: reqwest::Response, label: &str) -> Result<serde_json::Value> {
    let bytes = read_bounded_bytes(resp, MAX_AUTH_RESPONSE_BYTES, label).await?;
    serde_json::from_slice(&bytes)
        .map_err(|e| ZaloApiError::Message(format!("{label}: invalid json ({e})")))
}

fn redacted_error_summary(v: &serde_json::Value) -> String {
    let code = v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1);
    let msg = v
        .get("error_message")
        .and_then(|m| m.as_str())
        .unwrap_or("");
    format!("error_code={code} error_message={msg:?}")
}

/// Dedicated HTTP client for the QR login session (preserves cookies across auth steps).
pub type HttpClient = reqwest::Client;

fn millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn hostname() -> String {
    if let Ok(s) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    for key in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(key) {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "Zaly".to_string()
}

fn json_uid_string(v: Option<&serde_json::Value>) -> Option<String> {
    match v {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() && s.trim() != "0" => {
            Some(s.trim().to_string())
        }
        Some(serde_json::Value::Number(n)) => {
            let s = n.to_string();
            if !s.is_empty() && s != "0" {
                Some(s)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Desktop session login request parameter structure:
/// `{"language","client_time"(sec),"imei","computer_name","logged_uids","self_g":0,"qr_form":0}`.
fn pc_login_payload(ctx: &Context, ts_sec: i64) -> serde_json::Value {
    serde_json::json!({
        "language": ctx.language,
        "client_time": ts_sec,
        "imei": ctx.imei.clone().unwrap_or_default(),
        "computer_name": hostname(),
        "logged_uids": ctx.uid.clone().unwrap_or_default(),
        "self_g": 0,
        "qr_form": 0,
    })
}

/// Lab-only HTTP(S) proxy (e.g. `ZALO_LAB_PROXY=http://127.0.0.1:8080`).
/// Routes traffic through a local HTTPS proxy when configured via `ZaloCoreConfig`.
pub fn lab_proxy() -> Option<String> {
    ZaloCoreConfig::from_env().lab_proxy
}

fn qr_client_builder(cookie_store: bool, ua: &str) -> Result<reqwest::Client> {
    crate::ensure_tls_provider();
    let b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        // Zalo CDN occasionally closes HTTP/2 streams mid-poll -> force HTTP/1.1 for stability.
        .http1_only()
        .pool_max_idle_per_host(2)
        .pool_idle_timeout(std::time::Duration::from_secs(15))
        .redirect(zalo_auth_redirect_policy())
        .cookie_store(cookie_store)
        .user_agent(ua.to_string());
    crate::proxy::apply_proxy(b)?
        .build()
        .map_err(|e| ZaloApiError::Message(e.to_string()))
}

pub fn http_client() -> Result<reqwest::Client> {
    qr_client_builder(true, crate::context::PC_USER_AGENT)
}

/// Build an isolated HTTP client for a single QR login attempt with `cookie_store(false)`.
///
/// Cookies are managed strictly by a per-attempt [`WebQrCookieJar`] so stale cookies from a
/// previous login or expired QR cannot collide and trigger `getLoginInfo` error 102.
pub fn qr_http_client() -> Result<reqwest::Client> {
    qr_client_builder(false, crate::context::PC_USER_AGENT)
}

async fn send_with_jar(
    client: &reqwest::Client,
    url: &str,
    jar: &WebQrCookieJar,
) -> Result<reqwest::Response> {
    let mut req = client.get(url);
    let ck = jar.cookie_header();
    if !ck.is_empty() {
        req = req.header("cookie", ck);
    }
    let http = req
        .send()
        .await
        .map_err(|e| ZaloApiError::Http(e.without_url()))?;
    if is_trusted_zalo_auth_url(http.url()) {
        jar.absorb_cookies(http.headers());
    }
    Ok(http)
}

#[derive(Debug, Clone)]
pub struct QrBegin {
    /// `chk_wait_scan` URL (poll while waiting for the phone to scan).
    pub scan_url: String,
    /// `chk_wait_cfirm` URL (poll until the phone confirms).
    pub confirm_url: String,
    pub qr_image_b64: String,
    pub timeout_secs: i64,
    pub retry_secs: i64,
    pub imei: String,
}

/// Step 1: request a QR. Returns QR image (base64 PNG) + poll code.
pub async fn request_qr(
    client: &reqwest::Client,
    ctx: &mut Context,
    jar: &WebQrCookieJar,
) -> Result<QrBegin> {
    let imei = ctx
        .imei
        .clone()
        .ok_or_else(|| ZaloApiError::MissingParam("imei".into()))?;
    let ts_ms = millis();
    let payload = pc_login_payload(ctx, ts_ms / 1000);
    // Faithful encryptParam: per-request key (zcid from Date.now ms) + type/ver + precomputed signkey.
    ctx.first_launch_ms = Some(ts_ms);
    let enc = encrypt_params(ctx, &payload, "reqqr", true)?;
    let encrypt_key = enc
        .enk
        .clone()
        .ok_or_else(|| ZaloApiError::MissingParam("enk".into()))?;
    let p = enc.params;
    let url = make_url(ctx, REQQR_URL, &p, false)?;
    let http = send_with_jar(client, &url, jar).await?;
    let resp = read_bounded_auth_json(http, "reqqr http").await?;
    if resp.get("error_code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(ZaloApiError::Message(format!(
            "reqqr rejected: {}",
            redacted_error_summary(&resp)
        )));
    }
    let data_b64 = resp
        .get("data")
        .and_then(|d| d.as_str())
        .ok_or_else(|| ZaloApiError::Message("reqqr: missing data".into()))?;
    let inner: serde_json::Value =
        serde_json::from_slice(&aes_cbc_decrypt_request_key(&encrypt_key, data_b64)?)?;
    parse_qr_begin_from_inner(&inner, imei)
}

fn parse_qr_begin_from_inner(inner: &serde_json::Value, imei: String) -> Result<QrBegin> {
    if inner.get("error_code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(ZaloApiError::Message(format!(
            "reqqr inner error: {}",
            redacted_error_summary(inner)
        )));
    }
    let data = &inner["data"];
    let get = |k: &str| {
        data.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let scan_url = get("chk_wait_scan");
    let confirm_url = get("chk_wait_cfirm");
    if scan_url.is_empty() || confirm_url.is_empty() {
        return Err(ZaloApiError::Message(
            "reqqr: missing chk_wait_scan/chk_wait_cfirm".into(),
        ));
    }
    validate_auth_url(&scan_url, "reqqr chk_wait_scan")?;
    validate_auth_url(&confirm_url, "reqqr chk_wait_cfirm")?;
    let qr_image_b64 = get("base64_qr");
    if qr_image_b64.is_empty() {
        return Err(ZaloApiError::Message("reqqr: empty base64_qr".into()));
    }
    Ok(QrBegin {
        scan_url,
        confirm_url,
        qr_image_b64,
        timeout_secs: data
            .get("qr_timeout")
            .and_then(|n| n.as_i64())
            .unwrap_or(180),
        retry_secs: data.get("qr_retry").and_then(|n| n.as_i64()).unwrap_or(3),
        imei,
    })
}

#[derive(Debug, Clone)]
pub enum QrStatus {
    Waiting,
    Scanned {
        avatar: String,
        name: String,
    },
    Confirmed(serde_json::Value),
    Expired,
    /// Server signaled a rotated QR token (`ntk`) without a complete inline QR or session login token;
    /// caller should trigger a fresh QR session (`begin_qr`).
    NeedsRefresh,
    /// Server rotated a new code (with a new QR + poll URL): UI must re-render.
    NewQr {
        qr_image_b64: String,
        scan_url: String,
        confirm_url: String,
    },
}

fn data_has_ntk(data: &serde_json::Value) -> bool {
    data.get("ntk").is_some_and(|v| match v {
        serde_json::Value::String(s) => !s.trim().is_empty(),
        serde_json::Value::Number(_) | serde_json::Value::Bool(true) => true,
        _ => false,
    })
}

fn data_has_session_login_token(data: &serde_json::Value) -> bool {
    let has_session_token = ["zpw_kt", "dkey", "token"].iter().any(|k| {
        data.get(*k)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
    });
    let logged_in_flag = data
        .get("logged_in")
        .or_else(|| data.get("loggedIn"))
        .and_then(parse_sync_bool)
        .unwrap_or(false);
    has_session_token || logged_in_flag
}

fn data_has_confirmed_identity(data: &serde_json::Value) -> bool {
    if data_has_session_login_token(data) {
        return true;
    }
    // `ntk` indicates token rotation; `uid` alongside `ntk` without a session login token
    // is NOT a confirmed login and must trigger QR refresh instead.
    if data_has_ntk(data) {
        return false;
    }
    ["uid", "user_id", "userId", "zpw_uid"]
        .iter()
        .any(|k| json_uid_string(data.get(*k)).is_some())
}

fn classify_scan_response(resp: &serde_json::Value) -> QrStatus {
    let data = &resp["data"];
    if data_has_confirmed_identity(data) {
        return QrStatus::Confirmed(data.clone());
    }
    if let Some(nq) = extract_fresh_qr(resp) {
        return nq;
    }
    if data_has_ntk(data) {
        return QrStatus::NeedsRefresh;
    }
    let avatar = data
        .get("avatar")
        .or_else(|| data.get("avatar_url"))
        .and_then(|a| a.as_str())
        .map(str::trim)
        .unwrap_or("");
    let name = data
        .get("display_name")
        .or_else(|| data.get("displayName"))
        .or_else(|| data.get("name"))
        .and_then(|n| n.as_str())
        .map(str::trim)
        .unwrap_or("");
    if !avatar.is_empty() || !name.is_empty() {
        return QrStatus::Scanned {
            avatar: avatar.to_string(),
            name: name.to_string(),
        };
    }
    expired_or(resp)
}

fn classify_confirm_response(resp: &serde_json::Value) -> QrStatus {
    let data = &resp["data"];
    if data_has_confirmed_identity(data) {
        return QrStatus::Confirmed(data.clone());
    }
    if let Some(nq) = extract_fresh_qr(resp) {
        return nq;
    }
    if data_has_ntk(data) {
        return QrStatus::NeedsRefresh;
    }
    expired_or(resp)
}

/// Step 2a: poll the `chk_wait_scan` URL. Scanned when avatar/display_name present.
pub async fn poll_scan(
    client: &reqwest::Client,
    scan_url: &str,
    jar: &WebQrCookieJar,
) -> Result<QrStatus> {
    let resp = fetch_json_tolerant(client, scan_url, jar).await?;
    let Some(resp) = resp else {
        return Ok(QrStatus::Waiting);
    };
    Ok(classify_scan_response(&resp))
}

/// Step 2b: poll the `chk_wait_cfirm` URL. Confirmed when identity or session token appears.
pub async fn poll_confirm(
    client: &reqwest::Client,
    confirm_url: &str,
    jar: &WebQrCookieJar,
) -> Result<QrStatus> {
    let resp = fetch_json_tolerant(client, confirm_url, jar).await?;
    let Some(resp) = resp else {
        return Ok(QrStatus::Waiting);
    };
    Ok(classify_confirm_response(&resp))
}

/// Server sometimes returns a new QR directly in the poll response ("Please try the new QR").
fn extract_fresh_qr(resp: &serde_json::Value) -> Option<QrStatus> {
    let data = resp.get("data")?;
    let img = data
        .get("base64_qr")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .trim();
    let scan = data
        .get("chk_wait_scan")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .trim();
    if img.is_empty() {
        if data_has_ntk(data) {
            if !scan.is_empty() && validate_auth_url(scan, "fresh chk_wait_scan").is_err() {
                return None;
            }
            return Some(QrStatus::NeedsRefresh);
        }
        return None;
    }
    if scan.is_empty() || validate_auth_url(scan, "fresh chk_wait_scan").is_err() {
        return None;
    }
    let confirm = data
        .get("chk_wait_cfirm")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    let confirm_url = if confirm.is_empty() {
        String::new()
    } else if validate_auth_url(confirm, "fresh chk_wait_cfirm").is_ok() {
        confirm.to_string()
    } else {
        return None;
    };
    Some(QrStatus::NewQr {
        qr_image_b64: img.to_string(),
        scan_url: scan.to_string(),
        confirm_url,
    })
}

fn expired_or(resp: &serde_json::Value) -> QrStatus {
    let err_code = resp.get("error_code").and_then(|c| c.as_i64()).unwrap_or(0);
    let msg = resp
        .get("error_message")
        .and_then(|m| m.as_str())
        .unwrap_or("")
        .to_lowercase();
    if msg.contains("expir")
        || msg.contains("timeout")
        || msg.contains("hết hạn")
        || msg.contains("het han")
        || msg.contains("reject")
        || msg.contains("cancel")
        || msg.contains("từ chối")
        || msg.contains("tu choi")
        || msg.contains("đã huỷ")
        || msg.contains("đã hủy")
        || msg.contains("invalid")
        || msg.contains("không hợp lệ")
        || (err_code != 0
            && err_code != 8
            && !msg.is_empty()
            && !msg.contains("wait")
            && !msg.contains("chờ"))
    {
        QrStatus::Expired
    } else {
        QrStatus::Waiting
    }
}

/// Safely summarizes non-secret keys of the QR poll response (never prints `dkey`/`zpw_kt`/`token`).
fn safe_poll_summary(v: &serde_json::Value) -> String {
    let err = v
        .get("error_message")
        .and_then(|x| x.as_str())
        .unwrap_or("");
    let keys: Vec<String> = v
        .get("data")
        .and_then(|d| d.as_object())
        .map(|o| {
            o.iter()
                .map(|(k, val)| {
                    let low = k.to_ascii_lowercase();
                    let sensitive = low.contains("key")
                        || low.contains("kt")
                        || low.contains("token")
                        || low.contains("secret")
                        || low.contains("cookie")
                        || low.contains("base64")
                        || low.contains("chk_wait");
                    if sensitive {
                        format!("{k}:<redacted>")
                    } else if val.is_boolean() || val.is_number() {
                        format!("{k}={val}")
                    } else if let Some(s) = val.as_str() {
                        format!("{k}:str({}B)", s.len())
                    } else {
                        k.clone()
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    format!("err={err:?} keys=[{}]", keys.join(","))
}

/// GET a poll URL; empty/non-JSON bodies mean "keep waiting", 5xx is a real error.
async fn fetch_json_tolerant(
    client: &reqwest::Client,
    url: &str,
    jar: &WebQrCookieJar,
) -> Result<Option<serde_json::Value>> {
    let validated_url = validate_auth_url(url, "qr poll")?;
    // Long-poll + cookie bridging: cookies issued by reqqr on wpa.chat.zalo.me
    // must be sent explicitly to qr.id.zalo.me, otherwise the server rejects the QR as invalid.
    let cookies = jar.cookie_header();
    let http = client
        .get(validated_url)
        .timeout(std::time::Duration::from_secs(60))
        .header("cookie", cookies)
        .send()
        .await
        .map_err(|e| {
            let e = e.without_url();
            eprintln!("[qr] send err: {e}");
            ZaloApiError::Http(e)
        })?;
    if is_trusted_zalo_auth_url(http.url()) {
        jar.absorb_cookies(http.headers());
    }
    let status = http.status();
    let bytes = read_bounded_bytes(http, MAX_AUTH_RESPONSE_BYTES, "qr poll").await?;
    let raw = String::from_utf8_lossy(&bytes);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        eprintln!("[qr] poll {status} 0B");
        return Ok(None);
    }
    match serde_json::from_str::<serde_json::Value>(trimmed) {
        Ok(v) => {
            eprintln!(
                "[qr] poll {status} {}B {}",
                trimmed.len(),
                safe_poll_summary(&v)
            );
            Ok(Some(v))
        }
        Err(_) => {
            eprintln!("[qr] poll {status} non-json {}B", trimmed.len());
            let low = trimmed.to_lowercase();
            if low.contains("expir") || low.contains("timeout") {
                return Ok(Some(serde_json::json!({"error_message": "expired"})));
            }
            if status.as_u16() >= 500 {
                return Err(ZaloApiError::Message(format!(
                    "qr poll {status}: non-json {}B",
                    trimmed.len()
                )));
            }
            Ok(None)
        }
    }
}

#[derive(Debug, Clone)]
pub struct LoggedSession {
    pub uid: String,
    pub secret_key: String,
    pub imei: String,
    pub zpw_ws: Vec<String>,
    pub service_map: serde_json::Value,
    pub raw_login_info: serde_json::Value,
    pub refresh_token: Option<String>,
    pub session_end_ts: Option<i64>,
}

/// Step 3: after QR confirmed — `getServerInfo` (unsigned then signed) + `getLoginInfo`.
pub async fn complete_login(
    client: &reqwest::Client,
    ctx: &mut Context,
    jar: &WebQrCookieJar,
) -> Result<LoggedSession> {
    eprintln!("[login] 3a getServerInfo unsigned");
    let mut p = BTreeMap::new();
    p.insert("imei".into(), ctx.imei.clone().unwrap_or_default());
    p.insert("type".into(), ctx.api_type.to_string());
    p.insert("client_version".into(), ctx.api_version.to_string());
    p.insert("computer_name".into(), hostname());
    let u1 = make_url(ctx, GET_SERVER_INFO_URL, &p, false)?;
    let http1 = send_with_jar(client, &u1, jar).await?;
    let _srv1 = read_bounded_auth_json(http1, "getServerInfo(1)").await?;
    eprintln!("[login] 3b getServerInfo signed");
    let sign = crate::auth::login::server_signkey_for(ctx, &hostname());
    let mut p2 = p.clone();
    p2.insert("signkey".into(), sign);
    let u2 = make_url(ctx, GET_SERVER_INFO_URL, &p2, false)?;
    let http2 = send_with_jar(client, &u2, jar).await?;
    let _srv2 = read_bounded_auth_json(http2, "getServerInfo(2)").await?;
    eprintln!("[login] 3c getLoginInfo");
    let imei = ctx.imei.clone().unwrap_or_default();
    let payload = pc_login_payload(ctx, millis() / 1000);
    ctx.first_launch_ms = Some(millis());
    let enc = encrypt_params(ctx, &payload, "getlogininfo", true)?;
    let encrypt_key = enc
        .enk
        .clone()
        .ok_or_else(|| ZaloApiError::MissingParam("enk".into()))?;
    let url = make_url(ctx, GET_LOGIN_INFO_URL, &enc.params, false)?;
    let http3 = send_with_jar(client, &url, jar).await?;
    let resp = read_bounded_auth_json(http3, "getLoginInfo http").await?;
    if resp.get("error_code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(ZaloApiError::Message(format!(
            "getLoginInfo rejected: {}",
            redacted_error_summary(&resp)
        )));
    }
    let data_b64 = resp
        .get("data")
        .and_then(|d| d.as_str())
        .ok_or_else(|| ZaloApiError::Message("getLoginInfo: missing data".into()))?;
    let inner: serde_json::Value =
        serde_json::from_slice(&aes_cbc_decrypt_request_key(&encrypt_key, data_b64)?)?;
    if inner.get("error_code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(ZaloApiError::Message(format!(
            "getLoginInfo inner: {}",
            redacted_error_summary(&inner)
        )));
    }
    eprintln!(
        "[login] getLoginInfo ok, inner keys={}",
        inner["data"].as_object().map(|o| o.len()).unwrap_or(0)
    );
    let info = inner["data"].clone();
    let uid = json_uid_string(info.get("uid")).unwrap_or_default();
    let secret_key = info
        .get("zpw_enk")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    if uid.is_empty() || secret_key.is_empty() {
        return Err(ZaloApiError::Message(
            "getLoginInfo: missing uid/zpw_enk".into(),
        ));
    }
    ctx.uid = Some(uid.clone());
    ctx.secret_key = Some(secret_key.clone());
    let zpw_ws = info
        .get("zpw_ws")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(|x| x.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let refresh_token = crate::auth::renew::extract_refresh_token(&info);
    let session_end_ts = crate::auth::renew::extract_session_end_ts(&info);
    Ok(LoggedSession {
        uid,
        secret_key,
        imei,
        zpw_ws,
        service_map: info
            .get("zpw_service_map_v3")
            .cloned()
            .unwrap_or(serde_json::Value::Null),
        raw_login_info: info,
        refresh_token,
        session_end_ts,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn detect_mobile_sync_reads_confirm_and_login_flags() {
        let intent = detect_mobile_sync_intent(
            &json!({"is_pcweb": 1, "is_sync": 1, "tempKey": "tk-abc"}),
            &json!({}),
        );
        assert_eq!(intent.enabled, Some(true));
        assert_eq!(intent.temp_key.as_deref(), Some("tk-abc"));
        assert_eq!(intent.source_key.as_deref(), Some("is_sync"));

        let disabled = detect_mobile_sync_intent(&json!({"isSyncMsg": false}), &json!({}));
        assert_eq!(disabled.enabled, Some(false));

        let from_login = detect_mobile_sync_intent(
            &json!({"is_pcweb": 1}),
            &json!({"ext_info": {"allow_sync": "1"}}),
        );
        assert_eq!(from_login.enabled, Some(true));
        assert_eq!(from_login.source_key.as_deref(), Some("allow_sync"));

        let unknown = detect_mobile_sync_intent(&json!({"is_pcweb": 1}), &json!({}));
        assert_eq!(unknown.enabled, None);
    }

    #[test]
    fn detect_mobile_sync_reads_need_sync_msg_and_dkey_fallback() {
        // Shape matching Zalo's live `chk_wait_cfirm` payload.
        let intent = detect_mobile_sync_intent(
            &json!({
                "is_pcweb": 1,
                "uid": "123456",
                "dkey": "dkey-live-token",
                "needSyncMsg": true,
            }),
            &json!({}),
        );
        assert_eq!(intent.enabled, Some(true));
        assert_eq!(intent.source_key.as_deref(), Some("needSyncMsg"));
        assert_eq!(intent.temp_key.as_deref(), Some("dkey-live-token"));

        let disabled = detect_mobile_sync_intent(
            &json!({
                "is_pcweb": 1,
                "dkey": "dkey-live-token",
                "needSyncMsg": false,
            }),
            &json!({}),
        );
        assert_eq!(disabled.enabled, Some(false));
        assert_eq!(disabled.source_key.as_deref(), Some("needSyncMsg"));

        // Explicit `tempKey` always takes precedence over `dkey`.
        let prefer_temp = detect_mobile_sync_intent(
            &json!({"need_sync_msg": 1, "dkey": "dkey-fallback"}),
            &json!({"tempKey": "explicit-tk"}),
        );
        assert_eq!(prefer_temp.enabled, Some(true));
        assert_eq!(prefer_temp.source_key.as_deref(), Some("need_sync_msg"));
        assert_eq!(prefer_temp.temp_key.as_deref(), Some("explicit-tk"));

        // Empty / whitespace-only `dkey` is rejected.
        let blank_dkey =
            detect_mobile_sync_intent(&json!({"needSyncMsg": true, "dkey": "   "}), &json!({}));
        assert_eq!(blank_dkey.temp_key, None);
    }

    #[test]
    fn safe_poll_summary_redacts_keys_and_tokens() {
        let s = safe_poll_summary(&json!({
            "error_message": "",
            "data": {"is_pcweb": 1, "dkey": "SECRET_DKEY", "zpw_kt": "SECRET_KT", "is_sync": 1}
        }));
        assert!(!s.contains("SECRET_DKEY"));
        assert!(!s.contains("SECRET_KT"));
        assert!(s.contains("dkey:<redacted>"));
        assert!(s.contains("zpw_kt:<redacted>"));
        assert!(s.contains("is_sync=1"));
    }

    #[test]
    fn qr_uid_and_expired_helpers_cover_numeric_uid_and_vi_messages() {
        assert_eq!(
            json_uid_string(Some(&json!("123456"))),
            Some("123456".into())
        );
        assert_eq!(
            json_uid_string(Some(&json!(987654321u64))),
            Some("987654321".into())
        );
        assert_eq!(json_uid_string(Some(&json!("0"))), None);
        assert_eq!(json_uid_string(Some(&json!(0))), None);

        assert!(matches!(
            expired_or(&json!({"error_code": -1, "error_message": "Mã QR đã hết hạn"})),
            QrStatus::Expired
        ));
        assert!(matches!(
            expired_or(&json!({"error_code": -2, "error_message": "Người dùng đã từ chối"})),
            QrStatus::Expired
        ));
        assert!(matches!(
            expired_or(&json!({"error_code": 8, "error_message": "waiting"})),
            QrStatus::Waiting
        ));
    }

    #[test]
    fn qr_scan_and_confirm_accept_ios_payload_variants() {
        assert!(matches!(
            classify_scan_response(&json!({
                "error_code": 0,
                "data": {"avatar_url": "https://cdn.example/a.jpg", "displayName": "Minh"}
            })),
            QrStatus::Scanned { ref name, .. } if name == "Minh"
        ));
        assert!(matches!(
            classify_confirm_response(&json!({
                "error_code": 0,
                "data": {"userId": "88990011"}
            })),
            QrStatus::Confirmed(_)
        ));
        assert!(matches!(
            classify_confirm_response(&json!({
                "error_code": 0,
                "data": {"dkey": "opaque-token", "logged_in": true}
            })),
            QrStatus::Confirmed(_)
        ));
    }

    #[tokio::test]
    async fn poll_and_fresh_qr_reject_untrusted_or_http_urls() {
        for (scan, confirm) in [
            ("http://qr.id.zalo.me/scan", "https://qr.id.zalo.me/cfirm"),
            (
                "https://evil.example.com/scan",
                "https://qr.id.zalo.me/cfirm",
            ),
            (
                "https://qr.id.zalo.me/scan",
                "https://user@qr.id.zalo.me/cfirm",
            ),
        ] {
            let p = json!({"data": {"base64_qr": "AAAA", "chk_wait_scan": scan, "chk_wait_cfirm": confirm}});
            assert!(extract_fresh_qr(&p).is_none());
        }
        let valid = json!({"data": {"base64_qr": "AAAA", "chk_wait_scan": "https://qr.id.zalo.me/scan", "chk_wait_cfirm": "https://qr.id.zalo.me/cfirm"}});
        assert!(extract_fresh_qr(&valid).is_some());

        let client = qr_http_client().unwrap();
        let jar = WebQrCookieJar::new();
        jar.seed_cookie_string("zpsid=secret");
        assert!(
            poll_scan(&client, "http://127.0.0.1:9999/poll", &jar)
                .await
                .is_err()
        );
        assert!(
            poll_confirm(&client, "https://evil.example/poll", &jar)
                .await
                .is_err()
        );
    }

    #[test]
    fn ntk_with_uid_without_session_token_or_qr_requires_refresh_not_confirm() {
        // Case 1: ntk + uid without session token -> NeedsRefresh (never false Confirmed)
        let scan_ntk_uid =
            json!({"error_code": 0, "data": {"uid": "88990011", "ntk": "rotated-token-123"}});
        assert!(matches!(
            classify_scan_response(&scan_ntk_uid),
            QrStatus::NeedsRefresh
        ));
        assert!(matches!(
            classify_confirm_response(&scan_ntk_uid),
            QrStatus::NeedsRefresh
        ));

        // Case 2: ntk + uid + empty base64_qr -> NeedsRefresh
        let empty_qr_ntk = json!({
            "error_code": 0,
            "data": {"uid": "88990011", "ntk": "rotated-token-456", "base64_qr": "", "chk_wait_scan": "https://qr.id.zalo.me/scan"}
        });
        assert!(matches!(
            extract_fresh_qr(&empty_qr_ntk),
            Some(QrStatus::NeedsRefresh)
        ));
        assert!(matches!(
            classify_scan_response(&empty_qr_ntk),
            QrStatus::NeedsRefresh
        ));

        // Case 3: ntk + uid WITH valid session token (zpw_kt) -> Confirmed
        let confirmed = json!({"error_code": 0, "data": {"uid": "88990011", "ntk": "rotated-token-789", "zpw_kt": "valid-session-kt"}});
        assert!(matches!(
            classify_confirm_response(&confirmed),
            QrStatus::Confirmed(_)
        ));
    }

    #[test]
    fn request_qr_rejects_empty_base64_qr() {
        for base64_qr in [json!(""), json!("   "), serde_json::Value::Null] {
            let inner = json!({
                "error_code": 0,
                "data": {
                    "chk_wait_scan": "https://qr.id.zalo.me/scan",
                    "chk_wait_cfirm": "https://qr.id.zalo.me/cfirm",
                    "base64_qr": base64_qr,
                }
            });
            let err = parse_qr_begin_from_inner(&inner, "imei-test".into())
                .expect_err("empty base64_qr must be rejected");
            assert!(
                err.to_string().contains("base64_qr"),
                "unexpected error: {err}"
            );
        }

        let valid = json!({
            "error_code": 0,
            "data": {
                "chk_wait_scan": "https://qr.id.zalo.me/scan",
                "chk_wait_cfirm": "https://qr.id.zalo.me/cfirm",
                "base64_qr": "iVBORw0KGgo=",
            }
        });
        let qr = parse_qr_begin_from_inner(&valid, "imei-test".into()).expect("valid qr");
        assert_eq!(qr.qr_image_b64, "iVBORw0KGgo=");
    }

    #[test]
    fn ntk_with_uid_and_logged_in_false_requires_refresh() {
        let payload = json!({
            "error_code": 0,
            "data": {
                "uid": "88990011",
                "ntk": "rotated-token-false",
                "logged_in": false,
            }
        });
        assert!(matches!(
            classify_scan_response(&payload),
            QrStatus::NeedsRefresh
        ));
        assert!(matches!(
            classify_confirm_response(&payload),
            QrStatus::NeedsRefresh
        ));
    }

    #[test]
    fn ntk_with_empty_qr_and_untrusted_scan_url_refreshes_without_adopting_url() {
        let payload = json!({
            "error_code": 0,
            "data": {
                "ntk": "rotated-token-untrusted",
                "base64_qr": "",
                "chk_wait_scan": "https://evil.example.com/scan",
                "chk_wait_cfirm": "https://evil.example.com/cfirm",
            }
        });
        // Untrusted scan URL must never be accepted by extract_fresh_qr.
        assert!(extract_fresh_qr(&payload).is_none());
        // Classification still safely signals NeedsRefresh without adopting any untrusted URL.
        assert!(matches!(
            classify_scan_response(&payload),
            QrStatus::NeedsRefresh
        ));
        assert!(matches!(
            classify_confirm_response(&payload),
            QrStatus::NeedsRefresh
        ));
    }
}
