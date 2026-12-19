//! HTTP API URL builders, service-map host resolution, and PC message envelopes.

use crate::context::Context;
use crate::crypto::{decode_aes_secret, encode_aes_secret};
use crate::error::Result;
use crate::utils::make_url;
use std::collections::BTreeMap;

pub fn history_url(
    ctx: &Context,
    thread_id: &str,
    extra: &BTreeMap<String, String>,
) -> Result<String> {
    let mut p = extra.clone();
    p.insert("thread_id".into(), thread_id.into());
    // Base path comes from `zpw_service_map_v3.chat` after login; fallback to `wpa.chat.zalo.me`.
    make_url(ctx, "https://wpa.chat.zalo.me/api/chat/history", &p, true)
}

pub fn send_message_url(ctx: &Context, extra: &BTreeMap<String, String>) -> Result<String> {
    make_url(ctx, "https://wpa.chat.zalo.me/api/chat/send", extra, true)
}

/// PC message send URL: `POST tt-chat4-wpa.../api/message/sms?zpw_ver&zpw_type&nretry=0`.
pub fn pc_send_url(ctx: &Context) -> Result<String> {
    let mut p = BTreeMap::new();
    p.insert("nretry".into(), "0".into());
    make_url(
        ctx,
        "https://tt-chat4-wpa.chat.zalo.me/api/message/sms",
        &p,
        true,
    )
}

/// Builds `params` envelope for `message/sms` (AES-128-CBC with base64 session `secretKey`).
pub fn pc_send_envelope(
    secret_b64: &str,
    to_uid: &str,
    message: &str,
    imei: &str,
    client_id: i64,
) -> Result<String> {
    let payload = serde_json::json!({
        "message": message,
        "clientId": client_id,
        "imei": imei,
        "ttl": 0,
        "toid": to_uid,
    });
    encode_aes_secret(secret_b64, serde_json::to_string(&payload)?.as_bytes())
}

/// Decrypts `message/sms` response envelope `{"error_code":0,"data":"<b64>"}` -> inner JSON.
pub fn pc_decode_response(secret_b64: &str, data_b64: &str) -> Result<serde_json::Value> {
    let pt = decode_aes_secret(secret_b64, data_b64)?;
    Ok(serde_json::from_str(&pt)?)
}

pub fn upload_url(ctx: &Context, extra: &BTreeMap<String, String>) -> Result<String> {
    make_url(ctx, "https://wpa.chat.zalo.me/api/file/upload", extra, true)
}

pub(crate) fn has_trusted_zalo_root_domain(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(
        h.as_str(),
        "zalo.me" | "zaloapp.com" | "zdn.vn" | "zadn.vn" | "zalo.ai"
    ) || h.ends_with(".zalo.me")
        || h.ends_with(".zaloapp.com")
        || h.ends_with(".zdn.vn")
        || h.ends_with(".zadn.vn")
        || h.ends_with(".zalo.ai")
}

pub(crate) fn has_trusted_zalo_auth_domain(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    matches!(h.as_str(), "zalo.me" | "zaloapp.com")
        || h.ends_with(".zalo.me")
        || h.ends_with(".zaloapp.com")
}

pub fn is_trusted_zalo_url(parsed: &url::Url) -> bool {
    if parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    parsed.host_str().is_some_and(has_trusted_zalo_root_domain)
}

pub fn is_trusted_zalo_auth_url(parsed: &url::Url) -> bool {
    if parsed.scheme() != "https" {
        return false;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    parsed.host_str().is_some_and(has_trusted_zalo_auth_domain)
}

pub fn is_trusted_zalo_service_host(url_str: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url_str.trim()) else {
        return false;
    };
    is_trusted_zalo_url(&parsed)
}

pub fn zalo_https_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        if is_trusted_zalo_url(attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("redirect target blocked by HTTPS / Zalo domain allowlist")
        }
    })
}

pub fn zalo_auth_redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 5 {
            return attempt.error("too many redirects");
        }
        if is_trusted_zalo_auth_url(attempt.url()) {
            attempt.follow()
        } else {
            attempt.error("auth redirect target blocked by HTTPS / Zalo auth allowlist")
        }
    })
}

/// Gets the first validated HTTPS Zalo host from the service map for one of the candidate keys.
pub fn resolve_host(service_map: &serde_json::Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(arr) = service_map.get(*k).and_then(|v| v.as_array()) {
            for h in arr.iter().filter_map(|s| s.as_str()) {
                let trimmed = h.trim();
                if is_trusted_zalo_service_host(trimmed) {
                    return Some(trimmed.trim_end_matches('/').to_string());
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::{PC_API_TYPE, PC_API_VERSION, create_pc_context};
    use base64::{Engine, engine::general_purpose::STANDARD as B64};

    #[test]
    fn pc_envelope_roundtrip() {
        let key = B64.encode([7u8; 16]);
        let params = pc_send_envelope(&key, "<PEER_UID>", "hello", "test-imei", 123).unwrap();
        let raw = B64.decode(params.as_bytes()).unwrap();
        assert_eq!(raw.len() % 16, 0);
        // Tests request payload decryption against the standard frame structure.
        let pt = crate::crypto::decode_aes_secret(&key, &params).unwrap();
        let v: serde_json::Value = serde_json::from_str(&pt).unwrap();
        assert_eq!(v["toid"], "<PEER_UID>");
        assert_eq!(v["ttl"], 0);
    }

    #[test]
    fn pc_send_url_shape() {
        let ctx = create_pc_context(None);
        let u = pc_send_url(&ctx).unwrap();
        assert!(u.contains("message/sms"));
        assert!(u.contains(&PC_API_VERSION.to_string()));
        assert!(u.contains(&PC_API_TYPE.to_string()));
    }

    #[test]
    fn resolve_host_enforces_https_zalo_allowlist_and_rejects_userinfo() {
        let map = serde_json::json!({
            "chat": [
                "http://wpa.chat.zalo.me",
                "https://evil.example.com",
                "https://user:pass@wpa.chat.zalo.me",
                "https://wpa.chat.zalo.me/"
            ],
            "bad": [
                "https://zalo.me.evil.com",
                "ftp://wpa.chat.zalo.me"
            ]
        });
        assert_eq!(
            resolve_host(&map, &["chat"]).as_deref(),
            Some("https://wpa.chat.zalo.me")
        );
        assert_eq!(resolve_host(&map, &["bad"]), None);
        assert!(!is_trusted_zalo_service_host("https://evil@zalo.me"));
        assert!(is_trusted_zalo_service_host("https://f.zdn.vn"));
    }
}
