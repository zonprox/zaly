//! Schema, conversation registry, unread watermark, globalId migration, and wipe tests.

use crate::sqlite::testutil::TempDir;
use crate::sqlite::{CacheMessage, ConversationLastUpdate, Db};

#[test]
fn remember_user_and_history_reaction_users() {
    let dir = TempDir::new("reaction-user-names");
    let db = Db::open(&dir.0).expect("open db");
    db.remember_user("u1", "An");
    db.remember_user("u2", "  ");
    db.remember_user("", "Nobody");
    db.remember_user("u1", "An Mới");
    let names = db.user_names();
    assert_eq!(names.get("u1").map(String::as_str), Some("An Mới"));
    assert!(!names.contains_key("u2"));

    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "hi",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "chat.text",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "Bình",
        text: "hello",
        ts: 1_100,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "chat.text",
        ..Default::default()
    });
    db.apply_reaction("m1", "❤", "u1", false);
    db.apply_reaction("m1", "❤", "u2", false);

    let rows = db.history("t1", None, None, 10).expect("history");
    assert_eq!(rows.len(), 2);
    let row = rows.iter().find(|r| r.msg_id == "m1").expect("m1");
    assert_eq!(
        row.reaction_users.get("u1").map(String::as_str),
        Some("An Mới")
    );
    assert_eq!(row.reaction_users.get("u2").map(String::as_str), Some(""));
    let row2 = rows.iter().find(|r| r.msg_id == "m2").expect("m2");
    assert!(row2.reaction_users.is_empty());
}

#[test]
fn toggle_starred_roundtrip() {
    let dir = TempDir::new("star");
    let db = Db::open(&dir.0).expect("open db");
    assert_eq!(db.toggle_starred("u1", 1, "x"), None);
    db.cache_message(&CacheMessage {
        thread_id: "u1",
        direction: "them",
        sender: "An",
        text: "hay",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "chat.text",
        ..Default::default()
    });
    assert_eq!(db.toggle_starred("u1", 1_000, "hay"), Some(true));
    assert_eq!(db.toggle_starred("u1", 1_000, "hay"), Some(false));
    let hist = db
        .history("u1", Some(1_000_000), None, 10)
        .expect("history");
    assert_eq!(hist.len(), 1);
    assert!(!hist[0].starred);
}

#[test]
fn schema_is_created_and_columns_exist() {
    let dir = TempDir::new("schema");
    let db = Db::open(&dir.0).expect("open db");
    let conn = db.conn.lock().unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap();
    let tables: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .flatten()
        .collect();
    assert!(tables.iter().any(|t| t == "messages"));
    assert!(tables.iter().any(|t| t == "settings"));
    assert!(tables.iter().any(|t| t == "user_names"));
    assert!(
        tables.iter().any(|t| t == "conversations"),
        "conversations registry must exist immediately on open"
    );
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(conversations)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .flatten()
        .collect();
    for col in [
        "id",
        "name",
        "avatar",
        "conv_type",
        "hidden",
        "muted",
        "pinned",
        "unread",
        "last_ts",
        "last_msg_id",
        "last_cli_msg_id",
        "last_text",
        "last_msg_type",
        "updated_at",
        "last_seen_ts",
        "last_seen_msg_id",
    ] {
        assert!(cols.iter().any(|c| c == col), "missing column {col}");
    }
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(messages)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .flatten()
        .collect();
    for col in ["msg_id", "msg_type", "content"] {
        assert!(cols.iter().any(|c| c == col), "missing column {col}");
    }
}

