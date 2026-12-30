//! Maintenance, label repair, OA upgrade, content compaction, and local_msg_map tests.

use std::collections::HashSet;

use serde_json::Value;

use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, ConversationLastUpdate, Db, compact_message_content};

#[test]
fn local_msg_map_uses_latest_message_with_msg_id() {
    let dir = TempDir::new("map");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "một",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "chat.text",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u2",
        direction: "them",
        sender: "Bình",
        text: "hai",
        ts: 2_000,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "chat.text",
        ..Default::default()
    }));
    let map = db.local_msg_map();
    assert!(
        map.contains("\"u1\":\"m1\""),
        "local_msg_map missing u1: {map}"
    );
    assert!(
        map.contains("\"u2\":\"m2\""),
        "local_msg_map missing u2: {map}"
    );

    // Latest message lacks msgId -> omit cursor for incremental queries.
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "me",
        text: "ba",
        ts: 3_000,
        msg_type: "chat.text",
        ..Default::default()
    }));
    let map = db.local_msg_map();
    assert!(!map.contains("\"u1\""));
    assert!(map.contains("\"u2\":\"m2\""));
}

#[test]
fn upgrade_oa_conversations_from_messages_separates_oa_from_friends_and_ignores_stranger_text() {
    let dir = TempDir::new("upgrade-oa");
    let db = Db::open(&dir.0).expect("open db");

    db.remember_conversation("oa_zalo", "Zalo", "", "user");
    db.update_conversation_last(ConversationLastUpdate {
        id: "oa_zalo",
        conv_type: "user",
        text: "Login successful",
        msg_type: "chat.list.action",
        ts: 1000,
        msg_id: "m1",
        cli_msg_id: "c1",
    });

    db.remember_conversation("oa_msg", "Official Service", "", "unknown");
    db.cache_message(&CacheMessage {
        thread_id: "oa_msg",
        direction: "them",
        sender: "Official Service",
        text: "Welcome",
        ts: 1500,
        msg_id: Some("m1_oa"),
        cli_msg_id: Some("c1_oa"),
        msg_type: "chat.list.action",
        content: r#"{}"#,
        ..Default::default()
    });

    db.remember_conversation("friend_1", "Alice", "", "user");
    db.cache_message(&CacheMessage {
        thread_id: "friend_1",
        direction: "them",
        sender: "Alice",
        text: "Action card",
        ts: 3000,
        msg_id: Some("m3"),
        cli_msg_id: Some("c3"),
        msg_type: "chat.list.action",
        content: r#"{}"#,
        ..Default::default()
    });

    // Stranger attempting OA spoofing via free-text substrings must NEVER be promoted.
    db.remember_conversation("stranger_spoof", "Phisher", "", "user");
    db.cache_message(&CacheMessage {
        thread_id: "stranger_spoof",
        direction: "them",
        sender: "Phisher",
        text: "Check https://oa.zalo.me broadcastId",
        ts: 4000,
        msg_id: Some("m4"),
        cli_msg_id: Some("c4"),
        msg_type: "webchat",
        content: r#"{"oaId":"123","bizId":"456","zinstantdata_id":"x","href":"https://oa.zalo.me"}"#,
        ..Default::default()
    });

    let mut friends = HashSet::new();
    friends.insert("friend_1".to_string());

    let upgraded = db.upgrade_oa_conversations_from_messages(&friends);
    assert_eq!(upgraded, 2);

    let convs = db.conversations();
    assert_eq!(
        convs.iter().find(|c| c.id == "oa_zalo").unwrap().conv_type,
        "oa"
    );
    assert_eq!(
        convs.iter().find(|c| c.id == "oa_msg").unwrap().conv_type,
        "oa"
    );
    assert_eq!(
        convs.iter().find(|c| c.id == "friend_1").unwrap().conv_type,
        "user"
    );
    assert_eq!(
        convs
            .iter()
            .find(|c| c.id == "stranger_spoof")
            .unwrap()
            .conv_type,
        "user"
    );
}

