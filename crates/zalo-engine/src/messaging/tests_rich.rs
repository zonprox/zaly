//! Migrated ZInstant rich hydration & sidecar cache unit tests (`zalo-app/src/rich.rs`).

use std::time::{SystemTime, UNIX_EPOCH};

use md5::Digest as _;
use serde_json::json;
use zalo_domain::model::message::{RichMessage, RichSource};
use zalo_storage::vault::encode_hex;

use super::rich::{cache_path_for, hydrate, read_cached, write_cached};

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[test]
fn cache_sidecar_roundtrip() {
    let dir = std::env::temp_dir().join(format!("zaly-rich-test-{}", std::process::id()));
    let url = "https://w.zalonydn.com/zinstant/data/1?data=html";
    assert_eq!(
        cache_path_for(&dir, url)
            .file_name()
            .unwrap()
            .to_string_lossy(),
        format!("{}.json", encode_hex(&md5::Md5::digest(url.as_bytes())))
    );
    write_cached(&dir, url, "<p>xin chao</p>");
    assert_eq!(
        read_cached(&dir, url, 60).as_deref(),
        Some("<p>xin chao</p>")
    );
    let foreign = json!({"url": "https://other.example/", "fetched_at": now_secs(), "body": "x"});
    std::fs::write(cache_path_for(&dir, url), foreign.to_string()).unwrap();
    assert_eq!(read_cached(&dir, url, 60), None);
    let stale = json!({"url": url, "fetched_at": 1u64, "body": "<p>old copy</p>"});
    std::fs::write(cache_path_for(&dir, url), stale.to_string()).unwrap();
    assert_eq!(read_cached(&dir, url, 60), None);
    assert_eq!(
        read_cached(&dir, url, u64::MAX).as_deref(),
        Some("<p>old copy</p>")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn hydrate_network_error_preserves_fallback() {
    let mut local = RichMessage {
        title: "Thẻ Zalo".into(),
        data_url: "https://127.0.0.1:9/missing?data=html".into(),
        source: RichSource::ZinstantLocal,
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("zaly-rich-hydrate-{}", std::process::id()));
    let out = hydrate(&local, &dir).await;
    assert!(out.is_err());
    let err = out.err().unwrap();
    assert!(
        err.contains("allowlist") || err.contains("fetch failed"),
        "unexpected error: {err}"
    );
    assert_eq!(local.source, RichSource::ZinstantLocal);
    local.data_url.clear();
    assert_eq!(hydrate(&local, &dir).await.expect("no-op Ok"), local);
    let _ = std::fs::remove_dir_all(&dir);
}