#[test]
fn conversation_registry_roundtrip_and_upgrade_rules() {
    let dir = TempDir::new("registry");
    let db = Db::open(&dir.0).expect("open db");
    assert!(db.conversations().is_empty());

    db.remember_conversation("", "X", "", "user");
    db.remember_conversation("0", "X", "", "user");
    assert!(db.conversations().is_empty());

    db.remember_conversation("u1", "An", "av.png", "user");
    db.remember_conversation("u1", "", "", "");
    db.remember_conversation("u1", "", "", "oa");
    db.remember_conversation("u1", "", "", "user");
    let rows = db.conversations();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, "An");
    assert_eq!(rows[0].avatar, "av.png");
    assert_eq!(rows[0].conv_type, "oa");
    assert!(!rows[0].hidden);

    db.set_conversation_flags("u1", Some(true), None, None, Some(4));
    db.set_conversation_flags("u1", None, Some(true), None, None);
    let rows = db.conversations();
    assert!(rows[0].hidden);
    assert!(rows[0].muted);
    assert!(!rows[0].pinned);
    assert_eq!(rows[0].unread, 4);
    db.set_conversation_flags("hidden9", Some(true), None, None, None);
    assert_eq!(db.conversations().len(), 2);
}

#[test]
fn open_thread_clears_unread_and_advances_watermark() {
    let dir = TempDir::new("read-watermark");
    let db = Db::open(&dir.0).expect("open db");
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "một",
        ts: 1_000,
        msg_id: Some("m1"),
        cli_msg_id: Some("c1"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "hai",
        ts: 2_000,
        msg_id: Some("m2"),
        cli_msg_id: Some("c2"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "ba",
        ts: 3_000,
        msg_id: Some("m3"),
        cli_msg_id: Some("c3"),
        msg_type: "webchat",
        ..Default::default()
    });
    db.update_conversation_last(ConversationLastUpdate {
        id: "t1",
        conv_type: "user",
        text: "ba",
        msg_type: "webchat",
        ts: 3_000,
        msg_id: "m3",
        cli_msg_id: "c3",
    });
    assert!(db.bump_unread("t1", 1_000));
    assert!(db.bump_unread("t1", 2_000));
    assert!(db.bump_unread("t1", 3_000));
    let row = &db.conversations()[0];
    assert_eq!(row.unread, 3);

    db.mark_thread_read("t1");
    let row = &db.conversations()[0];
    assert_eq!(row.unread, 0);
    assert_eq!(row.last_seen_ts, 3_000);
    assert_eq!(row.last_seen_msg_id, "m3");
    assert!(!db.bump_unread("t1", 500));
    assert!(db.cache_message(&CacheMessage {
        thread_id: "t1",
        direction: "them",
        sender: "An",
        text: "bốn",
        ts: 4_000,
        msg_id: Some("m4"),
        cli_msg_id: Some("c4"),
        msg_type: "webchat",
        ..Default::default()
    }));
    assert!(db.bump_unread("t1", 4_000));
    let row = &db.conversations()[0];
    assert_eq!(row.unread, 1);
    assert_eq!(db.count_unread_after("t1", 3_000), 1);
    assert_eq!(db.msg_ts_by_id("t1", "m2"), Some(2_000));
    assert_eq!(db.count_unread_after("", 0), 0);
    assert_eq!(db.msg_ts_by_id("t1", ""), None);
}

#[test]
fn unread_persists_across_app_restart() {
    let dir = TempDir::new("unread-restart");
    {
        let db = Db::open(&dir.0).expect("open db 1");
        for (ts, mid) in [(1_000i64, "m1"), (2_000, "m2"), (3_000, "m3")] {
            db.cache_message(&CacheMessage {
                thread_id: "t9",
                direction: "them",
                sender: "An",
                text: "tin",
                ts,
                msg_id: Some(mid),
                msg_type: "webchat",
                ..Default::default()
            });
            db.update_conversation_last(ConversationLastUpdate {
                id: "t9",
                conv_type: "user",
                text: "tin",
                msg_type: "webchat",
                ts,
                msg_id: mid,
                cli_msg_id: "",
            });
            db.bump_unread("t9", ts);
        }
    }
    let db = Db::open(&dir.0).expect("open db 2");
    let row = db
        .conversations()
        .into_iter()
        .find(|r| r.id == "t9")
        .expect("registry row kept");
    assert_eq!(row.unread, 3);
    db.mark_thread_read("t9");
    drop(db);
    let db = Db::open(&dir.0).expect("open db 3");
    let row = db
        .conversations()
        .into_iter()
        .find(|r| r.id == "t9")
        .expect("registry row kept");
    assert_eq!(row.unread, 0);
    assert_eq!(row.last_seen_ts, 3_000);
    assert_eq!(row.last_seen_msg_id, "m3");
}

