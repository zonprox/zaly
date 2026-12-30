//! Migrated core engine lifecycle, WS old-message/reaction, and full-cache-clear unit tests (`zalo-app/src/core.rs` + `api.rs`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use serde_json::{Value, json};
use zalo_domain::model::media::MediaArchive;
use zalo_domain::model::message::Message;
use zalo_domain::model::social::UserMini;
use zalo_domain::model::sticker::StickerHit;

use crate::{ZaloEngine, data_dir_from, old_message_cmd, old_reaction_cmd};

fn temp_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("zaly-engine-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn data_dir_prefers_xdg() {
    let p = data_dir_from(
        Some(PathBuf::from("/tmp/xdg")),
        Some(PathBuf::from("/home/u")),
    )
    .unwrap();
    assert_eq!(p, PathBuf::from("/tmp/xdg/vn.muoi.zaly"));
}

#[test]
fn data_dir_falls_back_to_home() {
    let p = data_dir_from(None, Some(PathBuf::from("/home/u"))).unwrap();
    assert_eq!(p, PathBuf::from("/home/u/.local/share/vn.muoi.zaly"));
}

#[test]
fn data_dir_requires_a_base() {
    assert!(data_dir_from(None, None).is_err());
    assert!(data_dir_from(Some(PathBuf::new()), Some(PathBuf::new())).is_err());
}

#[test]
fn old_reaction_cmd_picks_direct_or_group() {
    assert_eq!(old_reaction_cmd(false), 610);
    assert_eq!(old_reaction_cmd(true), 611);
}

#[test]
fn old_message_cmd_picks_direct_or_group() {
    assert_eq!(old_message_cmd(false), 510);
    assert_eq!(old_message_cmd(true), 511);
}