#[test]
fn cleanup_recalled_notices_updates_conversation_last_text() {
    let dir = TempDir::new("cleanup-recalled-last-text");
    {
        let db = Db::open(&dir.0).expect("open db");
        db.remember_conversation("t_undo", "An", "", "user");
        db.update_conversation_last(ConversationLastUpdate {
            id: "t_undo",
            conv_type: "user",
            text: "Nội dung gốc",
            msg_type: "webchat",
            ts: 1000,
            msg_id: "991001",
            cli_msg_id: "c991",
        });
        db.cache_message(&CacheMessage {
            thread_id: "t_undo",
            direction: "them",
            sender: "An",
            text: "Nội dung gốc",
            ts: 1000,
            msg_id: Some("991001"),
            cli_msg_id: Some("c991"),
            msg_type: "webchat",
            ..Default::default()
        });
        db.cache_message(&CacheMessage {
            thread_id: "t_undo",
            direction: "them",
            sender: "An",
            text: "[Tin nhắn]",
            ts: 2000,
            msg_id: Some("991002"),
            cli_msg_id: Some("c992"),
            msg_type: "chat.undo",
            content: r#"{"content":{"globalMsgId":991001,"cliMsgId":0,"deleteMsg":0}}"#,
            ..Default::default()
        });
    }
    let db = Db::open(&dir.0).expect("reopen db");
    let conv = db
        .conversations()
        .into_iter()
        .find(|c| c.id == "t_undo")
        .expect("conversation t_undo");
    assert_eq!(conv.last_text, "Tin nhắn đã được thu hồi");
}

#[test]
fn wipe_all_clears_sync_watermarks() {
    let dir = TempDir::new("wipe-watermarks");
    let db = Db::open(&dir.0).expect("open db");
    db.upsert_sync_watermark("oneone/ABC", "u1", 100, 200, true);
    assert_eq!(db.get_sync_watermarks().len(), 1);
    db.wipe_all().expect("wipe_all");
    assert!(db.get_sync_watermarks().is_empty());
}

#[test]
fn latest_sender_meta_batch_resolves_names_and_skips_deleted() {
    let dir = TempDir::new("sender-meta-batch");
    let db = Db::open(&dir.0).expect("open db");
    db.remember_user("u_an", "Nguyễn An");
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "u_an",
        text: "Chào nhóm",
        ts: 1000,
        msg_id: Some("m1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "u_other",
        text: "Tin sẽ xoá",
        ts: 2000,
        msg_id: Some("m2"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "u_other",
        ts: 2100,
        msg_id: Some("m3"),
        msg_type: "chat.delete",
        content: r#"[{"globalDelMsgId": "m2"}]"#,
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "g2",
        direction: "me",
        text: "Mình gửi",
        ts: 3000,
        msg_id: Some("m4"),
        msg_type: "webchat",
        ..Default::default()
    });

    let names = db.user_names();
    let tids = vec!["g1".to_string(), "g2".to_string(), "g_empty".to_string()];
    let batch = db.latest_sender_meta_batch(&tids, &names);
    assert_eq!(batch.get("g1"), Some(&(false, "Nguyễn An".to_string())));
    assert_eq!(batch.get("g2"), Some(&(true, String::new())));
    assert!(!batch.contains_key("g_empty"));
}