#[test]
fn conversation_last_message_does_not_regress() {
    let dir = TempDir::new("registry-last");
    let db = Db::open(&dir.0).expect("open db");
    db.update_conversation_last(ConversationLastUpdate {
        id: "u1",
        conv_type: "user",
        text: "tin mới",
        msg_type: "webchat",
        ts: 5_000,
        msg_id: "m9",
        cli_msg_id: "c9",
    });
    db.update_conversation_last(ConversationLastUpdate {
        id: "u1",
        conv_type: "user",
        text: "tin cũ",
        msg_type: "webchat",
        ts: 4_000,
        msg_id: "m1",
        cli_msg_id: "c1",
    });
    let rows = db.conversations();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].last_text, "tin mới");
    assert_eq!(rows[0].last_ts, 5_000);
    assert_eq!(rows[0].last_msg_id, "m9");

    db.update_conversation_last(ConversationLastUpdate {
        id: "u1",
        conv_type: "",
        text: "",
        msg_type: "",
        ts: 6_000,
        msg_id: "",
        cli_msg_id: "",
    });
    let rows = db.conversations();
    assert_eq!(rows[0].last_text, "tin mới");
    assert_eq!(rows[0].last_ts, 6_000);

    db.update_conversation_last(ConversationLastUpdate {
        id: "u1",
        conv_type: "user",
        text: "bản rõ hơn",
        msg_type: "webchat",
        ts: 6_000,
        msg_id: "m10",
        cli_msg_id: "",
    });
    let rows = db.conversations();
    assert_eq!(rows[0].last_text, "bản rõ hơn");
    assert_eq!(rows[0].last_msg_id, "m10");
}

#[test]
fn migrate_global_ids_moves_and_merges_registry_rows() {
    let dir = TempDir::new("registry-migrate");
    let db = Db::open(&dir.0).expect("open db");
    let gid1 = "A1B2C3D4E5F6G7H8I9J0K1L2M3N4O5P1";
    let gid2 = "A1B2C3D4E5F6G7H8I9J0K1L2M3N4O5P2";
    let me_g = "A1B2C3D4E5F6G7H8I9J0K1L2M3N4O5P9";

    db.remember_conversation(gid1, "Old Friend", "", "unknown");
    db.update_conversation_last(ConversationLastUpdate {
        id: gid1,
        conv_type: "user",
        text: "hello",
        msg_type: "webchat",
        ts: 7_000,
        msg_id: "m1",
        cli_msg_id: "",
    });
    db.migrate_global_ids(&[(gid1.into(), "u1".into(), "An".into())], me_g);
    let rows = db.conversations();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "u1");
    assert_eq!(rows[0].last_text, "hello");
    assert_eq!(rows[0].conv_type, "user");

    db.remember_conversation(gid2, "", "", "unknown");
    db.set_conversation_flags(gid2, Some(true), None, None, None);
    db.update_conversation_last(ConversationLastUpdate {
        id: gid2,
        conv_type: "unknown",
        text: "tin gid",
        msg_type: "webchat",
        ts: 9_000,
        msg_id: "",
        cli_msg_id: "",
    });
    db.remember_conversation("u2", "Binh", "", "user");
    db.update_conversation_last(ConversationLastUpdate {
        id: "u2",
        conv_type: "user",
        text: "tin uid",
        msg_type: "webchat",
        ts: 8_000,
        msg_id: "",
        cli_msg_id: "",
    });
    db.migrate_global_ids(&[(gid2.into(), "u2".into(), "Binh".into())], me_g);
    let rows = db.conversations();
    assert_eq!(rows.len(), 2);
    let u2 = rows.iter().find(|r| r.id == "u2").expect("u2");
    assert_eq!(u2.last_text, "tin gid");
    assert!(u2.hidden);
    assert!(rows.iter().all(|r| r.id != gid2));

    db.remember_conversation(me_g, "", "", "unknown");
    db.migrate_global_ids(&[], me_g);
    let rows = db.conversations();
    assert_eq!(
        rows.iter()
            .find(|r| r.id == me_g)
            .map(|r| r.conv_type.as_str()),
        Some("cloud")
    );
}

