//! Rich ZInstant template hydration with disk sidecar caching and OpenGraph link preview parsing.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use md5::Digest as _;
use serde_json::{Map, Value, json};
use zalo_content::rich::{
    decode_zinstant_bytes, is_corrupt_binary_body, merge_zinstant, parse_zinstant_payload,
    sanitize_url, zinstant_candidate_urls,
};
use zalo_domain::events::DomainEvent;
use zalo_domain::model::media::LinkMeta;
use zalo_domain::model::message::{RichMessage, RichSource};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};
use zalo_storage::vault::encode_hex;

use crate::context::EngineContext;
use crate::media::http_pool::{is_public_url_host_syntax, verify_public_dns};
use crate::wire_mappers::str_of;

static ZINSTANT_SEM: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(6);

/// HTML cache TTL (3 days).
const CACHE_TTL_SECS: u64 = 3 * 24 * 3600;
/// Maximum ZInstant response payload bytes read from network (prevents memory/disk DoS).
const MAX_ZINSTANT_FETCH_BYTES: usize = 2 * 1024 * 1024;
/// Maximum HTML bytes read for OpenGraph link preview extraction.
const MAX_OG_FETCH_BYTES: usize = 128 * 1024;
/// Maximum redirect hops followed during OpenGraph fallback fetch.
const MAX_OG_REDIRECTS: usize = 4;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn rich_cache_dir(ctx: &EngineContext) -> PathBuf {
    ctx.data_dir.join("rich_cache")
}

/// Sidecar cache path for URL: `<dir>/<md5(url)>.json`.
pub fn cache_path_for(cache_dir: &Path, url: &str) -> PathBuf {
    let digest = encode_hex(&md5::Md5::digest(url.as_bytes()));
    cache_dir.join(format!("{digest}.json"))
}

pub(crate) fn read_cached(cache_dir: &Path, url: &str, max_age: u64) -> Option<String> {
    let path = cache_path_for(cache_dir, url);
    let raw = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    if v.get("url").and_then(Value::as_str) != Some(url) {
        return None;
    }
    let fetched = v.get("fetched_at").and_then(Value::as_u64).unwrap_or(0);
    if now_secs().saturating_sub(fetched) > max_age {
        return None;
    }
    let body = v.get("body").and_then(Value::as_str)?;
    if is_corrupt_binary_body(body)
        || body.contains("const PROVINCE_ID")
        || body.contains("[{&quot;hours&quot;")
        || body.contains("[{\"hours\"")
        || body.contains("zinstant.zadn.vn/static/js/")
    {
        return None;
    }
    Some(body.to_string())
}

pub(crate) fn write_cached(cache_dir: &Path, url: &str, body: &str) {
    if is_corrupt_binary_body(body) {
        return;
    }
    if std::fs::create_dir_all(cache_dir).is_err() {
        return;
    }
    let entry = Value::Object({
        let mut m = Map::new();
        m.insert("v".into(), Value::from(2u64));
        m.insert("url".into(), Value::String(url.to_string()));
        m.insert("fetched_at".into(), Value::from(now_secs()));
        m.insert("body".into(), Value::String(body.to_string()));
        m
    });
    let path = cache_path_for(cache_dir, url);
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, entry.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

async fn read_cached_async(cache_dir: &Path, url: &str, max_age: u64) -> Option<String> {
    let dir = cache_dir.to_path_buf();
    let u = url.to_string();
    tokio::task::spawn_blocking(move || read_cached(&dir, &u, max_age))
        .await
        .ok()
        .flatten()
}

async fn write_cached_async(cache_dir: &Path, url: &str, body: &str) {
    let dir = cache_dir.to_path_buf();
    let u = url.to_string();
    let b = body.to_string();
    let _ = tokio::task::spawn_blocking(move || write_cached(&dir, &u, &b)).await;
}

fn is_allowed_zinstant_url(raw: &str) -> bool {
    zalo_protocol::http::endpoints::is_trusted_zalo_service_host(raw)
}

fn sanitize_public_https_image_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    match url::Url::parse(trimmed) {
        Ok(u) if u.scheme() == "https" && is_public_url_host_syntax(&u) => trimmed.to_string(),
        _ => String::new(),
    }
}

