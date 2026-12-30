//! Regression tests for My Documents (`send2me_id`) discovery, local hydration, and merging.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use zalo_storage::ConversationLastUpdate;

use super::threads::{resolve_cloud_id_for_open, threads_local_instant};
use super::threads_merge::{MergeSourcesInput, merge_thread_sources};
use crate::context::EngineContext;

#[test]
fn send2me_id_prefers_setting_then_numeric_latest_cloud_row_over_global_id() {
    let dir = std::env::temp_dir().join(format!(
        "zaly_test_send2me_prio_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).unwrap();
    let gid = "A1B2C3D4E5F6G7H8I9J0K1L2M3N4O5P7";

    ctx.db
        .remember_conversation(gid, "My Documents", "", "cloud");
    ctx.db.update_conversation_last(ConversationLastUpdate {
        id: gid,
        conv_type: "cloud",
        text: "global note",
        msg_type: "webchat",
        ts: 9_000,
        msg_id: "g1",
        cli_msg_id: "cg1",
    });
    ctx.db
        .remember_conversation("100001", "My Documents", "", "cloud");
    ctx.db.update_conversation_last(ConversationLastUpdate {
        id: "100001",
        conv_type: "cloud",
        text: "older numeric note",
        msg_type: "webchat",
        ts: 1_000,
        msg_id: "m1",
        cli_msg_id: "c1",
    });
    ctx.db
        .remember_conversation("4511173271240897382", "My Documents", "", "cloud");
    ctx.db.update_conversation_last(ConversationLastUpdate {
        id: "4511173271240897382",
        conv_type: "cloud",
        text: "latest numeric note",
        msg_type: "webchat",
        ts: 5_000,
        msg_id: "m2",
        cli_msg_id: "c2",
    });

    assert_eq!(ctx.send2me_id().as_deref(), Some("4511173271240897382"));

    ctx.db.set_setting("send2me_id", "0");
    assert_eq!(ctx.send2me_id().as_deref(), Some("4511173271240897382"));

    ctx.db.set_setting("send2me_id", "  777888999  ");
    assert_eq!(ctx.send2me_id().as_deref(), Some("777888999"));
    assert!(ctx.is_cloud_thread("777888999"));
    assert!(!ctx.is_cloud_thread("0"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn threads_local_instant_and_merge_include_send2me_id_even_when_empty() {
    let dir = std::env::temp_dir().join(format!(
        "zaly_test_cloud_merge_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).unwrap();
    let cloud_id = "4511173271240897382";
    ctx.db.set_setting("send2me_id", cloud_id);
    ctx.db
        .remember_conversation(cloud_id, "Old Name", "", "user");

    let instant = threads_local_instant(&ctx);
    let th = instant
        .iter()
        .find(|t| t.id == cloud_id)
        .expect("cloud thread in instant list");
    assert!(th.cloud);
    assert_eq!(th.name, "My Documents");

    let mut out: Vec<Value> = Vec::new();
    merge_thread_sources(MergeSourcesInput {
        out: &mut out,
        last_by_thread: &HashMap::new(),
        unread: &HashSet::new(),
        watermarks: &HashMap::new(),
        registry: &[],
        db: &ctx.db,
        me_uid: "me999",
        names: &HashMap::new(),
        group_ids: &HashSet::new(),
    });
    let merged = out
        .iter()
        .find(|v| v["id"] == cloud_id)
        .expect("send2me_id included even with empty registry and ts=0");
    assert_eq!(merged["cloud"], true);
    assert_eq!(merged["name"], "My Documents");
    assert_eq!(merged["oa"], false);
    assert_eq!(merged["isFriend"], false);

    // Persisted authoritative Zalo name on a `cloud` row is preserved across local hydration.
    ctx.db
        .remember_conversation(cloud_id, "My Documents", "", "cloud");
    let instant_named = threads_local_instant(&ctx);
    let th_named = instant_named
        .iter()
        .find(|t| t.id == cloud_id)
        .expect("named cloud row");
    assert_eq!(th_named.name, "My Documents");

    // Legacy hardcoded name in older DBs normalizes cleanly to My Documents.
    ctx.db
        .remember_conversation(cloud_id, "Cloud của tôi", "", "cloud");
    let instant_legacy = threads_local_instant(&ctx);
    let th_legacy = instant_legacy
        .iter()
        .find(|t| t.id == cloud_id)
        .expect("legacy cloud row");
    assert_eq!(th_legacy.name, "My Documents");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn resolve_cloud_id_for_open_discovers_my_documents_rejects_spoof_and_falls_back_to_me_uid() {
    let dir = std::env::temp_dir().join(format!(
        "zaly_test_cloud_open_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let ctx = EngineContext::new_headless(dir.clone()).unwrap();
    {
        let mut g = ctx.ctx.lock().unwrap();
        g.uid = Some("888000111".to_string());
    }

    // 1. Official My Documents system profile (`t_m7e0gb8n8z`) with empty displayName still resolves
    //    and persists `send2me_id` + `conv_type = 'cloud'`, ignoring spoofed displayName entries.
    {
        let mut cache = ctx.friends_raw_cache.lock().unwrap();
        *cache = Some((
            std::time::Instant::now(),
            vec![
                json!({
                    "userId": "999999",
                    "displayName": "Cloud của tôi",
                    "username": "spoof_attacker",
                }),
                json!({
                    "userId": "4511173271240897382",
                    "displayName": "",
                    "username": "t_m7e0gb8n8z",
                }),
            ],
        ));
    }
    let resolved = resolve_cloud_id_for_open(&ctx)
        .await
        .expect("should discover official My Documents UID");
    assert_eq!(resolved, "4511173271240897382");
    assert_eq!(
        ctx.db.setting("send2me_id").as_deref(),
        Some("4511173271240897382")
    );
    assert_eq!(
        ctx.db
            .conversations()
            .into_iter()
            .find(|r| r.id == "4511173271240897382")
            .map(|r| (r.conv_type, r.name)),
        Some(("cloud".to_string(), "My Documents".to_string()))
    );

    // 2. Account without `t_m7e0gb8n8z` in friends falls back to own numeric `me_uid`
    //    without locking `send2me_id`.
    let dir2 = std::env::temp_dir().join(format!(
        "zaly_test_cloud_open_fb_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir2).unwrap();
    let ctx2 = EngineContext::new_headless(dir2.clone()).unwrap();
    {
        let mut g = ctx2.ctx.lock().unwrap();
        g.uid = Some("777666555".to_string());
    }
    {
        let mut cache = ctx2.friends_raw_cache.lock().unwrap();
        *cache = Some((
            std::time::Instant::now(),
            vec![json!({
                "userId": "999999",
                "displayName": "Cloud của tôi",
                "username": "spoof_attacker",
            })],
        ));
    }
    let fallback = resolve_cloud_id_for_open(&ctx2)
        .await
        .expect("should fall back to own me_uid");
    assert_eq!(fallback, "777666555");
    assert_eq!(ctx2.db.setting("send2me_id"), None);
    assert_eq!(
        ctx2.db
            .conversations()
            .into_iter()
            .find(|r| r.id == "777666555")
            .map(|r| r.conv_type),
        Some("cloud".to_string())
    );

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&dir2);
}
