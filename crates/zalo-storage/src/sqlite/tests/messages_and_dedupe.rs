//! Message caching, deduplication, deletion, recall, and call-log merge tests.

use serde_json::Value;

use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, ConversationLastUpdate, Db, SyncMsgRow};

fn count_messages(db: &Db, thread_id: &str) -> i64 {
    let conn = db.lock().expect("db lock");
    conn.query_row(
        "SELECT COUNT(*) FROM messages WHERE thread_id=?1",
        rusqlite::params![thread_id],
        |r| r.get(0),
    )
    .unwrap_or(0)
}

#[test]
fn cache_dedupe_and_history_shape() {
    let dir = TempDir::new("cache");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "xin chào",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "chat.text",
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "xin chào",
        ts: 2_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "chat.text",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "me",
        text: "chào An",
        ts: 3_000,
        msg_type: "chat.text",
        ..Default::default()
    }));
    assert_eq!(count_messages(&db, "u1"), 2);

    let page = db.history("u1", None, None, 10).expect("history");
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].text, "xin chào");
    assert_eq!(page[0].from, "them");
    assert_eq!(page[1].from, "me");
    assert_eq!(page[1].sender, "");

    let newer = db.history("u1", None, Some(1_500), 10).expect("after");
    assert_eq!(newer.len(), 1);
    assert_eq!(newer[0].text, "chào An");
}

#[test]
fn history_hides_deleted_messages_and_notice_and_decodes_actions() {
    let dir = TempDir::new("delete-decode");
    let db = Db::open(&dir.0).expect("open db");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "tin bị xoá global",
        ts: 1_000,
        msg_id: Some("9000000000001"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "tin bị xoá client",
        ts: 17_000,
        msg_id: Some("m2"),
        cli_msg_id: Some("987654321"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "Bình",
        text: "giữ lại",
        ts: 34_000,
        msg_id: Some("m3"),
        cli_msg_id: Some("c3"),
        msg_type: "webchat",
        ..Default::default()
    }));
    let del = r#"[{"actionType":0,"clientDelMsgId":987654321,"globalDelMsgId":9000000000001,"type":1,"uidFrom":1,"uidTo":2}]"#;
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "[Tin nhắn]",
        ts: 51_000,
        msg_id: Some("d1"),
        cli_msg_id: Some("dc1"),
        msg_type: "chat.delete",
        content: del,
        ..Default::default()
    }));
    let pin = serde_json::json!({
        "action": "msginfo.actionlist",
        "description": "",
        "params": serde_json::json!({
            "msg": {"vi": "%1$s đã ghim tin nhắn %2$s."},
            "highLightsV2": [{"dpn": "Dô La"}, {"dpn": "gì thế ku?"}]
        }).to_string()
    })
    .to_string();
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "[Tin nhắn]",
        ts: 68_000,
        msg_id: Some("p1"),
        cli_msg_id: Some("pc1"),
        msg_type: "webchat",
        content: &pin,
        ..Default::default()
    }));

    let deleted = db.deleted_msg_ids("u1");
    assert!(deleted.contains("9000000000001"));
    assert!(deleted.contains("987654321"));

    let page = db.history("u1", None, None, 20).expect("history");
    let texts: Vec<&str> = page.iter().map(|m| m.text.as_str()).collect();
    assert!(!texts.contains(&"tin bị xoá global"));
    assert!(!texts.contains(&"tin bị xoá client"));
    assert!(!texts.contains(&"[Tin nhắn]"));
    assert!(texts.contains(&"giữ lại"));
    assert!(texts.contains(&"Dô La đã ghim tin nhắn gì thế ku."));
    assert!(page.iter().all(|m| m.msg_type != "chat.delete"));
}

