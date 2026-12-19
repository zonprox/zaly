//! QR code login flow via the web auth portal (`id.zalo.me`).
//! Once confirmed on mobile, session cookies are used to call
//! `chat.zalo.me`, followed by `getLoginInfo` (web type 30/ver 685) to retrieve `zpw_enk`.

use crate::auth::qr::{HttpClient, MAX_AUTH_RESPONSE_BYTES};
use crate::context::Context;
use crate::error::{Result, ZaloApiError};
use crate::http::client::read_bounded_bytes;
use crate::http::endpoints::{is_trusted_zalo_auth_url, zalo_auth_redirect_policy};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

fn has_header_ctl(s: &str) -> bool {
    s.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0)
}

/// Instance-owned cookie jar for `id.zalo.me` -> `chat.zalo.me` / `qr.id.zalo.me` bridging.
///
/// Reqwest's built-in cookie jar is host-only scoped and does not bridge across these domains.
#[derive(Debug, Default, Clone)]
pub struct WebQrCookieJar {
    inner: Arc<Mutex<HashMap<String, String>>>,
}

impl WebQrCookieJar {
    /// Create an empty cookie jar scoped to one session or login attempt.
    pub fn new() -> Self {
        Self::default()
    }

    /// Absorb `Set-Cookie` headers from an HTTP response into this jar.
    pub fn absorb_cookies(&self, headers: &reqwest::header::HeaderMap) {
        let mut j = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for v in headers
            .get_all("set-cookie")
            .iter()
            .filter_map(|v| v.to_str().ok())
        {
            let first = v.split(';').next().unwrap_or("");
            if let Some((k, val)) = first.split_once('=') {
                let k = k.trim();
                let val = val.trim();
                if has_header_ctl(k) || has_header_ctl(val) {
                    continue;
                }
                if k.is_empty() || val.is_empty() || val.eq_ignore_ascii_case("EXPIRED") {
                    j.remove(k);
                } else {
                    j.insert(k.to_string(), val.to_string());
                }
            }
        }
    }

    /// Load cookies from a JSON export file (for lab/test use).
    pub fn seed_cookies_from_json_file(&self, path: &str) -> Result<usize> {
        let txt = std::fs::read_to_string(path)
            .map_err(|e| ZaloApiError::Message(format!("read cookies: {e}")))?;
        let arr: Vec<serde_json::Value> = serde_json::from_str(&txt)
            .map_err(|e| ZaloApiError::Message(format!("cookies json: {e}")))?;
        let mut j = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = 0;
        for c in arr {
            if let (Some(k), Some(v)) = (
                c.get("name").and_then(|x| x.as_str()),
                c.get("value").and_then(|x| x.as_str()),
            ) && !k.is_empty()
                && !v.is_empty()
                && !has_header_ctl(k)
                && !has_header_ctl(v)
            {
                j.insert(k.to_string(), v.to_string());
                n += 1;
            }
        }
        Ok(n)
    }

    /// Load cookies from an `"a=b; c=d"` header string (saved after login).
    pub fn seed_cookie_string(&self, header: &str) {
        let mut j = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        for part in header.split(';') {
            let part = part.trim();
            if let Some((k, v)) = part.split_once('=')
                && !k.is_empty()
                && !v.is_empty()
                && !v.eq_ignore_ascii_case("EXPIRED")
                && !has_header_ctl(k)
                && !has_header_ctl(v)
            {
                j.insert(k.to_string(), v.to_string());
            }
        }
    }

    /// Clear all cookies from this jar on logout or account switch.
    pub fn clear_cookies(&self) {
        let mut j = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        j.clear();
    }