async fn read_bounded_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if let Some(cl) = resp.content_length()
        && cl > max_bytes as u64
    {
        return Err(format!("response too large ({cl} bytes)"));
    }
    let mut out = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("body read failed: {e}"))?
    {
        if out.len().saturating_add(chunk.len()) > max_bytes {
            return Err(format!("response exceeded {max_bytes} byte limit"));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Fetch `data_url` response body (HTML or JSON) with timeout, HTTPS+Zalo allowlist, bounded body
/// read, and JSON sidecar cache.
pub async fn fetch_zinstant_payload(url: &str, cache_dir: &Path) -> Result<String, String> {
    let url = sanitize_url(url).ok_or_else(|| "invalid data_url (http/https only)".to_string())?;
    if !is_allowed_zinstant_url(&url) {
        return Err("data_url blocked by HTTPS / Zalo host allowlist".to_string());
    }
    if let Some(body) = read_cached_async(cache_dir, &url, CACHE_TTL_SECS).await {
        return Ok(body);
    }
    zalo_protocol::ensure_tls_provider();
    let client = crate::media::http_pool::MediaHttpPool::new().zinstant()?;
    fetch_zinstant_payload_with_client(&url, cache_dir, &client).await
}

pub(crate) async fn fetch_zinstant_payload_ctx(
    ctx: &EngineContext,
    url: &str,
) -> Result<String, String> {
    let cache_dir = rich_cache_dir(ctx);
    let clean =
        sanitize_url(url).ok_or_else(|| "invalid data_url (http/https only)".to_string())?;
    if !is_allowed_zinstant_url(&clean) {
        return Err("data_url blocked by HTTPS / Zalo host allowlist".to_string());
    }
    if let Some(body) = read_cached_async(&cache_dir, &clean, CACHE_TTL_SECS).await {
        return Ok(body);
    }
    let client = ctx.http_pool.zinstant()?;
    fetch_zinstant_payload_with_client(&clean, &cache_dir, &client).await
}

async fn fetch_zinstant_payload_with_client(
    raw_url: &str,
    cache_dir: &Path,
    client: &reqwest::Client,
) -> Result<String, String> {
    let url =
        sanitize_url(raw_url).ok_or_else(|| "invalid data_url (http/https only)".to_string())?;
    if !is_allowed_zinstant_url(&url) {
        return Err("data_url blocked by HTTPS / Zalo host allowlist".to_string());
    }
    if let Some(body) = read_cached_async(cache_dir, &url, CACHE_TTL_SECS).await {
        return Ok(body);
    }
    let _permit = ZINSTANT_SEM
        .acquire()
        .await
        .map_err(|_| "zinstant semaphore closed".to_string())?;
    let mut last_err = String::from("failed to fetch template");
    for cand in zinstant_candidate_urls(&url) {
        if !is_allowed_zinstant_url(&cand) {
            continue;
        }
        match client.get(&cand).send().await {
            Ok(res) if res.status().is_success() => {
                if !is_allowed_zinstant_url(res.url().as_str()) {
                    last_err = "zinstant redirect violated allowlist".into();
                    continue;
                }
                match read_bounded_body(res, MAX_ZINSTANT_FETCH_BYTES).await {
                    Ok(bytes) => match decode_zinstant_bytes(&bytes) {
                        Ok(body) => {
                            write_cached_async(cache_dir, &url, &body).await;
                            return Ok(body);
                        }
                        Err(e) => last_err = e,
                    },
                    Err(e) => last_err = e,
                }
            }
            Ok(res) => last_err = format!("HTTP {}", res.status().as_u16()),
            Err(e) => last_err = format!("fetch failed: {e}"),
        }
    }
    stale_or_err_async(cache_dir, &url, last_err).await
}

async fn stale_or_err_async(cache_dir: &Path, url: &str, err: String) -> Result<String, String> {
    read_cached_async(cache_dir, url, u64::MAX).await.ok_or(err)
}

/// Load `data_url` HTML and merge into model; preserves local fallback on fetch failure.
pub async fn hydrate(rich: &RichMessage, cache_dir: &Path) -> Result<RichMessage, String> {
    if rich.data_url.trim().is_empty() || rich.source == RichSource::ZinstantHtml {
        return Ok(rich.clone());
    }
    let body = fetch_zinstant_payload(&rich.data_url, cache_dir).await?;
    Ok(merge_zinstant(rich, &parse_zinstant_payload(&body)))
}

pub(crate) async fn hydrate_rich(
    ctx: &EngineContext,
    rich: &RichMessage,
) -> Result<RichMessage, String> {
    if rich.data_url.trim().is_empty() || rich.source == RichSource::ZinstantHtml {
        return Ok(rich.clone());
    }
    let client = ctx.http_pool.zinstant()?;
    let body =
        fetch_zinstant_payload_with_client(&rich.data_url, &rich_cache_dir(ctx), &client).await?;
    Ok(merge_zinstant(rich, &parse_zinstant_payload(&body)))
}

pub(crate) async fn parse_link_preview(ctx: &EngineContext, url: &str) -> Result<LinkMeta, String> {
    let _permit = ctx
        .link_sem
        .acquire()
        .await
        .map_err(|_| "link preview semaphore closed".to_string())?;
    tokio::time::sleep(Duration::from_millis(250)).await;
    parse_link(ctx, url).await
}

pub(crate) async fn parse_link(ctx: &EngineContext, url: &str) -> Result<LinkMeta, String> {
    let clean_url = url.trim();
    if clean_url.is_empty() {
        return Err("missing link url".to_string());
    }
    let mut parsed_data: Option<LinkMeta> = None;
    if let Ok(parts) = ctx.session_parts() {
        let mut proto_ctx: Context = parts.ctx;
        proto_ctx.api_type = PC_API_TYPE;
        proto_ctx.api_version = PC_API_VERSION;
        let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["file"])
            .unwrap_or_else(|| "https://tt-files-wpa.chat.zalo.me".to_string());
        if let Ok(v) = zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/message/parselink",
            &json!({ "link": clean_url, "version": 1, "imei": parts.imei }),
            Some(&parts.cookies),
        )
        .await
        {
            let d = v.get("data").cloned().unwrap_or(v);
            let meta = link_meta_from_value(&d, clean_url);
            if !meta.title.trim().is_empty() || !meta.desc.trim().is_empty() {
                return Ok(meta);
            }
            parsed_data = Some(meta);
        }
    }
    if let Some(og) = fetch_link_og_fallback(ctx, clean_url).await {
        return Ok(og);
    }
    parsed_data.ok_or_else(|| "unable to retrieve link metadata".to_string())
}