#[test]
fn delete_messages_by_ids_matches_global_or_client_id() {
    let dir = TempDir::new("delete-ids");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "a",
        ts: 1_000,
        msg_id: Some("g1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "b",
        ts: 17_000,
        msg_id: Some("g2"),
        cli_msg_id: Some("c2"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert_eq!(db.delete_messages_by_ids(&["g1".to_string()]), 1);
    assert_eq!(db.delete_messages_by_ids(&["c2".to_string()]), 1);
    assert_eq!(count_messages(&db, "u1"), 0);
}

#[test]
fn insert_sent_is_visible_in_history() {
    let dir = TempDir::new("sent");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.insert_sent("g1", "hello", 42));
    let page = db.history("g1", None, None, 10).expect("history");
    assert_eq!(page.len(), 1);
    assert_eq!(page[0].from, "me");
    assert_eq!(page[0].text, "hello");
}

#[test]
fn cache_message_dedupes_by_msg_id_and_prefers_decoded_text() {
    let dir = TempDir::new("dedupe");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t",
        direction: "me",
        sender: "A",
        text: "[Tin nhắn]",
        ts: 1000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        content: "{}",
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t",
        direction: "me",
        sender: "A",
        text: "A đã ghim tin nhắn B.",
        ts: 1200,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        content: "{}",
        ..Default::default()
    }));
    let rows = db.history("t", None, None, 10).expect("history");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "A đã ghim tin nhắn B.");
}

#[test]
fn open_cleans_duplicate_msg_ids_and_merges_reactions() {
    let dir = TempDir::new("dedupe2");
    {
        let db = Db::open(&dir.0).expect("open db");
        let conn = db.lock().expect("lock");
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, reactions)
             VALUES ('t','me','A','[Tệp]',1000,'m1',NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, reactions)
             VALUES ('t','me','A','file.pdf',1001,'m1','{\"/-heart\":[\"u1\"]}')",
            [],
        )
        .unwrap();
    }
    let db = Db::open(&dir.0).expect("reopen db");
    let rows = db.history("t", None, None, 10).expect("history");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].text, "file.pdf");
    assert_eq!(rows[0].reactions["/-heart"][0], "u1");
}

#[test]
fn cleanup_keeps_empty_msg_id_rows_and_merges_longest_content() {
    let dir = TempDir::new("dedupe3");
    {
        let db = Db::open(&dir.0).expect("open db");
        let conn = db.lock().expect("lock");
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, content)
             VALUES ('t','me','A','một',1000,'m1','{\"a\":1}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, content)
             VALUES ('t','me','A','một',1001,'m1','{\"a\":1,\"b\":2}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id)
             VALUES ('t','me','A','giữ một',2000,'')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id)
             VALUES ('t','me','A','giữ hai',2001,'')",
            [],
        )
        .unwrap();
    }
    let db = Db::open(&dir.0).expect("reopen db");
    let conn = db.lock().expect("lock");
    let dup: i64 = conn
        .query_row("SELECT COUNT(*) FROM messages WHERE msg_id='m1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(dup, 1);
    let content: String = conn
        .query_row("SELECT content FROM messages WHERE msg_id='m1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(content, "{\"a\":1,\"b\":2}");
    let empty: i64 = conn
        .query_row("SELECT COUNT(*) FROM messages WHERE msg_id=''", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(empty, 2);
}

#[test]
fn cache_message_distinct_msg_ids_within_15s_not_dropped() {
    let dir = TempDir::new("dedupe-15s");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        sender: "Me",
        text: "[Ảnh]",
        ts: 10_000,
        msg_id: Some("mid_1"),
        cli_msg_id: Some("cid_1"),
        msg_type: "chat.photo",
        content: "{\"href\":\"a.jpg\"}",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        sender: "Me",
        text: "[Ảnh]",
        ts: 11_500,
        msg_id: Some("mid_2"),
        cli_msg_id: Some("cid_2"),
        msg_type: "chat.photo",
        content: "{\"href\":\"b.jpg\"}",
        ..Default::default()
    }));
    let hist = db.history("t1", None, None, 20).expect("history");
    assert_eq!(hist.len(), 2);
}