#[test]
fn wipe_messages_keeps_registry_identity_wipe_all_removes_it() {
    let dir = TempDir::new("registry-wipe");
    let db = Db::open(&dir.0).expect("open db");
    db.remember_conversation("u1", "An", "a.png", "user");
    db.set_conversation_flags("u1", Some(true), None, Some(true), Some(3));
    db.update_conversation_last(ConversationLastUpdate {
        id: "u1",
        conv_type: "user",
        text: "hello",
        msg_type: "webchat",
        ts: 5_000,
        msg_id: "m1",
        cli_msg_id: "",
    });
    db.insert_sent("u1", "hello", 5_000);

    db.wipe_messages().expect("wipe messages");
    let rows = db.conversations();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].hidden);
    assert!(rows[0].pinned);
    assert_eq!(rows[0].last_text, "");
    assert_eq!(rows[0].last_ts, 0);
    assert_eq!(rows[0].unread, 0);

    db.wipe_all().expect("wipe all");
    assert!(db.conversations().is_empty());
}

#[test]
fn remember_user_and_lookup_meta_ignore_numeric_uid_placeholders() {
    let dir = TempDir::new("remember-user-placeholders");
    let db = Db::open(&dir.0).expect("open db");

    // Numeric and truncated placeholders must never be written to user_names.
    db.remember_user("1234567890", "1234567890");
    db.remember_user("1234567890", "123456…");
    db.remember_user("1234567890", "UID 1234567890");
    assert!(!db.user_names().contains_key("1234567890"));

    // Valid name is stored and cannot be overwritten by a numeric placeholder.
    db.remember_user("1234567890", "Minh");
    db.remember_user("1234567890", "1234567890");
    assert_eq!(
        db.user_names().get("1234567890").map(String::as_str),
        Some("Minh")
    );

    // Even if a conversation row has a numeric UID placeholder as name, lookup_user_meta falls
    // back to the real name in user_names instead of returning the numeric ID.
    db.remember_conversation(
        "1234567890",
        "1234567890",
        "https://ava.zdn.vn/a.jpg",
        "user",
    );
    let (name, avatar) = db.lookup_user_meta("1234567890");
    assert_eq!(name, "Minh");
    assert_eq!(avatar, "https://ava.zdn.vn/a.jpg");
}

#[test]
fn is_conversation_group_and_remove_group_id_handle_both_sources() {
    let dir = TempDir::new("is-conv-group");
    let db = Db::open(&dir.0).expect("open db");

    assert!(!db.is_conversation_group(""));
    assert!(!db.is_conversation_group("0"));
    assert!(!db.is_conversation_group("g_missing"));

    // Group registered only in group_ids.
    db.merge_group_ids(&["g100".into(), "g200".into()]);
    assert!(db.is_conversation_group("g100"));
    assert!(db.is_conversation_group("g200"));

    // Group registered only in conversations table (`conv_type = 'group'`).
    db.remember_conversation("g300", "Team", "", "group");
    assert!(db.is_conversation_group("g300"));

    // Direct user conversation is not a group.
    db.remember_conversation("u400", "Peer", "", "user");
    assert!(!db.is_conversation_group("u400"));

    // Removing from group_ids drops g100 while preserving g200.
    db.remove_group_id("g100");
    assert!(!db.is_conversation_group("g100"));
    assert!(db.is_conversation_group("g200"));
}
