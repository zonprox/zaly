//! Phone-to-desktop message sync (Zalo `transfer-sync-v2`).
//!
//! Sync protocol sequence:
//! 1. Client sends WS `cmd 0x024e sub 0` `{syncId, ek, ik, req:{type,...}}`.
//! 2. Server sends `transfer_status` (3/4/5) and `upload_batch` over WS control.
//! 3. Each `upload_batch` includes `msgUrl` to download a blob: sequence of `[u32 LE len][payload]`.
//! 4. `batchType=2` (metadata): decrypted via `ik`/`ek` pair -> `SessionProto`
//!    (`session_id`, `session_key`, `aad`) used to decrypt message batches.
//!    `batchType=1` (message): decrypted via `session_record`, then zstd -> protobuf.
//!
//! All downloads and decompressions enforce strict size caps against OOM.

pub mod proto;

pub use crate::crypto::zproto;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use serde_json::{Value, json};

use crate::error::{Result, ZaloApiError};

pub const CMD_SYNC_REQUEST: u16 = 0x024e;
pub const CMD_SYNC_RELEASE: u16 = 0x024f;
pub const CMD_SYNC_WAKEUP: u16 = 0x0250;
pub const BATCH_MESSAGE: i64 = 1;
pub const BATCH_METADATA: i64 = 2;

pub const RELEASE_USER_CANCEL: u8 = 0;
pub const RELEASE_SUCCESS: u8 = 1;
pub const RELEASE_ERROR: u8 = 2;
pub const RELEASE_OUTDATED: u8 = 3;

/// Split downloaded blob into `[u32 LE len][payload]` chunks.
pub fn split_chunks(mut buf: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while buf.len() >= 4 {
        let n = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if n == 0 || 4 + n > buf.len() {
            break;
        }
        out.push(&buf[4..4 + n]);
        buf = &buf[4 + n..];
    }
    out
}

/// Hard download size cap per sync blob from CDN (`64 MiB`).
pub const MAX_SYNC_DOWNLOAD_BYTES: usize = 64 * 1024 * 1024;
/// Hard post-zstd decompressed size cap per sync chunk (`64 MiB`).
pub const MAX_SYNC_DECOMPRESSED_BYTES: usize = 64 * 1024 * 1024;

/// Zstd decompression (decrypted payload), capped against zstd-bomb OOM.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let dec = zstd::stream::Decoder::new(std::io::Cursor::new(data))
        .map_err(|e| ZaloApiError::Crypto(format!("sync zstd init: {e}")))?;
    let mut out = Vec::new();
    let n = dec
        .take((MAX_SYNC_DECOMPRESSED_BYTES as u64) + 1)
        .read_to_end(&mut out)
        .map_err(|e| ZaloApiError::Crypto(format!("sync zstd: {e}")))?;
    if n > MAX_SYNC_DECOMPRESSED_BYTES {
        return Err(ZaloApiError::Crypto(format!(
            "sync zstd exceeds limit {} MiB",
            MAX_SYNC_DECOMPRESSED_BYTES / (1024 * 1024)
        )));
    }
    Ok(out)
}

/// Generate a random 32-character alphanumeric sync session identifier (`syncId`).
pub fn random_sync_id() -> String {
    use rand::RngExt as _;
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    (0..32)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

pub fn b64(bytes: &[u8]) -> String {
    B64.encode(bytes)
}

#[derive(Debug, Clone)]
pub struct SyncQuery {
    pub partition: String,
    pub from: i64,
    pub to: i64,
    pub limit: i64,
}

impl SyncQuery {
    pub fn all(partition: &str, to: i64) -> Self {
        Self {
            partition: partition.to_string(),
            from: 0,
            to,
            limit: 2_147_483_647,
        }
    }
}

/// Parameters for building a `cmd 0x024e` transfer-sync request body.
#[derive(Debug, Clone, Copy)]
pub struct SyncRequestParams<'a> {
    pub sync_id: &'a str,
    pub ek: &'a [u8],
    pub ik: &'a [u8],
    pub device_name: &'a str,
    pub req_type: &'a str,
    pub priority: i32,
    pub queries: &'a [SyncQuery],
    pub ussidx: i64,
    pub req_id: &'a str,
    pub sync_type: i32,
    pub temp_key: &'a str,
}

/// `cmd 0x024e` body to request a sync session (`syncType = 0`, without `tempKey`).
pub fn request_body(params: &SyncRequestParams<'_>) -> Value {
    request_body_full(&SyncRequestParams {
        sync_type: 0,
        temp_key: "",
        ..*params
    })
}

/// `cmd 0x024e` body supporting `tempKey` from QR confirmation session (`syncType = 0`).
pub fn request_body_with_temp_key(params: &SyncRequestParams<'_>) -> Value {
    request_body_full(&SyncRequestParams {
        sync_type: 0,
        ..*params
    })
}