fn link_meta_from_value(v: &Value, raw_url: &str) -> LinkMeta {
    let host = {
        let h = str_of(v, "host");
        if !h.is_empty() {
            h
        } else {
            url::Url::parse(raw_url)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string))
                .unwrap_or_default()
        }
    };
    let desc = {
        let d = str_of(v, "description");
        if !d.is_empty() { d } else { str_of(v, "desc") }
    };
    let image_raw = {
        let i = str_of(v, "image");
        if !i.is_empty() { i } else { str_of(v, "thumb") }
    };
    let image = sanitize_public_https_image_url(&image_raw);
    LinkMeta {
        title: str_of(v, "title"),
        desc,
        image,
        host,
    }
}

async fn fetch_link_og_fallback(ctx: &EngineContext, url: &str) -> Option<LinkMeta> {
    let mut cur_url = url::Url::parse(url).ok()?;
    if !matches!(cur_url.scheme(), "https" | "http") {
        return None;
    }
    if !is_public_url_host_syntax(&cur_url) {
        return None;
    }
    let host = cur_url.host_str()?.to_string();
    if let Some(seg) = cur_url.path_segments().and_then(|mut s| s.next_back()) {
        let low = seg.to_ascii_lowercase();
        let file_exts = [
            ".pdf",
            ".doc",
            ".docx",
            ".xls",
            ".xlsx",
            ".ppt",
            ".pptx",
            ".zip",
            ".rar",
            ".7z",
            ".csv",
            ".txt",
            ".apk",
            ".dmg",
            ".exe",
            ".deb",
            ".AppImage",
        ];
        if file_exts
            .iter()
            .any(|ext| low.ends_with(&ext.to_ascii_lowercase()))
        {
            let decoded = urlencoding_decode_lossy(seg);
            if !decoded.is_empty() {
                let ext_label = decoded
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .to_ascii_uppercase();
                return Some(LinkMeta {
                    title: decoded,
                    desc: format!("Attachment ({ext_label})"),
                    image: String::new(),
                    host,
                });
            }
        }
    }
    let client = ctx.http_pool.public_og().ok()?;
    let mut resp = None;
    for _hop in 0..=MAX_OG_REDIRECTS {
        if !matches!(cur_url.scheme(), "https" | "http") || !verify_public_dns(&cur_url).await {
            return None;
        }
        let r = client
            .get(cur_url.clone())
            .timeout(Duration::from_secs(4))
            .header(
                reqwest::header::USER_AGENT,
                "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
            )
            .header(
                reqwest::header::ACCEPT,
                "text/html,application/xhtml+xml;q=0.9,*/*;q=0.1",
            )
            .send()
            .await
            .ok()?;
        if r.status().is_redirection() {
            let loc = r.headers().get(reqwest::header::LOCATION)?.to_str().ok()?;
            cur_url = cur_url.join(loc).ok()?;
            continue;
        }
        resp = Some(r);
        break;
    }
    let resp = resp?;
    if !resp.status().is_success() {
        return None;
    }
    let ctype = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ctype.contains("text/html") && !ctype.contains("xhtml") {
        return None;
    }
    let bytes = read_bounded_body(resp, MAX_OG_FETCH_BYTES).await.ok()?;
    let cap = bytes.len().min(65_536);
    let html = String::from_utf8_lossy(&bytes[..cap]);
    let og_title = extract_html_meta(&html, "og:title")
        .or_else(|| extract_html_meta(&html, "twitter:title"))
        .or_else(|| extract_html_title_tag(&html))
        .unwrap_or_default();
    let og_desc = extract_html_meta(&html, "og:description")
        .or_else(|| extract_html_meta(&html, "twitter:description"))
        .or_else(|| extract_html_meta(&html, "description"))
        .unwrap_or_default();
    let og_img_raw = extract_html_meta(&html, "og:image")
        .or_else(|| extract_html_meta(&html, "twitter:image"))
        .unwrap_or_default();
    let og_img = if og_img_raw.starts_with('/') {
        cur_url
            .join(&og_img_raw)
            .ok()
            .map(|u| sanitize_public_https_image_url(u.as_str()))
            .unwrap_or_default()
    } else {
        sanitize_public_https_image_url(&og_img_raw)
    };
    if og_title.is_empty() && og_desc.is_empty() {
        return None;
    }
    Some(LinkMeta {
        title: og_title,
        desc: og_desc,
        image: og_img,
        host,
    })
}

