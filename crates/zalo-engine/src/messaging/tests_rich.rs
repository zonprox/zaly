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

#[tokio::test]
async fn execute_oa_action_rejects_untrusted_or_missing_push_act_host() {
    use crate::context::EngineContext;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("zaly-oa-host-test-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let ctx = EngineContext::new_headless(dir.clone()).unwrap();
    {
        let mut c = ctx.ctx.lock().unwrap();
        c.uid = Some("me1".into());
        c.secret_key = Some("AAAAAAAAAAAAAAAAAAAAAA==".into());
    }

    for smap in [
        json!({}),
        json!({"push_act": ["http://push.chat.zalo.me"]}),
        json!({"push_act": ["https://evil.example.com"]}),
        json!({"pushAct": "https://user:pass@push.chat.zalo.me"}),
        json!({"pushAct": "https://127.0.0.1:8080"}),
    ] {
        *ctx.service_map.lock().unwrap() = smap;
        let err = super::rich::execute_oa_action(&ctx, "oa_1", "m_1", "push_act", "{}")
            .await
            .unwrap_err();
        assert!(
            err.contains("push_act"),
            "expected push_act host rejection, got: {err}"
        );
    }

    assert_eq!(
        super::rich::resolve_push_act_host(&json!({
            "push_act": ["https://evil.example.com", "https://push-act.chat.zalo.me/"]
        }))
        .as_deref(),
        Ok("https://push-act.chat.zalo.me")
    );

    let key = super::rich::oa_action_key("m_1", "push_act", "{}");
    assert!(!ctx.db.is_oa_action_consumed(&key));
    ctx.db.mark_oa_action_consumed(&key);
    assert!(ctx.db.is_oa_action_consumed(&key));

    let _ = std::fs::remove_dir_all(&dir);
}