#[tokio::test]
async fn request_old_messages_sends_flat_payload_and_debounces() {
    let dir = temp_dir("old-msg");
    let engine = ZaloEngine::new_headless(dir.clone()).expect("ZaloEngine::new_headless");
    let ctx = engine.context();

    // Offline returns sent=false without recording a debounce timestamp.
    let off = ctx.request_old_messages(false).expect("offline returns Ok");
    assert!(!off.sent);

    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel();
    ctx.set_ws_out(ws_tx);

    // First call (1:1 -> cmd 510) sends flat JSON matching `open_queues`.
    let r1 = ctx.request_old_messages(false).expect("online Ok");
    assert!(r1.sent);
    assert_eq!(r1.cmd, 510);
    let (cmd, sub, body) = ws_rx.try_recv().expect("must receive WS cmd 510");
    assert_eq!((cmd, sub), (510, 1));
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["first"], true);
    assert_eq!(v["lastId"], "0");
    assert!(
        v["reqId"]
            .as_str()
            .is_some_and(|s| s.starts_with("old_510_"))
    );
    assert!(
        v.get("version").is_none(),
        "send_cmd attaches header automatically; payload must remain flat"
    );

    // Immediate repeated call of the same type (510) is debounced.
    let r2 = ctx.request_old_messages(false).expect("debounce Ok");
    assert!(!r2.sent);
    assert!(r2.debounced);
    assert!(ws_rx.try_recv().is_err());

    // Different type (group -> cmd 511) still sends normally.
    let r3 = ctx.request_old_messages(true).expect("group Ok");
    assert!(r3.sent);
    assert_eq!(r3.cmd, 511);
    let (gcmd, gsub, _) = ws_rx.try_recv().expect("must receive WS cmd 511");
    assert_eq!((gcmd, gsub), (511, 1));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn request_old_reactions_without_ws_reports_not_sent() {
    let dir = temp_dir("old-react-offline");
    let engine = ZaloEngine::new_headless(dir.clone()).expect("ZaloEngine::new_headless");
    let v = engine
        .context()
        .request_old_reactions("u1")
        .expect("offline returns Ok");
    assert!(!v.sent);
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn request_old_reactions_sends_flat_payload_and_debounces() {
    let dir = temp_dir("old-react-flat");
    let engine = ZaloEngine::new_headless(dir.clone()).expect("ZaloEngine::new_headless");
    let ctx = engine.context();
    let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel();
    ctx.set_ws_out(ws_tx);

    // 1:1 thread -> cmd 610, flat JSON payload (no double-wrapped version/cmd/data).
    let r1 = ctx.request_old_reactions("1000001").expect("online Ok");
    assert!(r1.sent);
    assert_eq!(r1.cmd, 610);
    let (cmd, sub, body) = ws_rx.try_recv().expect("must receive WS cmd 610");
    assert_eq!((cmd, sub), (610, 1));
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["first"], true);
    assert_eq!(v["lastId"], "0");
    assert_eq!(v["preIds"], json!([]));
    assert!(
        v["reqId"]
            .as_str()
            .is_some_and(|s| s.starts_with("old_react_610_")),
        "reqId={}",
        v["reqId"]
    );
    assert!(
        v.get("version").is_none() && v.get("data").is_none(),
        "send_cmd attaches the 4-byte header; body must be flat: {body}"
    );

    // Immediate repeated call with cmd 610 is debounced for 20s.
    let r2 = ctx.request_old_reactions("1000002").expect("debounced Ok");
    assert!(!r2.sent);
    assert!(r2.debounced);
    assert!(ws_rx.try_recv().is_err());

    // Group -> cmd 611 still sends normally, unaffected by the 610 debounce.
    ctx.db.merge_group_ids(&["511554024108118419".to_string()]);
    let r3 = ctx
        .request_old_reactions("511554024108118419")
        .expect("group Ok");
    assert!(r3.sent);
    assert_eq!(r3.cmd, 611);
    let (gcmd, gsub, gbody) = ws_rx.try_recv().expect("must receive WS cmd 611");
    assert_eq!((gcmd, gsub), (611, 1));
    let gv: Value = serde_json::from_str(&gbody).unwrap();
    assert!(
        gv["reqId"]
            .as_str()
            .is_some_and(|s| s.starts_with("old_react_611_"))
    );

    // Account reset must also clear the `old_react_req_last` debounce map.
    let (ws_tx2, mut ws_rx2) = tokio::sync::mpsc::unbounded_channel();
    ctx.reset_account_caches();
    ctx.set_ws_out(ws_tx2);
    let r4 = ctx
        .request_old_reactions("1000001")
        .expect("after reset Ok");
    assert!(r4.sent);
    assert!(ws_rx2.try_recv().is_ok());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn atomic_live_lifecycle_prevents_stuck_started_race() {
    let dir = temp_dir("live-lifecycle");
    let engine = ZaloEngine::new_headless(dir.clone()).expect("ZaloEngine::new_headless");
    let ctx = engine.context();

    // 1) Start generation 1; repeated call while running returns None (idempotent).
    let g1 = ctx.begin_live().expect("begin_live #1");
    assert_eq!(g1, 1);
    assert_eq!(ctx.current_live_generation(), g1);
    assert_eq!(ctx.begin_live(), None);

    let (ws_tx, _ws_rx) = tokio::sync::mpsc::unbounded_channel();
    ctx.set_ws_out(ws_tx);
    assert!(ctx.ws_ready());

    // 2) `stop_live()` immediately advances generation, clears `ws_out`, and lets a new `begin_live()` start.
    ctx.stop_live();
    assert!(!ctx.ws_ready());
    assert_ne!(
        ctx.current_live_generation(),
        g1,
        "stale WS loop checking current_live_generation() != g1 must exit immediately"
    );

    let g2 = ctx
        .begin_live()
        .expect("begin_live #2 must not block when g1 has not yet called end_live");
    assert!(g2 > g1);
    assert_eq!(ctx.current_live_generation(), g2);

    // 3) Late exit of old task calling `end_live(g1)` must not clear active `g2`.
    ctx.end_live(g1);
    assert_eq!(
        ctx.begin_live(),
        None,
        "g2 is still active; must not allow concurrent start"
    );
    assert_eq!(ctx.current_live_generation(), g2);

    // 4) Once g2 finishes, subsequent `begin_live` opens a new generation.
    ctx.end_live(g2);
    let g3 = ctx.begin_live().expect("begin_live #3 after g2 finishes");
    assert!(g3 > g2);
    ctx.end_live(g3);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn engine_creates_db_and_session_path() {
    let dir = temp_dir("core-db");
    let engine = ZaloEngine::new_headless(dir.clone()).expect("ZaloEngine::new_headless");
    assert!(dir.join("zaly.db").exists());
    assert_eq!(
        engine.context().session_path(),
        dir.join("session.json"),
        "session.json must reside inside data_dir"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn clear_all_caches_clears_every_instance_cache() {
    let dir = temp_dir("clear-caches");
    let engine = ZaloEngine::new_headless(dir.clone()).expect("ZaloEngine::new_headless");
    let ctx = engine.context();

    ctx.msg_caches
        .update_thread_msg_cache("t1", &[Message::default()]);
    ctx.msg_caches
        .put_older_page_cache("t1", 123, vec![Message::default()]);
    ctx.msg_caches
        .put_media_cache("t1", MediaArchive::default());
    ctx.presence_caches.user_mini.lock().unwrap().insert(
        "u1".into(),
        UserMini {
            name: "A".into(),
            avatar: String::new(),
        },
    );
    {
        let mut img_map = ctx.image_fetch_cache.entries.lock().unwrap();
        crate::media::image_fetch::img_record(
            &mut img_map,
            "https://cdn.zadn.vn/a.png#s",
            Some("zasset://localhost/thumb/a.png".into()),
            Instant::now(),
        );
    }
    ctx.sticker_caches
        .sprite_cache
        .lock()
        .unwrap()
        .insert(99, None);
    ctx.sticker_caches
        .emoji_cells
        .lock()
        .unwrap()
        .insert("1:2".into(), vec![1, 2, 3]);
    {
        let mut rt = ctx.sticker_caches.emoji_runtime.lock().unwrap();
        rt.sheet = Some(image::DynamicImage::new_rgba8(2, 2));
    }
    *ctx.sticker_caches.hello_cache.lock().unwrap() = Some(vec![StickerHit::default()]);
    ctx.sticker_caches
        .suggest_cache
        .lock()
        .unwrap()
        .insert("hi".into(), vec![StickerHit::default()]);
    {
        let mut lbl = ctx.msg_caches.labels_cache.lock().unwrap();
        lbl.version = 42;
        lbl.labels.clear();
    }
    engine
        .social()
        .note_friend_presence("u_presence_1", Some("online".into()));
    {
        let mut aux = ctx.msg_caches.aux_thread_cache.lock().unwrap();
        aux.me_uid = "u_prev".into();
        aux.pin_ids = vec!["p1".into()];
        aux.hidden_ids = vec!["h1".into()];
        aux.archived_ids = vec!["a1".into()];
        aux.pin_tab_by_id.insert("p1".into(), 2);
    }

    engine.clear_all_caches();

    assert!(ctx.msg_caches.thread_msg_cache.lock().unwrap().is_empty());
    assert!(ctx.msg_caches.older_page_cache.lock().unwrap().is_empty());
    assert!(ctx.msg_caches.thread_media_cache.lock().unwrap().is_empty());
    assert!(ctx.presence_caches.user_mini.lock().unwrap().is_empty());
    assert!(ctx.image_fetch_cache.entries.lock().unwrap().is_empty());
    assert!(ctx.presence_caches.last_online.lock().unwrap().is_empty());
    assert!(
        ctx.msg_caches
            .aux_thread_cache
            .lock()
            .unwrap()
            .me_uid
            .is_empty()
    );
    assert!(
        ctx.msg_caches
            .aux_thread_cache
            .lock()
            .unwrap()
            .pin_tab_by_id
            .is_empty()
    );
    assert_eq!(ctx.sticker_caches.sprite_cache.lock().unwrap().len(), 0);
    assert_eq!(ctx.sticker_caches.emoji_cells.lock().unwrap().len(), 0);
    assert!(
        ctx.sticker_caches
            .emoji_runtime
            .lock()
            .unwrap()
            .sheet
            .is_none()
    );
    assert!(ctx.sticker_caches.hello_cache.lock().unwrap().is_none());
    assert!(ctx.sticker_caches.suggest_cache.lock().unwrap().is_empty());
    {
        let lbl = ctx.msg_caches.labels_cache.lock().unwrap();
        assert_eq!(lbl.version, 0);
        assert!(!lbl.labels.is_empty());
    }

    let _ = std::fs::remove_dir_all(&dir);
}