fn urlencoding_decode_lossy(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let h1 = (bytes[i + 1] as char).to_digit(16);
            let h2 = (bytes[i + 2] as char).to_digit(16);
            if let (Some(a), Some(b)) = (h1, h2) {
                out.push(((a << 4) | b) as u8);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).trim().to_string()
}

fn decode_basic_html_entities(raw: &str) -> String {
    raw.replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .trim()
        .to_string()
}

fn extract_html_attr(tag: &str, attr_name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let pos = low.find(&needle)?;
    let rest = tag[pos + needle.len()..].trim_start();
    let (quote, after_q) = if let Some(s) = rest.strip_prefix('"') {
        ('"', s)
    } else if let Some(s) = rest.strip_prefix('\'') {
        ('\'', s)
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        return Some(decode_basic_html_entities(&rest[..end]));
    };
    let end = after_q.find(quote)?;
    Some(decode_basic_html_entities(&after_q[..end]))
}

fn extract_html_meta(html: &str, target_key: &str) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    while let Some(rel) = low[cursor..].find("<meta") {
        let start = cursor + rel;
        let end = match low[start..].find('>') {
            Some(e) => start + e + 1,
            None => break,
        };
        let tag = &html[start..end];
        let prop = extract_html_attr(tag, "property")
            .or_else(|| extract_html_attr(tag, "name"))
            .unwrap_or_default();
        if prop.eq_ignore_ascii_case(target_key)
            && let Some(val) = extract_html_attr(tag, "content")
            && !val.trim().is_empty()
        {
            return Some(val);
        }
        cursor = end;
    }
    None
}