#[test]
fn call_log_dedupes_by_call_id_and_preserves_duration() {
    let dir = TempDir::new("call-dedupe");
    let db = Db::open(&dir.0).expect("open db");
    let local_content = r#"{"action":"recommened.groupcall","title":"sendGroupCallMessage","description":"Cuộc gọi video nhóm","params":"{\"callId\":1448727589,\"groupId\":718482615,\"type\":1,\"duration\":45,\"isEnableCallback\":1}"}"#;
    assert!(db.cache_message(&CacheMessage {
        thread_id: "559422071561687871",
        direction: "me",
        text: "Cuộc gọi video nhóm",
        ts: 1_796_582_000_000,
        cli_msg_id: Some("grpcall-1448727589"),
        msg_type: "chat.recommended",
        content: local_content,
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "559422071561687871",
        direction: "me",
        text: "Cuộc gọi video nhóm",
        ts: 1_796_582_000_500,
        cli_msg_id: Some("grpcall-1448727589"),
        msg_type: "chat.recommended",
        content: local_content,
        ..Default::default()
    }));
    let server_content = r#"{"action":"recommened.groupcall","title":"sendGroupCallMessage","description":"Cuộc gọi nhóm","params":"{\"callId\":1448727589,\"type\":1}"}"#;
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "559422071561687871",
        direction: "me",
        text: "sendGroupCallMessage",
        ts: 1_796_582_001_000,
        msg_id: Some("78899001122"),
        cli_msg_id: Some("c-srv-1"),
        msg_type: "chat.recommended",
        content: server_content,
        ..Default::default()
    }));
    let hist = db.history("559422071561687871", None, None, 10).unwrap();
    assert_eq!(hist.len(), 1);
    assert_eq!(hist[0].msg_id, "78899001122");
    assert_eq!(Db::extract_call_duration(&hist[0].content), 45);
}

#[test]
fn delete_messages_by_ids_rolls_back_conversation_preview() {
    let dir = TempDir::new("del-preview");
    let db = Db::open(&dir.0).expect("open db");
    db.cache_message(&CacheMessage {
        thread_id: "cloud1",
        direction: "me",
        text: "Ảnh cũ",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "chat.photo",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "cloud1",
        direction: "me",
        text: "Ảnh mới xoá",
        ts: 2_000,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "chat.photo",
        ..Default::default()
    });
    db.update_conversation_last(ConversationLastUpdate {
        id: "cloud1",
        conv_type: "cloud",
        text: "Ảnh mới xoá",
        msg_type: "chat.photo",
        ts: 2_000,
        msg_id: "m2",
        cli_msg_id: "c2",
    });

    assert_eq!(db.delete_messages_by_ids(&["m2".to_string()]), 1);
    let conv = db
        .conversations()
        .into_iter()
        .find(|c| c.id == "cloud1")
        .expect("cloud1 exists");
    assert_eq!(conv.last_text, "Ảnh cũ");
    assert_eq!(conv.last_ts, 1_000);
}

#[test]
fn cache_message_dedupes_by_cli_msg_id_and_exact_ts_across_sources() {
    let dir = TempDir::new("dedupe-climid");
    let db = Db::open(&dir.0).expect("open db");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        text: "Chào @An",
        ts: 10_000,
        cli_msg_id: Some("cli_100"),
        msg_type: "webchat",
        content: r#"{"text":"Chào @An","quote":{"msg":"hi"}}"#,
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        text: "Chào @An",
        ts: 10_200,
        msg_id: Some("mid_100"),
        cli_msg_id: Some("cli_100"),
        msg_type: "webchat",
        content: r#"{"text":"Chào @An","mentions":[{"uid":"u2","pos":5,"len":3,"type":0}]}"#,
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "me",
        text: "Chào @An",
        ts: 10_250,
        msg_id: Some("mid_100"),
        cli_msg_id: Some("cli_100"),
        msg_type: "webchat",
        content: "{}",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Hẹn 8h nhé",
        ts: 20_000,
        msg_id: Some("mid_200a"),
        cli_msg_id: Some("cli_200a"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(!db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "Hẹn 8h nhé",
        ts: 20_000,
        msg_id: Some("mid_200b"),
        cli_msg_id: Some("cli_200b"),
        msg_type: "webchat",
        ..Default::default()
    }));

    let hist = db.history("t1", None, None, 20).expect("history");
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0].msg_id, "mid_100");
    let c0: Value = serde_json::from_str(&hist[0].content).unwrap();
    assert!(c0.get("quote").is_some());
    assert!(c0.get("mentions").is_some());
}