/// Full `cmd 0x024e` body supporting configurable `syncType` (0 = manual / confirmation,
/// 1 = auto-sync immediately after QR login) and `tempKey`.
pub fn request_body_full(params: &SyncRequestParams<'_>) -> Value {
    let qs: Vec<Value> = params
        .queries
        .iter()
        .map(|q| {
            json!({
                "partition": q.partition,
                "from": q.from,
                "to": q.to,
                "limit": q.limit,
            })
        })
        .collect();
    json!({
        "data": {
            "syncId": params.sync_id,
            "syncType": params.sync_type,
            "ek": b64(params.ek),
            "ik": b64(params.ik),
            "toDevice": 0,
            "tempKey": params.temp_key,
            "deviceName": params.device_name,
            "req": {
                "type": params.req_type,
                "priority": params.priority,
                "queries": qs,
                "batchSize": 2000,
            },
            "ver": 1,
            "ussidx": params.ussidx,
        },
        "reqId": params.req_id,
    })
}

/// `cmd 0x024f` body to terminate a sync session with a reason code (`ReleaseReason`:
/// `0 = UserCancel`, `1 = SyncSuccess`, `2 = Error`, `3 = OutDated`).
pub fn release_body_with_reason(sync_id: &str, reason: u8, req_id: &str) -> Value {
    json!({
        "data": { "syncId": sync_id, "toDevice": 0, "reason": reason },
        "reqId": req_id,
    })
}

/// `cmd 0x024f` body defaulting to `reason = 1` (`SyncSuccess`).
pub fn release_body(sync_id: &str, req_id: &str) -> Value {
    release_body_with_reason(sync_id, RELEASE_SUCCESS, req_id)
}

/// `cmd 0x0250` body (`REQUEST_MOBILE_WAKE_UP`) to wake the mobile Zalo app when idle.
pub fn wakeup_body(sync_id: &str, req_id: &str) -> Value {
    json!({
        "data": { "syncId": sync_id, "toDevice": 0 },
        "reqId": req_id,
    })
}

/// Single `upload_batch` returned by the server.
#[derive(Debug, Clone)]
pub struct UploadBatch {
    pub sync_id: String,
    pub msg_url: String,
    pub batch_type: i64,
    pub idx: i64,
    pub is_last: bool,
    pub scopes: Vec<BatchScope>,
    pub err: i64,
}

#[derive(Debug, Clone)]
pub struct BatchScope {
    pub partition: String,
    pub from: i64,
    pub to: i64,
}

/// Parse control `act_type:"transfer_sync2"` -> `(act, JSON data)`.
pub fn parse_transfer_control(control: &Value) -> Option<(String, Value)> {
    let content = control.get("content")?;
    if content.get("act_type").and_then(|v| v.as_str()) != Some("transfer_sync2") {
        return None;
    }
    let act = content.get("act").and_then(|v| v.as_str())?.to_string();
    let data = content.get("data")?;
    let data = if let Some(s) = data.as_str() {
        serde_json::from_str(s).ok()?
    } else {
        data.clone()
    };
    Some((act, data))
}

pub fn parse_upload_batch(data: &Value) -> UploadBatch {
    let s = |k: &str| {
        data.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let i = |k: &str| data.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    let scopes = data
        .get("scopes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .map(|s| BatchScope {
                    partition: s
                        .get("partition")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                    from: s.get("from").and_then(|v| v.as_i64()).unwrap_or(0),
                    to: s.get("to").and_then(|v| v.as_i64()).unwrap_or(0),
                })
                .collect()
        })
        .unwrap_or_default();
    UploadBatch {
        sync_id: s("syncId"),
        msg_url: s("msgUrl"),
        batch_type: i("batchType"),
        idx: i("idx"),
        is_last: i("isLast") != 0,
        scopes,
        err: i("err"),
    }
}

/// Download sync blob. URL already contains `key/exp/sig`, so no cookies needed.
/// Enforces HTTPS + Zalo CDN host allowlist across all redirect hops, and shares a
/// keep-alive `reqwest::Client` to reuse TLS connections across batches.
pub async fn download(url: &str) -> Result<Vec<u8>> {
    if !crate::http::endpoints::is_trusted_zalo_service_host(url) {
        return Err(ZaloApiError::Message(
            "sync download: blocked untrusted or non-HTTPS msgUrl".into(),
        ));
    }
    static CLIENT: std::sync::OnceLock<std::result::Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    let client = CLIENT
        .get_or_init(|| {
            crate::ensure_tls_provider();
            let builder = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(120))
                .pool_max_idle_per_host(8)
                .redirect(crate::http::endpoints::zalo_https_redirect_policy());
            crate::proxy::apply_proxy(builder)
                .map_err(|e| e.to_string())?
                .build()
                .map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| ZaloApiError::Message(format!("sync http client: {e}")))?;
    download_with_client(client, url).await
}