fn extract_html_title_tag(html: &str) -> Option<String> {
    let low = html.to_ascii_lowercase();
    let open = low.find("<title")?;
    let gt = low[open..].find('>')? + open + 1;
    let close = low[gt..].find("</title>")? + gt;
    let val = decode_basic_html_entities(&html[gt..close]);
    (!val.is_empty()).then_some(val)
}

/// Computes the stable persistence key `<msg_id>:<action_hash>` for an interactive OA button.
pub fn oa_action_key(msg_id: &str, action: &str, payload: &str) -> String {
    let mut hasher = md5::Md5::new();
    hasher.update(action.trim().as_bytes());
    hasher.update(b"\0");
    hasher.update(payload.trim().as_bytes());
    let hash = encode_hex(&hasher.finalize());
    format!("{}:{hash}", msg_id.trim())
}

pub(crate) fn resolve_push_act_host(service_map: &Value) -> Result<String, String> {
    if let Some(host) = zalo_protocol::http::resolve_host(service_map, &["push_act", "pushAct"]) {
        return Ok(host);
    }
    for key in ["push_act", "pushAct"] {
        if let Some(raw) = service_map.get(key).and_then(Value::as_str) {
            let trimmed = raw.trim();
            if zalo_protocol::http::endpoints::is_trusted_zalo_service_host(trimmed) {
                return Ok(trimmed.trim_end_matches('/').to_string());
            }
        }
    }
    Err("missing or untrusted push_act host in service_map".to_string())
}

pub(crate) async fn execute_oa_action(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    action: &str,
    payload: &str,
) -> Result<String, String> {
    let tid = thread_id.trim();
    let mid = msg_id.trim();
    let act = action.trim();
    let pl = payload.trim();
    if tid.is_empty() || mid.is_empty() {
        return Err("missing thread_id or msg_id for OA action".to_string());
    }
    if act.is_empty() && pl.is_empty() {
        return Err("missing OA action and payload".to_string());
    }
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let host = resolve_push_act_host(&ctx.service_map_value())?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;

    let data_val = if pl.is_empty() {
        Value::Null
    } else if let Ok(v) = serde_json::from_str::<Value>(pl) {
        v
    } else {
        Value::String(pl.to_string())
    };
    let req_body = json!({
        "action": act,
        "data": data_val,
        "payload": pl,
        "msgId": mid,
        "toid": tid,
        "imei": parts.imei,
    });

    let resp = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/action/query",
        &req_body,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;

    if !ctx.check_session_guard(&guard) {
        return Err("session changed".to_string());
    }
    let action_key = oa_action_key(mid, act, pl);
    ctx.db.mark_oa_action_consumed(&action_key);
    ctx.emit(DomainEvent::OaActionConsumed {
        thread_id: tid.to_string(),
        msg_id: mid.to_string(),
        action_key,
    });

    let msg = resp
        .pointer("/data/msg")
        .or_else(|| resp.pointer("/data/message"))
        .or_else(|| resp.get("msg"))
        .or_else(|| resp.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("ok")
        .to_string();
    Ok(msg)
}