    /// Format stored cookies as a `Cookie` header string.
    pub fn cookie_header(&self) -> String {
        let j = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        j.iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Return stored cookie names (redacting secret values).
    pub fn cookie_names(&self) -> Vec<String> {
        let j = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        j.keys().cloned().collect()
    }
}

/// Self-contained WebQR client + instance-owned cookie jar.
#[derive(Debug, Clone)]
pub struct WebQrSession {
    client: HttpClient,
    jar: WebQrCookieJar,
}

impl WebQrSession {
    /// Construct a new WebQR session with a fresh HTTP client and cookie jar.
    pub fn new() -> Result<Self> {
        Ok(Self {
            client: plain_client(WEB_UA)?,
            jar: WebQrCookieJar::new(),
        })
    }

    /// Construct a WebQR session reusing an existing HTTP client and a fresh cookie jar.
    pub fn with_client(client: HttpClient) -> Self {
        Self {
            client,
            jar: WebQrCookieJar::new(),
        }
    }

    pub fn client(&self) -> &HttpClient {
        &self.client
    }

    pub fn jar(&self) -> &WebQrCookieJar {
        &self.jar
    }

    pub async fn request_qr(&self) -> Result<WebQr> {
        request_qr(&self.client, &self.jar).await
    }

    pub async fn poll_scan(&self, qr: &WebQr) -> Result<WebQrStatus> {
        poll_scan(&self.client, &self.jar, qr).await
    }

    pub async fn poll_confirm(&self, qr: &WebQr) -> Result<WebQrStatus> {
        poll_confirm(&self.client, &self.jar, qr).await
    }

    pub async fn fetch_user(&self) -> Result<(String, String)> {
        fetch_user(&self.client, &self.jar).await
    }