async fn download_with_client(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let mut last_err: Option<ZaloApiError> = None;
    for attempt in 0..3u32 {
        if attempt > 0 {
            let backoff_ms = 300u64 * (1u64 << (attempt - 1));
            tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
        }
        let mut res = match client.get(url).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = Some(ZaloApiError::Http(e.without_url()));
                continue;
            }
        };
        let status = res.status();
        if !status.is_success() {
            let err = ZaloApiError::Message(format!("sync download HTTP {status}"));
            if status.is_server_error() || status.as_u16() == 429 {
                last_err = Some(err);
                continue;
            }
            return Err(err);
        }
        if let Some(len) = res.content_length()
            && len > MAX_SYNC_DOWNLOAD_BYTES as u64
        {
            return Err(ZaloApiError::Message(format!(
                "sync download exceeds limit {} bytes (content-length={len})",
                MAX_SYNC_DOWNLOAD_BYTES
            )));
        }
        let init_cap = res
            .content_length()
            .map(|l| (l as usize).min(MAX_SYNC_DOWNLOAD_BYTES))
            .unwrap_or(0);
        let mut buf = Vec::with_capacity(init_cap);
        let mut read_err: Option<ZaloApiError> = None;
        while let Some(chunk_res) = res.chunk().await.transpose() {
            match chunk_res {
                Ok(chunk) => {
                    if buf.len().saturating_add(chunk.len()) > MAX_SYNC_DOWNLOAD_BYTES {
                        return Err(ZaloApiError::Message(format!(
                            "sync download exceeds limit {} bytes",
                            MAX_SYNC_DOWNLOAD_BYTES
                        )));
                    }
                    buf.extend_from_slice(&chunk);
                }
                Err(e) => {
                    read_err = Some(ZaloApiError::Http(e.without_url()));
                    break;
                }
            }
        }
        if let Some(e) = read_err {
            last_err = Some(e);
            continue;
        }
        return Ok(buf);
    }
    Err(last_err.unwrap_or_else(|| ZaloApiError::Message("sync download failed".into())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_body_variants_set_sync_type_and_temp_key() {
        let q = [SyncQuery::all("oneone/ABC", 12345)];
        let full = request_body_full(&SyncRequestParams {
            sync_id: "sid1",
            ek: b"ek",
            ik: b"ik",
            device_name: "host",
            req_type: "message",
            priority: 1,
            queries: &q,
            ussidx: 3,
            req_id: "r1",
            sync_type: 1,
            temp_key: "tk1",
        });
        assert_eq!(full["data"]["syncType"], 1);
        assert_eq!(full["data"]["tempKey"], "tk1");
        assert_eq!(full["data"]["req"]["priority"], 1);

        let with_tk = request_body_with_temp_key(&SyncRequestParams {
            sync_id: "sid2",
            ek: b"ek",
            ik: b"ik",
            device_name: "host",
            req_type: "conversation",
            priority: 0,
            queries: &q,
            ussidx: 0,
            req_id: "r2",
            sync_type: 1,
            temp_key: "tk2",
        });
        assert_eq!(with_tk["data"]["syncType"], 0);
        assert_eq!(with_tk["data"]["tempKey"], "tk2");

        let plain = request_body(&SyncRequestParams {
            sync_id: "sid3",
            ek: b"ek",
            ik: b"ik",
            device_name: "host",
            req_type: "conversation",
            priority: 0,
            queries: &q,
            ussidx: 0,
            req_id: "r3",
            sync_type: 1,
            temp_key: "ignored",
        });
        assert_eq!(plain["data"]["syncType"], 0);
        assert_eq!(plain["data"]["tempKey"], "");
    }

    #[tokio::test]
    async fn download_enforces_64_mib_limit_upfront_and_streaming() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 1) Content-Length > 64 MiB is rejected directly from headers without downloading the body.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req_buf = [0u8; 512];
                let _ = sock.read(&mut req_buf).await;
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\nhi",
                    MAX_SYNC_DOWNLOAD_BYTES + 1024
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
            }
        });
        let client = reqwest::Client::new();
        let err = download_with_client(&client, &format!("http://{addr}/big"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("exceeds limit"));
        let _ = srv.await;

        // 2) Valid payloads below the threshold download completely as normal.
        let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let srv2 = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener2.accept().await {
                let mut req_buf = [0u8; 512];
                let _ = sock.read(&mut req_buf).await;
                let body = b"sync-ok-payload";
                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(body).await;
            }
        });
        let ok_bytes = download_with_client(&client, &format!("http://{addr2}/small"))
            .await
            .unwrap();
        assert_eq!(ok_bytes, b"sync-ok-payload");
        let _ = srv2.await;

        // 3) Public `download` rejects non-HTTPS, localhost, userinfo, and untrusted hosts.
        for bad_url in [
            "http://f.zdn.vn/blob",
            "https://evil.example.com/blob",
            "http://127.0.0.1:8080/blob",
            "https://user@f.zdn.vn/blob",
        ] {
            assert!(
                download(bad_url).await.is_err(),
                "download must reject {bad_url}"
            );
        }
    }
}
