//! Migrated `#[ignore]` live diagnostic / probe tests (`crates/zalo-app/src/chat.rs`).

use std::collections::HashMap;

use serde_json::{Value, json};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use crate::ZaloEngine;
use crate::messaging::moderation;
use crate::messaging::receipts;

#[tokio::test]
#[ignore]
async fn live_verify_threads_oa_cloud_and_groups() {
    let dir = crate::default_data_dir().expect("data_dir");
    let engine = ZaloEngine::new_headless(dir).expect("engine");
    let sess = engine.session().session_status().await;
    if !sess.logged_in {
        println!("[live_verify] skipped: session not logged in");
        return;
    }
    let threads = engine.messaging().threads().await.expect("threads()");
    println!("[live_verify] threads count = {}", threads.len());
    let oa = threads.iter().filter(|t| t.oa).count();
    let cloud = threads.iter().filter(|t| t.cloud).count();
    let grp = threads.iter().filter(|t| t.group).count();
    println!("[live_verify] oa={oa} cloud={cloud} groups={grp}");

    let friends = engine
        .social()
        .friends_list()
        .await
        .expect("friends_list()");
    assert!(!friends.is_empty(), "friends_list() returned empty");

    if let Some(g) = threads.iter().find(|t| t.group) {
        let ginfo = engine.social().group_info(&g.id).await;
        println!(
            "[live_verify] sample group id={} members={}",
            g.id,
            ginfo.members.len()
        );
        assert!(
            !ginfo.members.is_empty(),
            "group_info({}) returned 0 members",
            g.id
        );
    }
}

#[tokio::test]
#[ignore]
async fn live_audit_all_apis() {
    let dir = crate::default_data_dir().expect("data_dir");
    let engine = ZaloEngine::new_headless(dir).expect("engine");
    let sess = engine.session().session_status().await;
    if !sess.logged_in {
        println!("[live_audit] skipped: not logged in");
        return;
    }
    let hello = engine.stickers().greeting_stickers().await;
    if hello.len() >= 2 {
        assert_ne!(hello[0].id, hello[1].id);
        let u0 = zalo_domain::model::sticker::sticker_url(hello[0].id, 130);
        let u1 = zalo_domain::model::sticker::sticker_url(hello[1].id, 130);
        let p0 = engine.media().photo_thumb(&u0, 130).await.expect("thumb 0");
        let p1 = engine.media().photo_thumb(&u1, 130).await.expect("thumb 1");
        assert_ne!(p0, p1, "sticker cache paths MUST differ for distinct eids");
    }
    let _ = engine.stickers().my_sticker_packs().await;
    let _ = engine.stickers().sticker_pack_detail(12045).await;
    let _ = engine.stickers().gif_trending().await;
    let _ = engine.stickers().gif_search("hello").await;
    let _ = engine.productivity().todo_list().await;

    let threads = engine.messaging().threads().await.expect("threads");
    if let Some(t) = threads.iter().find(|t| !t.cloud && !t.oa) {
        let seen_res = engine.messaging().mark_seen(&t.id, false, false).await;
        assert!(seen_res.is_ok(), "mark_seen({}) failed: {seen_res:?}", t.id);
    }
}

#[tokio::test]
#[ignore]
async fn live_smoke_all_apis() {
    let dir = crate::default_data_dir().expect("data_dir");
    let engine = ZaloEngine::new_headless(dir).expect("engine");
    let sess = engine.session().session_status().await;
    if !sess.logged_in {
        println!("[smoke] skipped: not logged in");
        return;
    }
    let threads = engine.messaging().threads().await.expect("threads()");
    assert!(!threads.is_empty(), "threads() must not be empty");
    let _ = moderation::get_aliases(engine.context()).await;
    let _ = engine
        .social()
        .refresh_friends_presence_batch(Vec::new())
        .await;
    let _ = engine
        .messaging()
        .parse_link_preview("https://zalo.me")
        .await;
    let _ = engine.productivity().todo_list().await;
    let _ = moderation::get_archived_conversations(engine.context()).await;
    let _ = engine.productivity().refresh_labels().await;
    let _ = moderation::get_pin_conversations(engine.context()).await;
    let _ = moderation::get_mute(engine.context()).await;
    let _ = receipts::get_last_seen_bulk(engine.context(), &[], &[]).await;
}

#[tokio::test]
#[ignore]
async fn live_probe_all_apis() {
    let dir = crate::default_data_dir().expect("data_dir");
    let engine = ZaloEngine::new_headless(dir).expect("engine");
    let report = engine.diagnostics().probe_all_apis().await;
    let checks = report["checks"].as_array().expect("checks array");
    for c in checks {
        let ok = c["ok"].as_bool() == Some(true);
        let status = if ok { "OK  " } else { "FAIL" };
        println!(
            "[api-probe] {status} {:28} {:>4}ms  {}",
            c["name"].as_str().unwrap_or(""),
            c["ms"].as_u64().unwrap_or(0),
            c["detail"].as_str().unwrap_or("")
        );
    }
    let passed = report["passed"].as_u64().unwrap_or(0);
    let total = report["total"].as_u64().unwrap_or(0);
    let failed = report["failed"].as_u64().unwrap_or(0);
    println!("[api-probe] SUMMARY: {passed}/{total} passed (failed={failed})");
    assert_eq!(failed, 0, "API probe had {failed} failures");
}

#[tokio::test]
#[ignore]
async fn live_inspect_recommendsv2_raw() {
    let dir = crate::default_data_dir().expect("data_dir");
    let engine = ZaloEngine::new_headless(dir).expect("engine");
    let sess = engine.session().session_status().await;
    if !sess.logged_in {
        println!("[recommendsv2] skipped: not logged in");
        return;
    }
    let parts = engine.context().session_parts().expect("session_parts");
    let mut ctx: Context = parts.ctx;
    ctx.api_type = PC_API_TYPE;
    ctx.api_version = PC_API_VERSION;
    let host =
        zalo_protocol::http::resolve_host(&engine.context().service_map_value(), &["friend"])
            .unwrap_or_else(|| "https://tt-friend-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &ctx,
        &parts.secret,
        &host,
        "/api/friend/recommendsv2/list",
        &json!({ "imei": parts.imei }),
        Some(&parts.cookies),
    )
    .await
    .expect("recommendsv2/list");
    let items = resp
        .pointer("/data/recommItems")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut type_counts: HashMap<(i64, i64), usize> = HashMap::new();
    for it in &items {
        let outer = it.get("recommType").and_then(Value::as_i64).unwrap_or(-1);
        let inner = it
            .pointer("/dataInfo/recommType")
            .and_then(Value::as_i64)
            .unwrap_or(-1);
        *type_counts.entry((outer, inner)).or_default() += 1;
    }
    println!("[recommendsv2] (outer_type, inner_type) counts = {type_counts:?}");
}

#[tokio::test]
#[ignore]
async fn live_inspect_get_mute_shape() {
    let dir = crate::default_data_dir().expect("data_dir");
    let engine = ZaloEngine::new_headless(dir).expect("engine");
    let sess = engine.session().session_status().await;
    if !sess.logged_in {
        println!("[get_mute] not logged in");
        return;
    }
    let v = moderation::get_mute(engine.context())
        .await
        .expect("get_mute");
    println!("[get_mute] raw={v}");
}