#[test]
fn save_sync_partition_batch_dedupes_by_cli_msg_id_and_exact_signature() {
    let dir = TempDir::new("sync-dedupe-climid");
    let db = Db::open(&dir.0).expect("open db");

    assert!(db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "Bình",
        text: "Báo cáo xong rồi",
        ts: 50_000,
        msg_id: Some("mid_ws_1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "g1",
        direction: "them",
        sender: "Bình",
        text: "[Ảnh]",
        ts: 51_000,
        msg_id: Some("mid_ws_2"),
        cli_msg_id: Some("c2"),
        msg_type: "chat.photo",
        content: r#"{"href":"https://cdn.zalo/photo1.jpg"}"#,
        ..Default::default()
    }));

    let rows = vec![
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            text: "Báo cáo xong rồi".into(),
            ts: 50_005,
            msg_id: Some("mid_ws_1".into()),
            cli_msg_id: Some("c1".into()),
            msg_type: "webchat".into(),
            ..Default::default()
        },
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            text: "Báo cáo xong rồi".into(),
            ts: 50_000,
            msg_id: Some("mid_sync_1b".into()),
            cli_msg_id: Some("c1_alt".into()),
            msg_type: "webchat".into(),
            ..Default::default()
        },
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            text: "[Ảnh]".into(),
            ts: 51_000,
            msg_id: Some("mid_sync_2".into()),
            cli_msg_id: Some("c2_alt".into()),
            msg_type: "chat.photo".into(),
            content: r#"{"href":"https://cdn.zalo/photo1.jpg"}"#.into(),
            ..Default::default()
        },
        SyncMsgRow {
            direction: "them".into(),
            sender: "Bình".into(),
            text: "[Ảnh]".into(),
            ts: 51_000,
            msg_id: Some("mid_sync_3".into()),
            cli_msg_id: Some("c3".into()),
            msg_type: "chat.photo".into(),
            content: r#"{"href":"https://cdn.zalo/photo2.jpg"}"#.into(),
            ..Default::default()
        },
    ];

    let inserted = db.save_sync_partition_batch("g1", &rows, None);
    assert_eq!(inserted, 1);
    let hist = db.history("g1", None, None, 20).expect("history");
    assert_eq!(hist.len(), 3);
}

#[test]
fn cleanup_duplicate_messages_merges_duplicate_cli_msg_id_rows() {
    let dir = TempDir::new("cleanup-climid");
    {
        let db = Db::open(&dir.0).expect("open db");
        let conn = db.lock().expect("lock");
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, cli_msg_id, msg_type, content, reactions)
             VALUES ('t1','me','','[Tin nhắn]',1000,NULL,'c99','webchat','{\"quote\":{\"msg\":\"q\"}}','{\"/-heart\":[\"u2\"]}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, cli_msg_id, msg_type, content, reactions)
             VALUES ('t1','me','','Tin đầy đủ hơn',1005,'m99','c99','webchat','{\"text\":\"Tin đầy đủ hơn\"}',NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, cli_msg_id, msg_type, content)
             VALUES ('t1','them','An','Tin A',2000,'m_a','0','webchat','')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts, msg_id, cli_msg_id, msg_type, content)
             VALUES ('t1','them','An','Tin B',2001,'m_b','0','webchat','')",
            [],
        )
        .unwrap();
    }
    let db = Db::open(&dir.0).expect("reopen db");
    let hist = db.history("t1", None, None, 20).expect("history");
    assert_eq!(hist.len(), 3);
    assert_eq!(hist[0].msg_id, "m99");
    assert_eq!(hist[0].text, "Tin đầy đủ hơn");
    assert_eq!(hist[0].reactions["/-heart"][0], "u2");
    let c0: Value = serde_json::from_str(&hist[0].content).unwrap();
    assert!(c0.get("quote").is_some());
}