    pub async fn get_login_info(&self, ctx: &Context) -> Result<(String, String)> {
        get_login_info(&self.client, &self.jar, ctx).await
    }
}

/// Extracts only cookie names from `set-cookie` headers (never exposes secret values).
fn extract_cookie_names(headers: &reqwest::header::HeaderMap) -> Vec<String> {
    headers
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|v| v.split('=').next().map(str::trim))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// Safely truncates strings on UTF-8 char boundaries (never panics on multi-byte characters).
#[cfg(test)]
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn url_host_path(u: &url::Url) -> String {
    format!("{}{}", u.host_str().unwrap_or(""), u.path())
}

fn url_path_label(raw: &str) -> String {
    url::Url::parse(raw)
        .map(|u| url_host_path(&u))
        .unwrap_or_else(|_| raw.split('?').next().unwrap_or(raw).to_string())
}

fn redacted_webqr_summary(v: &Value) -> String {
    let code = v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1);
    let keys: Vec<String> = v
        .get("data")
        .and_then(|d| d.as_object())
        .map(|o| {
            o.iter()
                .map(|(k, val)| {
                    let low = k.to_ascii_lowercase();
                    let sensitive = low.contains("key")
                        || low.contains("token")
                        || low.contains("secret")
                        || low.contains("cookie")
                        || low.contains("code")
                        || low.contains("name")
                        || low.contains("avatar");
                    if sensitive {
                        format!("{k}:<redacted>")
                    } else if val.is_boolean() || val.is_number() {
                        format!("{k}={val}")
                    } else {
                        k.clone()
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    format!("err={code} keys=[{}]", keys.join(","))
}

/// Cookie-store-free client: used for `getLoginInfo` (official client sends no Cookie;
/// unrelated/stale session cookies cause the server to return 102).
pub fn plain_client(ua: &str) -> Result<HttpClient> {
    crate::ensure_tls_provider();
    let b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .http1_only()
        .redirect(zalo_auth_redirect_policy())
        .user_agent(ua.to_string());
    crate::proxy::apply_proxy(b)?
        .build()
        .map_err(|e| ZaloApiError::Message(e.to_string()))
}

/// Client with a cookie jar preloaded from CDP export (proper domain).
/// Avoids duplicate Cookie headers: uses reqwest's jar instead of manual headers.
pub fn jarred_client(path: &str, ua: &str) -> Result<HttpClient> {
    use reqwest::cookie::Jar;
    use std::sync::Arc;
    let txt = std::fs::read_to_string(path)
        .map_err(|e| ZaloApiError::Message(format!("read cookies: {e}")))?;
    let arr: Vec<serde_json::Value> = serde_json::from_str(&txt)
        .map_err(|e| ZaloApiError::Message(format!("cookies json: {e}")))?;
    let jar = Jar::default();
    for c in arr {
        let (Some(domain), Some(name), Some(value)) = (
            c.get("domain").and_then(|x| x.as_str()),
            c.get("name").and_then(|x| x.as_str()),
            c.get("value").and_then(|x| x.as_str()),
        ) else {
            continue;
        };
        if value.is_empty() || value.eq_ignore_ascii_case("EXPIRED") {
            continue;
        }
        let host = domain.trim_start_matches('.');
        let url = format!("https://{host}/")
            .parse()
            .map_err(|e| ZaloApiError::Message(format!("cookie url: {e}")))?;
        // Preserve root Domain (with leading dot) so cookies apply to subdomains (wpa.chat.zalo.me...).
        jar.add_cookie_str(&format!("{name}={value}; Domain={domain}"), &url);
    }
    eprintln!("[webqr] jarred_client ready");
    crate::ensure_tls_provider();
    let b = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .http1_only()
        .redirect(zalo_auth_redirect_policy())
        .cookie_provider(Arc::new(jar))
        .user_agent(ua.to_string());
    crate::proxy::apply_proxy(b)?
        .build()
        .map_err(|e| ZaloApiError::Message(e.to_string()))
}

pub const ACCOUNT_PAGE: &str = "https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F";
const CONTINUE: &str = "https://chat.zalo.me/";
const FORM: &str = "application/x-www-form-urlencoded";

/// Default User-Agent string for QR auth sessions.
pub const WEB_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:133.0) Gecko/20100101 Firefox/133.0";

fn web_headers() -> Vec<(&'static str, &'static str)> {
    vec![
        ("accept", "*/*"),
        ("accept-language", "vi-VN,vi;q=0.9,en-US;q=0.6,en;q=0.5"),
        (
            "referer",
            "https://id.zalo.me/account?continue=https%3A%2F%2Fchat.zalo.me%2F",
        ),
        ("origin", "https://id.zalo.me"),
    ]
}

async fn post_form(
    client: &HttpClient,
    jar: &WebQrCookieJar,
    url: &str,
    form: &[(&str, &str)],
) -> Result<Value> {
    let parsed =
        url::Url::parse(url).map_err(|e| ZaloApiError::Message(format!("webqr bad url: {e}")))?;
    if !is_trusted_zalo_auth_url(&parsed) {
        return Err(ZaloApiError::Message(
            "webqr: blocked untrusted or non-HTTPS URL".into(),
        ));
    }
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", k, urlencode(v)))
        .collect::<Vec<_>>()
        .join("&");
    // waiting-scan/waiting-confirm are long-polls: server holds the request until status changes.
    let mut req = client
        .post(parsed)
        .timeout(std::time::Duration::from_secs(35))
        .header("content-type", FORM)
        .body(body);
    for (k, v) in web_headers() {
        req = req.header(k, v);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| ZaloApiError::Http(e.without_url()))?;
    let status = resp.status();
    if is_trusted_zalo_auth_url(resp.url()) {
        jar.absorb_cookies(resp.headers());
    }
    let cookie_names = extract_cookie_names(resp.headers());
    let path_label = url_path_label(url);
    if !cookie_names.is_empty() {
        eprintln!("[webqr] set-cookie {path_label} -> names={cookie_names:?}");
    }
    let bytes = read_bounded_bytes(resp, MAX_AUTH_RESPONSE_BYTES, &path_label).await?;
    serde_json::from_slice(&bytes).map_err(|_| {
        ZaloApiError::Message(format!(
            "{path_label} -> {status}: non-json {}B",
            bytes.len()
        ))
    })
}

/// Tolerant long-poll: timeout/dropped connection = "no status yet" (None), not an error.
async fn poll_form(
    client: &HttpClient,
    jar: &WebQrCookieJar,
    url: &str,
    form: &[(&str, &str)],
) -> Option<Value> {
    let path_label = url_path_label(url);
    match post_form(client, jar, url, form).await {
        Ok(v) => {
            eprintln!("[webqr] {path_label} -> {}", redacted_webqr_summary(&v));
            Some(v)
        }
        Err(e) => {
            eprintln!("[webqr] poll {path_label} -> {e}");
            None
        }
    }
}

fn urlencode(s: &str) -> String {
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

/// GET account page and extract `main-<ver>.js` version.
pub async fn load_version(client: &HttpClient) -> Result<String> {
    let resp = client
        .get(ACCOUNT_PAGE)
        .header("accept", "text/html,application/xhtml+xml")
        .header("referer", "https://chat.zalo.me/")
        .send()
        .await
        .map_err(|e| ZaloApiError::Http(e.without_url()))?;
    let bytes = read_bounded_bytes(resp, MAX_AUTH_RESPONSE_BYTES, "webqr account").await?;
    let html = String::from_utf8_lossy(&bytes);
    let needle = "stc-zlogin.zdn.vn/main-";
    let mut from = 0;
    while let Some(pos) = html[from..].find(needle) {
        let start = from + pos + needle.len();
        let rest = &html[start..];
        let mut digits: String = rest
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let after = &rest[digits.len()..];
        if digits.ends_with('.') {
            digits.pop();
        }
        if !digits.is_empty() && after.starts_with("js") {
            return Ok(digits);
        }
        from = start;
    }
    Err(ZaloApiError::Message(
        "login page: main-*.js version not found".into(),
    ))
}

#[derive(Debug, Clone)]
pub struct WebQr {
    pub version: String,
    pub code: String,
    /// base64 PNG (without `data:` prefix)
    pub image_b64: String,
}

/// Initialize QR session: `logininfo` -> `verify-client` -> `generate`.
pub async fn request_qr(client: &HttpClient, jar: &WebQrCookieJar) -> Result<WebQr> {
    let version = load_version(client).await?;
    let _ = post_form(
        client,
        jar,
        "https://id.zalo.me/account/logininfo",
        &[("continue", "https://zalo.me/pc"), ("v", &version)],
    )
    .await?;
    let _ = post_form(
        client,
        jar,
        "https://id.zalo.me/account/verify-client",
        &[
            ("type", "device"),
            ("continue", "https://zalo.me/pc"),
            ("v", &version),
        ],
    )
    .await?;
    let gen_resp = post_form(
        client,
        jar,
        "https://id.zalo.me/account/authen/qr/generate",
        &[("continue", "https://zalo.me/pc"), ("v", &version)],
    )
    .await?;
    let data = gen_resp.get("data").ok_or_else(|| {
        ZaloApiError::Message(format!(
            "qr generate: {}",
            redacted_webqr_summary(&gen_resp)
        ))
    })?;
    let code = data
        .get("code")
        .and_then(|c| c.as_str())
        .ok_or_else(|| ZaloApiError::Message("qr generate: no code".into()))?
        .to_string();
    let image = data
        .get("image")
        .and_then(|i| i.as_str())
        .ok_or_else(|| ZaloApiError::Message("qr generate: no image".into()))?;
    let image_b64 = image
        .strip_prefix("data:image/png;base64,")
        .unwrap_or(image)
        .to_string();
    Ok(WebQr {
        version,
        code,
        image_b64,
    })
}

#[derive(Debug, Clone)]
pub enum WebQrStatus {
    Waiting,
    Scanned { avatar: String, name: String },
    Confirmed,
    Declined,
    Expired,
}

/// POST waiting-scan: `error_code == 8` means nothing yet, keep polling.
pub async fn poll_scan(
    client: &HttpClient,
    jar: &WebQrCookieJar,
    qr: &WebQr,
) -> Result<WebQrStatus> {
    let Some(v) = poll_form(
        client,
        jar,
        "https://id.zalo.me/account/authen/qr/waiting-scan",
        &[
            ("code", &qr.code),
            ("continue", CONTINUE),
            ("v", &qr.version),
        ],
    )
    .await
    else {
        return Ok(WebQrStatus::Waiting);
    };
    let ec = v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1);
    if ec == 8 {
        return Ok(WebQrStatus::Waiting);
    }
    if ec != 0 {
        let msg = v
            .get("error_message")
            .and_then(|m| m.as_str())
            .unwrap_or("");
        let low = msg.to_lowercase();
        if low.contains("expir") || low.contains("hết hạn") {
            return Ok(WebQrStatus::Expired);
        }
        return Ok(WebQrStatus::Waiting);
    }
    let data = v.get("data").cloned().unwrap_or(Value::Null);
    Ok(WebQrStatus::Scanned {
        avatar: data
            .get("avatar")
            .and_then(|a| a.as_str())
            .unwrap_or("")
            .to_string(),
        name: data
            .get("display_name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// POST waiting-confirm: 0 = done, -13 = user declined.
pub async fn poll_confirm(
    client: &HttpClient,
    jar: &WebQrCookieJar,
    qr: &WebQr,
) -> Result<WebQrStatus> {
    let Some(v) = poll_form(
        client,
        jar,
        "https://id.zalo.me/account/authen/qr/waiting-confirm",
        &[
            ("code", &qr.code),
            ("gToken", ""),
            ("gAction", "CONFIRM_QR"),
            ("continue", CONTINUE),
            ("v", &qr.version),
        ],
    )
    .await
    else {
        return Ok(WebQrStatus::Waiting);
    };
    match v.get("error_code").and_then(|c| c.as_i64()).unwrap_or(-1) {
        0 => Ok(WebQrStatus::Confirmed),
        8 => Ok(WebQrStatus::Waiting),
        -13 => Ok(WebQrStatus::Declined),
        _ => Ok(WebQrStatus::Waiting),
    }
}

/// `checksession` + `jr/userinfo` to verify cookie validity.
pub async fn fetch_user(client: &HttpClient, jar: &WebQrCookieJar) -> Result<(String, String)> {
    let cookies = jar.cookie_header();
    let names = jar.cookie_names();
    eprintln!("[webqr] manual cookies: {} names={names:?}", cookies.len());
    let probe = client
        .get("https://chat.zalo.me/")
        .header("cookie", &cookies)
        .send()
        .await;
    if let Ok(r) = probe {
        eprintln!(
            "[webqr] chat probe status={} final={}",
            r.status(),
            url_host_path(r.url())
        );
    }
    let cs = client
        .get("https://id.zalo.me/account/checksession?continue=https%3A%2F%2Fchat.zalo.me%2Findex.html")
        .header("accept", "text/html,application/xhtml+xml")
        .header("referer", ACCOUNT_PAGE)
        .send()
        .await
        .map_err(|e| ZaloApiError::Http(e.without_url()))?;
    if is_trusted_zalo_auth_url(cs.url()) {
        jar.absorb_cookies(cs.headers());
    }
    eprintln!(
        "[webqr] checksession status={} final={}",
        cs.status(),
        url_host_path(cs.url())
    );
    let cookie_names: Vec<String> = client
        .get("https://chat.zalo.me/")
        .header("accept", "text/html")
        .send()
        .await
        .map(|r| extract_cookie_names(r.headers()))
        .unwrap_or_default();
    eprintln!("[webqr] chat set-cookie names={cookie_names:?}");
    let resp = client
        .get("https://jr.chat.zalo.me/jr/userinfo")
        .header("accept", "*/*")
        .header("referer", CONTINUE)
        .send()
        .await
        .map_err(|e| ZaloApiError::Http(e.without_url()))?;
    let st = resp.status();
    if is_trusted_zalo_auth_url(resp.url()) {
        jar.absorb_cookies(resp.headers());
    }
    let bytes = read_bounded_bytes(resp, MAX_AUTH_RESPONSE_BYTES, "webqr userinfo").await?;
    let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    eprintln!(
        "[webqr] userinfo {st} {}B {}",
        bytes.len(),
        redacted_webqr_summary(&v)
    );
    let info = &v["data"]["info"];
    Ok((
        info.get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string(),
        info.get("avatar")
            .and_then(|a| a.as_str())
            .unwrap_or("")
            .to_string(),
    ))
}

/// `getLoginInfo` using web cookies (type 30/ver 685) -> `(uid, zpw_enk)`.
pub async fn get_login_info(
    _client: &HttpClient,
    jar: &WebQrCookieJar,
    ctx: &Context,
) -> Result<(String, String)> {
    use crate::auth::login::{encrypt_params, login_data_payload};
    use crate::crypto::aes_cbc_decrypt_request_key;
    use crate::utils::make_url;

    let _ua = ctx.user_agent.clone().unwrap_or_else(|| WEB_UA.to_string());
    let client = plain_client(&_ua)?;
    let payload = login_data_payload(ctx);
    let enc = encrypt_params(ctx, &payload, "getlogininfo", true)?;
    let key = enc
        .enk
        .clone()
        .ok_or_else(|| ZaloApiError::MissingParam("enk".into()))?;
    // Web getLoginInfo: no zpw_ver/zpw_type (official has exactly
    // zcid/zcid_ext/enc_ver/params/type/client_version/signkey/nretry).
    let mut qp = enc.params.clone();
    qp.insert("nretry".to_string(), "0".to_string());
    let url = make_url(
        ctx,
        "https://wpa.chat.zalo.me/api/login/getLoginInfo",
        &qp,
        false,
    )?;
    let _ = jar.cookie_header();
    let resp = client
        .get(&url)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header(
            "user-agent",
            ctx.user_agent.clone().unwrap_or_else(|| WEB_UA.into()),
        )
        .send()
        .await
        .map_err(|e| ZaloApiError::Http(e.without_url()))?;
    let bytes = read_bounded_bytes(resp, MAX_AUTH_RESPONSE_BYTES, "webqr getLoginInfo").await?;
    let v: Value = serde_json::from_slice(&bytes)
        .map_err(|e| ZaloApiError::Message(format!("getLoginInfo: {e}")))?;
    let data = v.get("data").and_then(|d| d.as_str()).ok_or_else(|| {
        ZaloApiError::Message(format!("getLoginInfo: {}", redacted_webqr_summary(&v)))
    })?;
    let inner: Value = serde_json::from_slice(&aes_cbc_decrypt_request_key(&key, data)?)?;
    if inner.get("error_code").and_then(|c| c.as_i64()) != Some(0) {
        return Err(ZaloApiError::Message(format!(
            "getLoginInfo inner: {}",
            redacted_webqr_summary(&inner)
        )));
    }
    let info = &inner["data"];
    let uid = info.get("uid").and_then(|u| u.as_str()).unwrap_or("");
    let enk = info.get("zpw_enk").and_then(|s| s.as_str()).unwrap_or("");
    if uid.is_empty() || enk.is_empty() {
        return Err(ZaloApiError::Message(
            "getLoginInfo: missing uid/zpw_enk".into(),
        ));
    }
    Ok((uid.to_string(), enk.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue, SET_COOKIE};

    #[test]
    fn extract_cookie_names_redacts_secret_values() {
        let mut headers = HeaderMap::new();
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("zpw_sek=TOP_SECRET_SESSION_VALUE; Path=/; HttpOnly; Secure"),
        );
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("  zpsid = ANOTHER_SECRET_123 ; Domain=.zalo.me"),
        );
        headers.append(SET_COOKIE, HeaderValue::from_static("=empty_name"));

        let names = extract_cookie_names(&headers);
        assert_eq!(names, vec!["zpw_sek".to_string(), "zpsid".to_string()]);
        let serialized = format!("{names:?}");
        assert!(!serialized.contains("TOP_SECRET_SESSION_VALUE"));
        assert!(!serialized.contains("ANOTHER_SECRET_123"));
    }

    #[test]
    fn truncate_utf8_respects_vietnamese_char_boundaries() {
        let s = "Nguyễn Văn Thành — Đồng bộ tin nhắn tiếng Việt 🚀";
        for max_bytes in 0..=s.len() + 5 {
            let cut = truncate_utf8(s, max_bytes);
            assert!(cut.len() <= max_bytes);
            assert!(s.starts_with(cut));
            if max_bytes < s.len() {
                // Next character must push past max_bytes (maximal valid prefix).
                let next_ch = s[cut.len()..].chars().next().unwrap();
                assert!(cut.len() + next_ch.len_utf8() > max_bytes);
            } else {
                assert_eq!(cut, s);
            }
        }
        // Cutting inside a 3-byte Vietnamese character (3-byte UTF-8 accented 'e' starts at byte 4, len 3)
        let vi = "Nguyễn";
        assert_eq!(truncate_utf8(vi, 5), "Nguy");
        assert_eq!(truncate_utf8(vi, 6), "Nguy");
        assert_eq!(truncate_utf8(vi, 7), "Nguyễ");
    }

    #[test]
    fn cookie_jar_instances_are_isolated_and_support_absorb_seed_clear() {
        let jar_a = WebQrCookieJar::new();
        let jar_b = WebQrCookieJar::new();

        let mut headers = HeaderMap::new();
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("zpsid=sid_a; Path=/; HttpOnly"),
        );
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("zpw_sek=sek_a; Path=/"),
        );
        jar_a.absorb_cookies(&headers);
        assert!(jar_a.cookie_header().contains("zpsid=sid_a"));
        assert!(jar_b.cookie_header().is_empty());

        let mut expire = HeaderMap::new();
        expire.append(SET_COOKIE, HeaderValue::from_static("zpsid=EXPIRED"));
        jar_a.absorb_cookies(&expire);
        assert!(!jar_a.cookie_header().contains("zpsid"));
        assert!(jar_a.cookie_header().contains("zpw_sek=sek_a"));

        jar_b.seed_cookie_string("foo=bar; bad=EXPIRED; baz=qux");
        assert!(jar_b.cookie_header().contains("foo=bar"));
        assert!(jar_b.cookie_header().contains("baz=qux"));
        assert!(!jar_b.cookie_header().contains("bad"));

        jar_a.clear_cookies();
        assert!(jar_a.cookie_header().is_empty());
        assert!(!jar_b.cookie_header().is_empty());

        // Header-injection CRLF/NUL values must be ignored.
        let mut bad_headers = HeaderMap::new();
        if let Ok(hv) = HeaderValue::from_bytes(b"ok=1") {
            bad_headers.append(SET_COOKIE, hv);
        }
        jar_a.seed_cookie_string("bad=val\r\nEvil: 1; good=ok");
        assert!(!jar_a.cookie_header().contains("bad"));
        assert!(jar_a.cookie_header().contains("good=ok"));
    }

    #[test]
    fn webqr_summary_and_url_label_strip_secrets_and_queries() {
        let u = url::Url::parse("https://id.zalo.me/account/checksession?token=SECRET").unwrap();
        assert_eq!(url_host_path(&u), "id.zalo.me/account/checksession");
        assert_eq!(
            url_path_label("https://id.zalo.me/qr/poll?imei=123"),
            "id.zalo.me/qr/poll"
        );
        let summary = redacted_webqr_summary(&serde_json::json!({
            "error_code": 0,
            "data": {"display_name": "Alice", "avatar": "https://cdn/a.jpg", "token": "SECRET_T", "ok": 1}
        }));
        assert!(!summary.contains("Alice"));
        assert!(!summary.contains("SECRET_T"));
        assert!(summary.contains("token:<redacted>"));
        assert!(summary.contains("ok=1"));
    }
}