#[test]
fn switch_account_same_path_short_circuits_and_indexes_updated() {
    let dir = TempDir::new("switch-same-path");
    let db = Db::open_for_account(&dir.0, "5555").expect("open acct 5555");
    {
        let conn = db.lock().unwrap();
        let has_redundant: i64 = conn
            .query_row(
                "SELECT COUNT(1) FROM sqlite_master WHERE type='index' AND name='idx_messages_thread'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_redundant, 0);
        let has_msgid: i64 = conn
            .query_row(
                "SELECT COUNT(1) FROM sqlite_master WHERE type='index' AND name='idx_messages_msgid_only'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_msgid, 1);
        let has_climid: i64 = conn
            .query_row(
                "SELECT COUNT(1) FROM sqlite_master WHERE type='index' AND name='idx_messages_climid_only'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_climid, 1);
        conn.execute_batch(
            "CREATE TEMP TABLE _same_conn_probe (v INTEGER); INSERT INTO _same_conn_probe VALUES (42);",
        )
        .expect("create temp probe");
    }
    db.switch_account(&dir.0, "5555")
        .expect("same-path short-circuit");
    {
        let conn = db.lock().unwrap();
        let v: i64 = conn
            .query_row("SELECT v FROM _same_conn_probe LIMIT 1", [], |r| r.get(0))
            .expect("temp table preserved across same-path switch_account");
        assert_eq!(v, 42);
    }
    db.shrink_memory();
}

#[test]
fn compact_message_content_strips_telemetry_keeps_mentions_decor_and_quote() {
    let telemetry = r#"{"propertyExt":{"ext":"{\"shouldParseLinkOrContact\":1}","type":1}}"#;
    assert_eq!(compact_message_content(telemetry), "");

    let with_quote = r#"{"propertyExt":{"ext":"{\"shouldParseLinkOrContact\":0}","type":1},"quote":{"msg":"hi"}}"#;
    let q = compact_message_content(with_quote);
    assert!(!q.contains("propertyExt"));
    assert!(q.contains("\"quote\""));

    let with_mentions = r#"{"propertyExt":{"mentions":"[{\"uid\":\"1\",\"pos\":0,\"len\":3}]"}}"#;
    assert_eq!(compact_message_content(with_mentions), with_mentions);

    let with_decor = r#"{"propertyExt":{"ext":"{\"decorInfo\":{\"style\":1}}"}}"#;
    assert_eq!(compact_message_content(with_decor), with_decor);
}

#[test]
fn optimize_storage_if_needed_runs_once_and_preserves_messages() {
    let dir = TempDir::new("db-opt-v2");
    let db = Db::open(&dir.0.join("z.db")).unwrap();
    {
        let conn = db.lock().unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, cli_msg_id, msg_type, content)
             VALUES ('t1', 'in', 'A', 'hello', 1000, 'm1', 'c1', 'webchat', '{\"propertyExt\":{\"ext\":\"{\\\"shouldParseLinkOrContact\\\":1}\",\"type\":1}}')",
            [],
        )
        .unwrap();
    }
    assert!(db.optimize_storage_if_needed().is_some());
    assert!(db.optimize_storage_if_needed().is_none());
    let (cnt, content): (i64, String) = db
        .with_read(|c| {
            c.query_row(
                "SELECT COUNT(*), COALESCE(MAX(content),'') FROM messages WHERE thread_id='t1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
        })
        .unwrap()
        .unwrap();
    assert_eq!(cnt, 1);
    assert_eq!(content, "");
}

#[test]
fn local_msg_map_caps_recent_threads_and_byte_budget() {
    let dir = TempDir::new("db-lmm-cap");
    let db = Db::open(&dir.0.join("z.db")).unwrap();
    for i in 1..=120usize {
        let tid = format!("22361031018426{i:04}");
        let mid = format!("7890123456{i:04}");
        db.cache_message(&CacheMessage {
            thread_id: &tid,
            direction: "them",
            sender: "U",
            text: "hi",
            ts: (i as i64) * 1000,
            msg_id: Some(&mid),
            msg_type: "webchat",
            ..Default::default()
        });
    }
    let (json, ts_map) =
        db.local_latest_ts_and_msg_map(Db::LOCAL_MSG_MAP_MAX_THREADS, Db::LOCAL_MSG_MAP_MAX_BYTES);
    assert_eq!(ts_map.len(), 120);
    assert!(json.len() <= Db::LOCAL_MSG_MAP_MAX_BYTES);
    let parsed: serde_json::Map<String, Value> = serde_json::from_str(&json).unwrap();
    assert!(parsed.len() <= Db::LOCAL_MSG_MAP_MAX_THREADS);
    assert!(!parsed.is_empty());
    assert!(parsed.contains_key("223610310184260120"));
    assert!(!parsed.contains_key("223610310184260001"));
}
